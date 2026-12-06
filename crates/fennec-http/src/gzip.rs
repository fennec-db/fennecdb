//! Answers in gzip (RFC 1952) over a deflate of our own (RFC 1951), where
//! the request's `Accept-Encoding` takes it ([`accepts`]), its client is
//! not on the server's host or private network ([`local`]) and the answer
//! is one worth it ([`encode`]): JSON, NDJSON or text, past `--http-gzip`'s
//! bytes, carrying no tag. A subscription's stream is one gzip member
//! ([`Stream`]), each event deflated alone and ended on a byte boundary, so
//! its client reads it whole as it comes and the stream holds nothing
//! between events but a CRC and a count
//! (docs/design/http.md#compressed-answers).
//!
//! The compressor is fennecdb's own, as every crate under the server is
//! (zero dependencies): LZ77 over 4-byte hash chains, greedy with a short
//! chain, and a dynamic Huffman block a 16 384 symbols, written stored where
//! that is smaller. Its tables are sized to the input and let go of when it
//! returns: nothing of it is kept by a connection or a stream
//! (`gzip/deflate.rs`). Its inflater is ours too (`gzip/inflate.rs`):
//! fennec studio's files are embedded as gzip, and a client that takes none
//! is sent them inflated (studio/CLAUDE.md).

use crate::http::{Request, Response};
use std::net::IpAddr;

mod deflate;
// The studio's identity bytes, for a client taking no gzip
// (`studio::Studio::identity`): compiled without the `studio` feature too,
// as `studio.rs` is, and linked only into the binaries that serve one -- the
// shell, which builds no `Studio`, carries none of it.
pub(crate) mod inflate;

pub use deflate::{compress, crc32, Stream};

/// `--http-gzip`'s default: an answer this long or longer is compressed
/// for a client that takes gzip. Under it an answer and its head are one
/// TCP segment either way (1 460 bytes of payload at Ethernet's MTU), so
/// it saves no packet, and its compression's fixed cost -- some 5 us,
/// the tables and the block's codes -- weighs most against what it saves
/// (docs/design/http.md#compressed-answers).
pub const MIN_BYTES: usize = 1400;

// ------------------------------------------------------------- the choice

/// Whether `Accept-Encoding` takes gzip: `gzip` or `x-gzip` (RFC 9110
/// 8.4.1.3) with a weight above zero, or `*` so where gzip is not named.
/// Every line of the header is one list.
pub fn accepts(req: &Request) -> bool {
    let mut named = None;
    let mut star = None;
    for (k, v) in &req.headers {
        if !k.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        for item in v.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap_or("").trim();
            let weight = parts
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                .is_none_or(|(_, q)| above_zero(q.trim()));
            if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
                named = Some(named.unwrap_or(false) || weight);
            } else if coding == "*" {
                star = Some(weight);
            }
        }
    }
    named.or(star).unwrap_or(false)
}

/// A weight (`qvalue`, RFC 9110 12.4.2) above zero: anything but `0`,
/// `0.`, `0.0`, `0.00` and `0.000`. One that does not parse is taken as
/// given, as no weight at all is.
fn above_zero(q: &str) -> bool {
    !(q.starts_with('0') && q.bytes().all(|b| b == b'0' || b == b'.'))
}

/// Whether an answer of this type is worth compressing: text, which JSON
/// and NDJSON are. An archive or a backup (`application/octet-stream`) is
/// a file's pages, sent server to server or to `fennec backup`, and
/// never is.
fn compressible(content_type: &str) -> bool {
    content_type.starts_with("application/json")
        || content_type.starts_with("application/x-ndjson")
        || content_type.starts_with("text/")
        || content_type.starts_with("application/javascript")
}

/// Whether a client at `ip` is on this host or a private network:
/// loopback, RFC 1918, link-local or IPv6's unique local addresses. Its
/// link is the host's own or a LAN's, 1 Gbit and up, where compressing
/// broke even at 1 Gbit and took twice as long on loopback as sending the
/// bytes as they are (docs/design/http.md#compressed-answers). Not CGNAT's
/// 100.64/10, which a carrier or a VPN over the internet gives out.
pub fn local(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Whether `req`'s answer goes as gzip, where it is worth it: its
/// `Accept-Encoding` takes gzip, and its client -- the one a router
/// forwarded it for or the global entry named, or the connection's peer
/// ([`crate::audit::client_ip`]) -- is not [`local`], unless
/// `--http-gzip-local` says to compress for those too.
pub fn wanted(req: &Request, cfg: &crate::Config) -> bool {
    accepts(req) && (cfg.gzip_local || !crate::audit::client_ip().is_some_and(local))
}

/// `resp` as `req` takes it, where `--http-gzip` is on: an answer of its
/// bytes or more, of a type that compresses, says `Vary: Accept-Encoding`,
/// and goes as gzip where [`wanted`] and the compressed body is the
/// shorter. Never an answer carrying a tag -- a row's `ETag` and its
/// `no-transform`, a read's poll, a studio file's -- which names one body,
/// compared strongly (RFC 9110 8.8.3: a tag is the representation's, its
/// coding with it), nor a `HEAD`, whose length is the identity's. An answer
/// under the bytes costs one compare.
pub fn encode(resp: &mut Response, req: &Request, cfg: &crate::Config) {
    let Some(min) = cfg.gzip else {
        return;
    };
    if resp.body.len() < min {
        return;
    }
    encode_cold(resp, req, cfg);
}

/// [`encode`] for a body that is the same bytes every time (the OpenAPI
/// document): `packed` is its gzip, made once a process by the caller, so a
/// request pays no deflate of a document that never changes.
pub fn encode_packed(
    resp: &mut Response,
    req: &Request,
    cfg: &crate::Config,
    packed: impl FnOnce() -> &'static [u8],
) {
    let Some(min) = cfg.gzip else {
        return;
    };
    if resp.status != 200 || resp.body.len() < min || req.method == crate::http::Method::Head {
        return;
    }
    resp.extra.push(("Vary".into(), "Accept-Encoding".into()));
    if !wanted(req, cfg) {
        return;
    }
    let packed = packed();
    if packed.len() < resp.body.len() {
        resp.body = packed.to_vec();
        resp.extra.push(("Content-Encoding".into(), "gzip".into()));
    }
}

#[cold]
#[inline(never)]
fn encode_cold(resp: &mut Response, req: &Request, cfg: &crate::Config) {
    if req.method == crate::http::Method::Head
        || resp.no_transform
        || !compressible(resp.content_type)
        || resp.extra.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case("etag")
                || k.eq_ignore_ascii_case("content-encoding")
                || k.eq_ignore_ascii_case("content-range")
        })
    {
        return;
    }
    resp.extra.push(("Vary".into(), "Accept-Encoding".into()));
    if !wanted(req, cfg) {
        return;
    }
    let mut out = Vec::with_capacity(resp.body.len() / 4 + 64);
    compress(&resp.body, &mut out);
    if out.len() < resp.body.len() {
        resp.body = out;
        resp.extra.push(("Content-Encoding".into(), "gzip".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(accept: &[&str]) -> Request {
        Request {
            method: crate::http::Method::Get,
            target: "/".into(),
            path: "/".into(),
            query: Vec::new(),
            headers: accept
                .iter()
                .map(|v| ("Accept-Encoding".to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
            keep_alive: true,
        }
    }

    #[test]
    fn accept_encoding_is_read_as_rfc_9110_says() {
        for (values, takes) in [
            (&["gzip"][..], true),
            (&["gzip, deflate, br, zstd"][..], true),
            (&["br;q=1.0, GZIP;q=0.5"][..], true),
            (&["x-gzip"][..], true),
            (&["*"][..], true),
            (&["deflate", "gzip"][..], true),
            (&["gzip;q=0"][..], false),
            (&["gzip; q=0.000"][..], false),
            (&["*;q=0.1, gzip;q=0"][..], false),
            (&["identity"][..], false),
            (&["br, deflate"][..], false),
            (&["gzipped"][..], false),
            (&[][..], false),
            (&["*;q=0"][..], false),
            (&["gzip;q=0.001"][..], true),
        ] {
            assert_eq!(accepts(&request(values)), takes, "{values:?}");
        }
    }

    #[test]
    fn only_what_is_worth_it_is_compressed() {
        let body = br#"{"rows":[{"id":1,"name":"a"},{"id":2,"name":"a"}]}"#.repeat(100);
        let gz = request(&["gzip"]);
        let answer = |b: &[u8]| Response::json(200, b.to_vec());
        let on = crate::Config::default();
        let off_cfg = crate::Config {
            gzip: None,
            ..crate::Config::default()
        };
        // A client across the internet.
        crate::audit::connection("http", Some("203.0.113.9:4000".parse().unwrap()));
        let mut r = answer(&body);
        encode(&mut r, &gz, &on);
        assert!(r.body.len() < body.len() / 10, "{}", r.body.len());
        assert!(r
            .extra
            .contains(&("Content-Encoding".into(), "gzip".into())));
        assert!(r.extra.contains(&("Vary".into(), "Accept-Encoding".into())));
        // Small, off, unasked: as it was; unasked still says what it
        // varies by.
        let mut small = answer(&body[..MIN_BYTES - 1]);
        encode(&mut small, &gz, &on);
        assert!(small.extra.is_empty());
        let mut off = answer(&body);
        encode(&mut off, &gz, &off_cfg);
        assert!(off.extra.is_empty() && off.body == body);
        let mut unasked = answer(&body);
        encode(&mut unasked, &request(&[]), &on);
        assert_eq!(unasked.body, body);
        assert_eq!(
            unasked.extra,
            vec![("Vary".into(), "Accept-Encoding".into())]
        );
        // A tag, its no-transform, a HEAD, a file's pages: never.
        let mut tagged = answer(&body).header("ETag", "\"1\"");
        encode(&mut tagged, &gz, &on);
        assert_eq!(tagged.body, body);
        let mut row = answer(&body);
        row.no_transform = true;
        encode(&mut row, &gz, &on);
        assert_eq!(row.body, body);
        let mut head = request(&["gzip"]);
        head.method = crate::http::Method::Head;
        let mut headed = answer(&body);
        encode(&mut headed, &head, &on);
        assert_eq!(headed.body, body);
        let mut pages = answer(&body);
        pages.content_type = "application/octet-stream";
        encode(&mut pages, &gz, &on);
        assert_eq!(pages.body, body);
        // Incompressible: identity, the shorter.
        let noise: Vec<u8> = (0..4096u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut n = answer(&noise);
        encode(&mut n, &gz, &on);
        assert!(n.body.len() <= noise.len());
        // A client on this host or its network: as it is, unless told.
        for peer in [
            "127.0.0.1:4000",
            "10.1.2.3:4000",
            "[::1]:4000",
            "[fd00::5]:4000",
        ] {
            crate::audit::connection("http", Some(peer.parse().unwrap()));
            let mut near = answer(&body);
            encode(&mut near, &gz, &on);
            assert_eq!(near.body, body, "{peer}");
            assert_eq!(near.extra, vec![("Vary".into(), "Accept-Encoding".into())]);
            let mut told = answer(&body);
            let local = crate::Config {
                gzip_local: true,
                ..crate::Config::default()
            };
            encode(&mut told, &gz, &local);
            assert!(told.body.len() < body.len() / 10, "{peer}");
        }
    }

    #[test]
    fn local_is_this_host_and_private_networks() {
        for (ip, near) in [
            ("127.0.0.1", true),
            ("10.0.0.7", true),
            ("172.16.4.1", true),
            ("192.168.1.20", true),
            ("169.254.1.1", true),
            ("::1", true),
            ("fd12::1", true),
            ("fe80::1", true),
            ("::ffff:192.168.0.2", true),
            ("100.64.0.1", false),
            ("203.0.113.9", false),
            ("8.8.8.8", false),
            ("2001:db8::1", false),
        ] {
            assert_eq!(local(ip.parse().unwrap()), near, "{ip}");
        }
    }
}
