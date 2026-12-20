//! AWS Signature Version 4, as S3 takes it: the canonical request hashed as
//! it is built, the string to sign, and the signing key derived once a day.
//!
//! Built on fennec-http's `Sha256` and `HmacKey`, which are held to FIPS
//! 180-4's and RFC 4231's vectors and Wycheproof's files; nothing beneath
//! them is new. This module is held to AWS's own SigV4 suite and S3's worked
//! examples (`sigv4_vectors.txt`, the tests at the end), and the stand-in
//! server checks every request's signature by a path of its own, from the
//! bytes as they came: a request signed other than as sent fails every test.
//!
//! S3's rules where the general suite's differ: a path is encoded once, as
//! sent, and never normalized (`/a/../b` is a key of its own), and the
//! payload's hash is a header of its own (`x-amz-content-sha256`), signed.

use fennec_http::crypto::{wipe, HmacKey, Sha256, SHA256_LEN};

/// The algorithm's name, the first line of a string to sign.
pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// Where canonical bytes go: a hash as a request is built, text in the
/// tests, which hold it to the suite's canonical requests.
pub trait Sink {
    fn put(&mut self, b: &[u8]);
}

impl Sink for Sha256 {
    fn put(&mut self, b: &[u8]) {
        self.update(b);
    }
}

impl Sink for Vec<u8> {
    fn put(&mut self, b: &[u8]) {
        self.extend_from_slice(b);
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// `bytes` as lowercase hex onto `out`.
pub fn hex_into(out: &mut impl Sink, bytes: &[u8]) {
    for &b in bytes {
        out.put(&[HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]);
    }
}

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len().saturating_mul(2));
    hex_into(&mut out, bytes);
    String::from_utf8(out).unwrap_or_default()
}

/// The SHA-256 of `body` as `x-amz-content-sha256` writes it.
pub fn payload_hash(body: &[u8]) -> [u8; 64] {
    let mut h = Sha256::new();
    h.update(body);
    hex_of(&h.finish())
}

/// A digest as 64 hex bytes.
pub fn hex_of(d: &[u8; SHA256_LEN]) -> [u8; 64] {
    let mut out = [0u8; 64];
    for (i, b) in d.iter().enumerate() {
        out[2 * i] = HEX[usize::from(b >> 4)];
        out[2 * i + 1] = HEX[usize::from(b & 15)];
    }
    out
}

/// `s` URI-encoded as SigV4 asks: the unreserved characters kept, every
/// other byte `%XX` in capitals, `/` kept in a path and encoded elsewhere.
pub fn encode(out: &mut impl Sink, s: &[u8], path: bool) {
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    for &b in s {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (path && b == b'/')
        {
            out.put(&[b]);
        } else {
            out.put(&[b'%', UPPER[usize::from(b >> 4)], UPPER[usize::from(b & 15)]]);
        }
    }
}

/// A query's pairs as a canonical query string, which the request line
/// sends as it is signed: each name and value encoded, sorted by name and
/// then value, `name=value` joined by `&` (a name with no value `name=`).
pub fn query_string(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut encoded: Vec<(Vec<u8>, Vec<u8>)> = pairs
        .iter()
        .map(|(n, v)| {
            let (mut name, mut value) = (Vec::new(), Vec::new());
            encode(&mut name, n.as_bytes(), false);
            encode(&mut value, v.as_bytes(), false);
            (name, value)
        })
        .collect();
    // A handful of pairs, sorted in place: the standard library's stable
    // sort was 3.2 KB of a server linking this, an insertion sort a tenth
    // of it.
    for i in 1..encoded.len() {
        let mut j = i;
        while j > 0 && encoded[j - 1] > encoded[j] {
            encoded.swap(j - 1, j);
            j -= 1;
        }
    }
    let mut out = Vec::new();
    for (i, (n, v)) in encoded.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        out.extend_from_slice(n);
        out.push(b'=');
        out.extend_from_slice(v);
    }
    out
}

/// A header's value as the canonical request writes it: trimmed, each run
/// of spaces inside it one space.
fn canonical_value(out: &mut impl Sink, v: &[u8]) {
    let v = v.trim_ascii();
    let mut space = false;
    for &b in v {
        if b == b' ' || b == b'\t' {
            space = true;
            continue;
        }
        if space {
            out.put(b" ");
            space = false;
        }
        out.put(&[b]);
    }
}

/// The canonical request of a request: its method, its path and query as
/// the request line sends them (encoded already), its signed headers --
/// lowercase names, sorted, each once -- and its payload's hash.
pub fn canonical(
    out: &mut impl Sink,
    method: &str,
    path: &[u8],
    query: &[u8],
    headers: &[(&str, &[u8])],
    payload: &[u8],
) {
    debug_assert!(
        headers.windows(2).all(|w| w[0].0 < w[1].0),
        "headers sorted, each once"
    );
    out.put(method.as_bytes());
    out.put(b"\n");
    out.put(path);
    out.put(b"\n");
    out.put(query);
    out.put(b"\n");
    for (name, value) in headers {
        out.put(name.as_bytes());
        out.put(b":");
        canonical_value(out, value);
        out.put(b"\n");
    }
    out.put(b"\n");
    signed_headers(out, headers);
    out.put(b"\n");
    out.put(payload);
}

/// The signed headers' names, `;` between them.
pub fn signed_headers(out: &mut impl Sink, headers: &[(&str, &[u8])]) {
    for (i, (name, _)) in headers.iter().enumerate() {
        if i > 0 {
            out.put(b";");
        }
        out.put(name.as_bytes());
    }
}

/// A request's scope: its day, region and service.
pub struct Scope<'a> {
    /// `20150830T123600Z`: the request's time, its first eight bytes the day.
    pub stamp: &'a [u8; 16],
    pub region: &'a str,
    pub service: &'a str,
}

impl Scope<'_> {
    /// `20150830/us-east-1/s3/aws4_request`.
    pub fn put(&self, out: &mut impl Sink) {
        out.put(&self.stamp[..8]);
        out.put(b"/");
        out.put(self.region.as_bytes());
        out.put(b"/");
        out.put(self.service.as_bytes());
        out.put(b"/aws4_request");
    }
}

/// The string to sign of a canonical request whose hash is `creq`.
pub fn string_to_sign(out: &mut impl Sink, scope: &Scope<'_>, creq: &[u8; SHA256_LEN]) {
    out.put(ALGORITHM.as_bytes());
    out.put(b"\n");
    out.put(scope.stamp);
    out.put(b"\n");
    scope.put(out);
    out.put(b"\n");
    hex_into(out, creq);
}

/// The key a day's requests in a region are signed with:
/// `HMAC(HMAC(HMAC(HMAC("AWS4" + secret, day), region), service),
/// "aws4_request")`. Every step but the last is wiped as the next is made,
/// and the first key -- the secret itself behind four bytes -- is built on
/// the stack, never in a block the allocator hands out again: a secret
/// longer than an HMAC block is hashed into its place, as HMAC does with a
/// key that long. What is handed back wipes itself as it drops (`Sha256`'s
/// `Drop`).
pub fn signing_key(secret: &[u8], day: &[u8], region: &str, service: &str) -> HmacKey {
    const BLOCK: usize = 64;
    let mut first = [0u8; BLOCK];
    let mut long = [0u8; SHA256_LEN];
    let k_secret = match secret.len().checked_add(4) {
        Some(n) if n <= BLOCK => {
            first[..4].copy_from_slice(b"AWS4");
            first[4..n].copy_from_slice(secret);
            HmacKey::new(&first[..n])
        }
        _ => {
            let mut h = Sha256::new();
            h.update(b"AWS4");
            h.update(secret);
            long = h.finish();
            HmacKey::new(&long)
        }
    };
    wipe(&mut first);
    wipe(&mut long);
    let mut k_date = k_secret.mac(&[day]);
    drop(k_secret);
    let mut k_region = HmacKey::new(&k_date).mac(&[region.as_bytes()]);
    wipe(&mut k_date);
    let mut k_service = HmacKey::new(&k_region).mac(&[service.as_bytes()]);
    wipe(&mut k_region);
    let mut k_signing = HmacKey::new(&k_service).mac(&[b"aws4_request"]);
    wipe(&mut k_service);
    let key = HmacKey::new(&k_signing);
    wipe(&mut k_signing);
    #[cfg(test)]
    tests::left(&[
        &first[..],
        &long,
        &k_date,
        &k_region,
        &k_service,
        &k_signing,
    ]);
    key
}

/// The signature of a string to sign, 64 hex bytes.
pub fn signature(key: &HmacKey, sts: &[u8]) -> [u8; 64] {
    hex_of(&key.mac(&[sts]))
}

/// `secs` after 1970 (UTC) as SigV4 writes a time, `20150830T123600Z`.
/// Times before 1970 or past 9999 are written as their nearest end: a
/// clock that far off is refused by any store, which says so.
pub fn stamp(secs: i64) -> [u8; 16] {
    // 9999-12-31T23:59:59Z.
    let secs = secs.clamp(0, 253_402_300_799);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil(days);
    let mut o = [b'0'; 16];
    let mut put = |at: usize, v: i64, n: usize| {
        let mut v = v;
        for i in (0..n).rev() {
            o[at + i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
    };
    put(0, y, 4);
    put(4, m, 2);
    put(6, d, 2);
    put(9, rem / 3600, 2);
    put(11, rem / 60 % 60, 2);
    put(13, rem % 60, 2);
    o[8] = b'T';
    o[15] = b'Z';
    o
}

/// Seconds after 1970 (UTC) of a time a store's `Date` names, its fields
/// already held to their ranges by its reader (`answer::http_date`: a year
/// of four digits, a month 1-12, a day 1-31, an hour, a minute and a second
/// of two): every product and sum below is under 2^40.
pub fn seconds(y: i64, m: i64, d: i64, hh: i64, mm: i64, ss: i64) -> i64 {
    // Howard Hinnant's `days_from_civil`.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + hh * 3600 + mm * 60 + ss
}

/// The proleptic Gregorian date of a day counted from 1970-01-01, for a day
/// in 0..=2_932_896 (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// What the signing key's steps held where [`signing_key`] wiped
        /// them, on a test's thread.
        static LEFT: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    }

    /// Notes what each step of the key held where it was wiped.
    pub(crate) fn left(steps: &[&[u8]]) {
        LEFT.with(|l| *l.borrow_mut() = steps.iter().map(|s| s.to_vec()).collect());
    }

    /// One vector of `sigv4_vectors.txt`: a request as it is sent, and what
    /// its canonical request, its string to sign and its `Authorization`
    /// are.
    struct Vector {
        name: String,
        req: String,
        creq: String,
        sts: String,
        authz: String,
        secret: String,
        region: String,
        service: String,
    }

    fn vectors() -> Vec<Vector> {
        let text = include_str!("sigv4_vectors.txt");
        let text = text.strip_suffix('\n').unwrap_or(text);
        let mut out = Vec::new();
        let mut cur: Option<Vector> = None;
        let mut part = "";
        for line in text.split('\n') {
            if let Some(name) = line.strip_prefix("### ") {
                if let Some(v) = cur.take() {
                    out.push(v);
                }
                let mut f = name.split(' ');
                cur = Some(Vector {
                    name: f.next().unwrap().to_string(),
                    secret: f.next().unwrap().to_string(),
                    region: f.next().unwrap().to_string(),
                    service: f.next().unwrap().to_string(),
                    req: String::new(),
                    creq: String::new(),
                    sts: String::new(),
                    authz: String::new(),
                });
                continue;
            }
            if line.starts_with('#') && cur.is_none() {
                continue;
            }
            if let Some(p) = line.strip_prefix("== ") {
                part = match p {
                    "req" | "creq" | "sts" | "authz" => p,
                    _ => panic!("a part of no name: {p}"),
                };
                continue;
            }
            let Some(v) = cur.as_mut() else { continue };
            let into = match part {
                "req" => &mut v.req,
                "creq" => &mut v.creq,
                "sts" => &mut v.sts,
                _ => &mut v.authz,
            };
            into.push_str(line);
            into.push('\n');
        }
        out.extend(cur);
        // Each part ends at the line before the next part: its last newline
        // is the file's, not the part's.
        for v in &mut out {
            for p in [&mut v.req, &mut v.creq, &mut v.sts, &mut v.authz] {
                p.pop();
            }
        }
        out
    }

    fn percent_decode(s: &str) -> Vec<u8> {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                let h = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(h, 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        out
    }

    /// The canonical request, the string to sign and the `Authorization` a
    /// vector's request is signed with, the way the client builds them.
    fn sign_vector(v: &Vector) -> (String, String, String) {
        let (head, body) = v.req.split_once("\n\n").unwrap_or((&v.req, ""));
        let mut lines = head.split('\n');
        let first = lines.next().unwrap();
        // `<method> <target> HTTP/1.1`, the target as the suite writes it:
        // `get-space`'s holds a space.
        let (method, rest) = first.split_once(' ').unwrap();
        let target = rest.rsplit_once(' ').unwrap().0;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut pairs: Vec<(String, String)> = Vec::new();
        for kv in query.split('&').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            pairs.push((
                String::from_utf8(percent_decode(k)).unwrap(),
                String::from_utf8(percent_decode(v)).unwrap(),
            ));
        }
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let q = query_string(&pairs);
        // The path as S3 signs it: decoded, then encoded once.
        let mut p = Vec::new();
        encode(&mut p, &percent_decode(path), true);
        let mut headers: Vec<(String, Vec<u8>)> = Vec::new();
        let mut stamp_line = String::new();
        let mut payload = None;
        for l in lines {
            let (n, val) = l.split_once(':').unwrap();
            let n = n.to_ascii_lowercase();
            if n == "x-amz-date" {
                stamp_line = val.trim().to_string();
            }
            if n == "x-amz-content-sha256" {
                payload = Some(val.trim().as_bytes().to_vec());
            }
            headers.push((n, val.as_bytes().to_vec()));
        }
        headers.sort_by(|a, b| a.0.cmp(&b.0));
        let hs: Vec<(&str, &[u8])> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_slice()))
            .collect();
        let payload = payload.unwrap_or_else(|| payload_hash(body.as_bytes()).to_vec());
        let mut creq = Vec::new();
        canonical(&mut creq, method, &p, &q, &hs, &payload);
        let mut h = Sha256::new();
        canonical(&mut h, method, &p, &q, &hs, &payload);
        let hashed = h.finish();
        assert_eq!(
            hashed,
            fennec_http::crypto::sha256(&creq),
            "{}: hashed as built",
            v.name
        );
        let st: [u8; 16] = stamp_line.as_bytes().try_into().unwrap();
        let scope = Scope {
            stamp: &st,
            region: &v.region,
            service: &v.service,
        };
        let mut sts = Vec::new();
        string_to_sign(&mut sts, &scope, &hashed);
        let key = signing_key(v.secret.as_bytes(), &st[..8], &v.region, &v.service);
        let sig = signature(&key, &sts);
        let mut authz = Vec::new();
        authz.put(ALGORITHM.as_bytes());
        authz.put(b" Credential=AKIDEXAMPLE/");
        scope.put(&mut authz);
        authz.put(b", SignedHeaders=");
        signed_headers(&mut authz, &hs);
        authz.put(b", Signature=");
        authz.put(&sig);
        (
            String::from_utf8(creq).unwrap(),
            String::from_utf8(sts).unwrap(),
            String::from_utf8(authz).unwrap(),
        )
    }

    /// AWS's SigV4 suite (botocore's copy) and S3's worked examples: each
    /// canonical request, string to sign and `Authorization` as AWS wrote
    /// them. The S3 examples name their key `AKIAIOSFODNN7EXAMPLE`, which
    /// the file writes as the suite's, so one credential line serves. Every
    /// case the file holds is read (24 of the suite, 4 of S3's): the query
    /// sorted by `name=value` joined fails `get-vanilla-query-order-encoded`
    /// (`-` sorts before `=`), by its names alone `-order-key`, a path
    /// encoded twice `get-space`, and a path's `$` kept as URL libraries
    /// keep a sub-delimiter `get-special-character` alone.
    #[test]
    fn the_signer_meets_aws_vectors() {
        let vs = vectors();
        assert_eq!(vs.len(), 28, "{} vectors", vs.len());
        for v in &vs {
            let (creq, sts, authz) = sign_vector(v);
            assert_eq!(creq, v.creq, "{}: canonical request", v.name);
            assert_eq!(sts, v.sts, "{}: string to sign", v.name);
            let want = v.authz.replace("AKIAIOSFODNN7EXAMPLE", "AKIDEXAMPLE");
            assert_eq!(authz, want, "{}: Authorization", v.name);
        }
    }

    #[test]
    fn a_time_is_written_as_sigv4_writes_it() {
        assert_eq!(&stamp(1_440_938_160), b"20150830T123600Z");
        assert_eq!(&stamp(1_369_353_600), b"20130524T000000Z");
        assert_eq!(&stamp(0), b"19700101T000000Z");
        // 2000-02-29, a leap day of a century divisible by 400.
        assert_eq!(&stamp(951_782_400), b"20000229T000000Z");
        assert_eq!(&stamp(-5), b"19700101T000000Z");
        assert_eq!(&stamp(i64::MAX), b"99991231T235959Z");
    }

    #[test]
    fn a_stores_date_is_read_back_to_its_second() {
        assert_eq!(seconds(1994, 11, 6, 8, 49, 37), 784_111_777);
        assert_eq!(seconds(2015, 8, 30, 12, 36, 0), 1_440_938_160);
        assert_eq!(seconds(2000, 2, 29, 0, 0, 0), 951_782_400);
        assert_eq!(seconds(1970, 1, 1, 0, 0, 0), 0);
        for t in [0i64, 951_782_400, 1_440_938_160, 4_102_444_799] {
            let s = stamp(t);
            let n = |a: usize, b: usize| {
                std::str::from_utf8(&s[a..b])
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            };
            assert_eq!(
                seconds(n(0, 4), n(4, 6), n(6, 8), n(9, 11), n(11, 13), n(13, 15)),
                t
            );
        }
    }

    #[test]
    fn encoding_keeps_the_unreserved_and_a_paths_slashes() {
        let mut out = Vec::new();
        encode(&mut out, b"a/b c~d*e+f%=&\xc3\xa9", true);
        assert_eq!(out, b"a/b%20c~d%2Ae%2Bf%25%3D%26%C3%A9");
        out.clear();
        encode(&mut out, b"a/b", false);
        assert_eq!(out, b"a%2Fb");
        assert_eq!(
            query_string(&[
                ("prefix", "a/b"),
                ("list-type", "2"),
                ("uploads", ""),
                ("max-keys", "1")
            ]),
            b"list-type=2&max-keys=1&prefix=a%2Fb&uploads="
        );
    }

    /// The first key and each step of the derivation are wiped as the next
    /// is made: noted where they were wiped, each is zero, a step whose
    /// wipe is taken out leaving its bytes in the note. A secret longer
    /// than a block goes the hashed way, and is wiped there too.
    #[test]
    fn the_signing_keys_steps_are_wiped() {
        for secret in [
            &b"wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"[..],
            &[b'x'; 100][..],
        ] {
            let k = signing_key(secret, b"20150830", "us-east-1", "service");
            let left = LEFT.with(|l| l.take());
            assert_eq!(left.len(), 6);
            assert!(
                left.iter().all(|s| s.iter().all(|b| *b == 0)),
                "{left:02x?}"
            );
            // The key is the one a plain derivation makes.
            let mut plain = b"AWS4".to_vec();
            plain.extend_from_slice(secret);
            let mut kk = fennec_http::crypto::hmac_sha256(&plain, b"20150830");
            for part in [&b"us-east-1"[..], b"service", b"aws4_request"] {
                kk = fennec_http::crypto::hmac_sha256(&kk, part);
            }
            assert_eq!(k.mac(&[b"m"]), fennec_http::crypto::hmac_sha256(&kk, b"m"));
        }
    }
}
