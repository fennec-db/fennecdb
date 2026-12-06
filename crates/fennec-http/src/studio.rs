//! fennec studio: the admin pages `fennec-server --studio` serves under
//! `/_studio/` -- a browser's view of the collections, their rows and their
//! schema, over the same HTTP surface every client uses.
//!
//! The pages hold no authority of their own. They are static files, served
//! to anyone who asks, with no token: the token is pasted into the page,
//! kept in its `sessionStorage`, and sent with each request as any client
//! sends it, so a scoped token sees in the studio exactly what it sees over
//! `fetch`. What `--studio` adds is a surface, not a power: a page on the
//! server's origin, which is why it is off unless asked for and why every
//! answer here is held to a strict content security policy -- scripts and
//! styles from this origin alone, no inline script, no framing, requests to
//! this origin and the one `--studio-connect` names.
//!
//! The files are the repository's `studio/` folder -- plain ES modules and
//! CSS, no build step -- and the HTTP client and query builder of `web/`,
//! which the studio imports as a page using `@fennecdb/web/client` would,
//! embedded under the `studio` feature: fennec-server and fennec-shard turn
//! it on, and the shell, which reaches this crate for `fennec backup`,
//! carries none of it. `build.rs` lists them (`FILES`), gzips each with the
//! crate's own deflate and embeds the gzip (`ASSETS`), so neither binary
//! carries a file twice or raw (studio/CLAUDE.md,
//! docs/design/http.md#the-studios-files-as-gzip).
//!
//! A file has two representations, each with its own `ETag`: the gzip, sent
//! as it is embedded to a client whose `Accept-Encoding` takes it, and the
//! identity, inflated by the crate's inflater the first time a client taking
//! no gzip asks for it and kept -- never a 406. A conditional request is
//! answered by the tag of the representation its `Accept-Encoding` selects.

use crate::http::{Method, Request, Response};
use std::sync::OnceLock;

// Every file the studio is, by the path it is served at: `build.rs`'s table.
#[cfg(feature = "studio")]
include!(concat!(env!("OUT_DIR"), "/studio.rs"));

/// One embedded file, at `/_studio/<path>`.
pub struct Asset {
    pub path: &'static str,
    /// Its file, from the repository's root.
    pub from: &'static str,
    /// What the binary carries: the file's gzip where `gzip` says so, the
    /// file itself otherwise (one gzip does not shrink).
    pub body: &'static [u8],
    pub gzip: bool,
    /// The file's own length.
    pub size: usize,
    pub content_type: &'static str,
    /// The identity's `ETag`, by the file's bytes: the names are not hashed
    /// (the modules import each other by name, with no build step to rename
    /// them), so a browser asks again each load and is answered 304.
    pub tag: &'static str,
    /// The gzip's `ETag`, by its own bytes; `tag` where there is no gzip.
    pub gzip_tag: &'static str,
}

/// The studio's files and the headers every answer of it carries.
pub struct Studio {
    assets: &'static [Asset],
    /// Each gzipped file's identity, inflated the first time a client
    /// taking no gzip asks for it and kept: the next is the copy main's
    /// answers made, never an inflate a request
    /// (docs/design/http.md#the-studios-files-as-gzip).
    identity: Box<[OnceLock<Box<[u8]>>]>,
    csp: String,
}

impl Studio {
    /// The studio over `assets`, its pages allowed to send requests to their
    /// own origin and to `connect` -- a router or another node, a
    /// `scheme://host[:port]` origin and nothing else, since it is written
    /// into a header.
    pub fn new(assets: &'static [Asset], connect: Option<&str>) -> Result<Studio, String> {
        let mut csp = String::from(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; \
             font-src 'self'; connect-src 'self'",
        );
        if let Some(origin) = connect {
            check_origin(origin)?;
            csp.push(' ');
            csp.push_str(origin);
        }
        csp.push_str(
            "; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        );
        let identity = assets.iter().map(|_| OnceLock::new()).collect();
        Ok(Studio {
            assets,
            identity,
            csp,
        })
    }

    /// Asset `i`'s own bytes: the embedded ones, or its gzip inflated once.
    fn identity(&self, i: usize) -> &[u8] {
        let asset = &self.assets[i];
        if !asset.gzip {
            return asset.body;
        }
        self.identity[i].get_or_init(|| {
            let mut out = Vec::with_capacity(asset.size);
            // build.rs inflated this very member with this inflater and held
            // it to the file before embedding it: a refusal here is a
            // build's bytes changed in the binary.
            if let Err(why) = crate::gzip::inflate::gunzip(asset.body, &mut out) {
                panic!("the studio's {}: its embedded gzip: {why}", asset.path);
            }
            out.into_boxed_slice()
        })
    }

    /// The content security policy the pages are served with.
    pub fn csp(&self) -> &str {
        &self.csp
    }
}

/// `scheme://host[:port]`: http or https, a host of letters, digits, dots,
/// dashes or a bracketed IPv6 address, an optional port, no path. A space or
/// a `;` would add a directive of its own to the policy.
fn check_origin(origin: &str) -> Result<(), String> {
    let bad = || {
        format!("--studio-connect takes an origin, `https://host[:port]` with no path: `{origin}`")
    };
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))
        .ok_or_else(bad)?;
    let ok = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if ok {
        Ok(())
    } else {
        Err(bad())
    }
}

/// Whether `req` is the studio's: `/_studio` and everything under it,
/// answered before any token is asked for, the way `/_health` is.
pub fn is_studio(req: &Request) -> bool {
    req.segments().first() == Some(&"_studio")
}

/// The answer to a request under `/_studio`: 404 when the server was not
/// started with `--studio`, so the path says nothing more than an unknown
/// one would.
pub fn handle(studio: Option<&Studio>, req: &Request) -> Response {
    let Some(studio) = studio else {
        return Response::error(404, "the studio is off: start fennec-server with --studio");
    };
    let resp = answer(studio, req);
    guarded(resp, studio)
}

fn answer(studio: &Studio, req: &Request) -> Response {
    if !matches!(req.method, Method::Get | Method::Head) {
        return Response::error(405, "the studio's files are read with GET")
            .header("Allow", "GET, HEAD");
    }
    // `/_studio` itself: the pages' relative imports resolve against the
    // directory, so the address a person types is sent to it.
    if req.path == "/_studio" {
        return Response::empty(308).header("Location", "/_studio/");
    }
    let rest = &req.path["/_studio/".len().min(req.path.len())..];
    let name = if rest.is_empty() { "index.html" } else { rest };
    let Some(i) = studio.assets.iter().position(|a| a.path == name) else {
        return Response::error(404, "no such file in the studio");
    };
    let asset = &studio.assets[i];
    // The representation `Accept-Encoding` selects: the embedded gzip as it
    // is wherever gzip is taken -- `--http-gzip` and a local client aside,
    // as it costs the server nothing -- else the identity, inflated once.
    let gzip = asset.gzip && crate::gzip::accepts(req);
    let tag = if gzip { asset.gzip_tag } else { asset.tag };
    let html = asset.content_type.starts_with("text/html");
    // The page is never kept: it is what a new version of the server
    // changes first, and a stale one would import modules it no longer
    // matches. The rest is kept and asked about again (`no-cache`), a 304
    // while its bytes are the same.
    let cache = if html { "no-store" } else { "no-cache" };
    let mut resp = if !html && req.header("if-none-match") == Some(tag) {
        Response::empty(304)
    } else {
        let body = if gzip { asset.body } else { studio.identity(i) };
        let mut resp = Response::json(200, body.to_vec());
        resp.content_type = asset.content_type;
        resp
    };
    // Room for every header an answer of a file carries, `guarded`'s six
    // with them: grown from nothing, the list was three allocations of its
    // own where one does.
    resp.extra.reserve_exact(9);
    if gzip {
        resp = resp.header("Content-Encoding", "gzip");
    }
    resp = resp.header("Cache-Control", cache);
    resp.vary_encoding = asset.gzip;
    if html {
        resp
    } else {
        resp.header("ETag", tag)
    }
}

/// The headers every studio answer carries, an error's too.
fn guarded(resp: Response, studio: &Studio) -> Response {
    resp.header("Content-Security-Policy", &studio.csp)
        .header("X-Frame-Options", "DENY")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("Cross-Origin-Opener-Policy", "same-origin")
        .header("Cross-Origin-Resource-Policy", "same-origin")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_is_all_the_policy_takes() {
        for good in [
            "https://router.example.com",
            "http://127.0.0.1:8080",
            "http://[::1]:9000",
        ] {
            assert!(check_origin(good).is_ok(), "{good}");
        }
        for bad in [
            "router.example.com",
            "https://a.example; script-src *",
            "https://a.example/path",
            "https://",
            "javascript:alert(1)",
            "https://a.example 'unsafe-inline'",
        ] {
            assert!(check_origin(bad).is_err(), "{bad}");
        }
    }
}
