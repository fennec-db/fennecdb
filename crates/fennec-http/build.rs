//! fennec studio's files, gzipped once here, at the build, and embedded as
//! the gzip (studio/CLAUDE.md, docs/design/http.md#the-studios-files-as-gzip):
//! a server sends a client taking gzip the embedded bytes as they are, and
//! inflates them for one taking none (`src/studio.rs`).
//!
//! Only under the `studio` feature, which fennec-server and fennec-shard
//! turn on; the shell builds nothing here. The deflate is the crate's own
//! (`src/gzip/deflate.rs`, by `#[path]`: no crate, by the zero-dependencies
//! rule) at its deepest search, and each member is inflated back with the
//! crate's own inflater (`src/gzip/inflate.rs`) and held to its file byte
//! for byte before it is embedded: a build whose inflater or compressor
//! disagreed with the other fails here, not in a browser.
//!
//! Writes, in `OUT_DIR`: `studio.rs`, the table `src/studio.rs` includes;
//! each file's embedded bytes under `studio/`; and under `read/` a copy of
//! every file this script read, at its path from the repository's root,
//! which tools/image-cargo.sh holds to the image build's sources (it
//! follows a workspace crate's build script by what it leaves there).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "src/gzip/deflate.rs"]
mod deflate;
#[allow(dead_code)]
#[path = "src/gzip/inflate.rs"]
mod inflate;

/// Every file the studio is: the path it is served at under `/_studio/`,
/// its file from the repository's root (outside the crate's folder, as
/// nothing publishes the crates to crates.io: the server and the router
/// are released as binaries and an image, built from the repository), and
/// its type. The studio's own files and the HTTP client and query builder
/// of `web/`, which the studio imports as a page using
/// `@fennecdb/web/client` would.
const FILES: &[(&str, &str, &str)] = &[
    ("index.html", "studio/index.html", HTML),
    ("app.css", "studio/app.css", CSS),
    ("app.js", "studio/app.js", JS),
    ("dom.js", "studio/dom.js", JS),
    ("connect.js", "studio/connect.js", JS),
    ("sidebar.js", "studio/sidebar.js", JS),
    ("grid.js", "studio/grid.js", JS),
    ("values.js", "studio/values.js", JS),
    ("edit.js", "studio/edit.js", JS),
    ("statements.js", "studio/statements.js", JS),
    // The views past the rows, each fetched the first time it opens.
    ("views.css", "studio/views.css", CSS),
    ("kit.js", "studio/kit.js", JS),
    ("statements-views.js", "studio/statements-views.js", JS),
    ("editor.js", "studio/editor.js", JS),
    ("schema.js", "studio/schema.js", JS),
    // A webhook consumer's test event, fetched by the schema view when Test
    // event is clicked.
    ("statements-event.js", "studio/statements-event.js", JS),
    ("live.js", "studio/live.js", JS),
    ("admin.js", "studio/admin.js", JS),
    // site/highlight.js with build.py's rules written in (`make
    // studio-highlight`; site/test_highlight.py refuses a stale one).
    ("highlight.js", "studio/highlight.js", JS),
    ("mark.svg", "site/mark.svg", "image/svg+xml"),
    (
        "plex-mono-400.woff2",
        "site/fonts/plex-mono-400-latin.woff2",
        "font/woff2",
    ),
    (
        "plex-mono-500.woff2",
        "site/fonts/plex-mono-500-latin.woff2",
        "font/woff2",
    ),
    ("client.js", "web/client.js", JS),
    ("builder.js", "web/builder.js", JS),
    ("http.js", "web/http.js", JS),
];

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/gzip/deflate.rs");
    println!("cargo:rerun-if-changed=src/gzip/inflate.rs");
    let manifest =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    // A run reruns into the OUT_DIR the last left: a copy that run kept of
    // a file this one no longer reads would be held to the image build's
    // tree all the same, and fail it naming a file nothing reads.
    for made in ["read", "studio"] {
        match std::fs::remove_dir_all(out.join(made)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("OUT_DIR/{made}: {e}"),
        }
    }
    // The copies of what it read, for the image build's check: the script's
    // own sources, which every run hangs on -- one without the feature too,
    // so that the check finds what it ran on -- then each file it gzips.
    for own in ["build.rs", "src/gzip/deflate.rs", "src/gzip/inflate.rs"] {
        let body = read(&manifest.join(own));
        keep(&out, &format!("crates/fennec-http/{own}"), &body);
    }
    if std::env::var_os("CARGO_FEATURE_STUDIO").is_none() {
        return;
    }
    let mut table = String::from(
        "// Written by build.rs: every file fennec studio is, as it is embedded.\n\
         pub static ASSETS: &[Asset] = &[\n",
    );
    for &(path, from, content_type) in FILES {
        let file = root.join(from);
        println!("cargo:rerun-if-changed={}", file.display());
        let raw = read(&file);
        keep(&out, from, &raw);
        let mut gz = Vec::new();
        deflate::compress_best(&raw, &mut gz);
        let mut back = Vec::new();
        if let Err(why) = inflate::gunzip(&gz, &mut back) {
            panic!("{from}: the crate's inflater refused the crate's gzip of it: {why}");
        }
        assert!(
            back == raw,
            "{from}: the crate's gzip of it inflates to other bytes than the file's"
        );
        // A file gzip does not shrink -- a font, compressed already -- is
        // embedded and sent as it is.
        let gzip = gz.len() < raw.len();
        let body = if gzip { gz } else { raw.clone() };
        let at = out.join("studio").join(path);
        std::fs::create_dir_all(at.parent().expect("a folder")).expect("OUT_DIR/studio");
        std::fs::write(&at, &body).unwrap_or_else(|e| panic!("{}: {e}", at.display()));
        let _ = writeln!(
            table,
            "    Asset {{\n        path: {path:?},\n        from: {from:?},\n        body: include_bytes!({at:?}),\n        \
             gzip: {gzip},\n        size: {size},\n        content_type: {content_type:?},\n        \
             tag: \"\\\"{tag:016x}\\\"\",\n        gzip_tag: \"\\\"{gzip_tag:016x}\\\"\",\n    }},",
            at = at.display().to_string(),
            size = raw.len(),
            tag = fnv(&raw),
            gzip_tag = fnv(&body),
        );
    }
    table.push_str("];\n");
    let at = out.join("studio.rs");
    std::fs::write(&at, table).unwrap_or_else(|e| panic!("{}: {e}", at.display()));
}

fn read(file: &Path) -> Vec<u8> {
    std::fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

/// `body`, read from `from` (a path from the repository's root), copied to
/// `OUT_DIR/read/<from>`.
fn keep(out: &Path, from: &str, body: &[u8]) {
    let at = out.join("read").join(from);
    std::fs::create_dir_all(at.parent().expect("a folder")).expect("OUT_DIR/read");
    std::fs::write(&at, body).unwrap_or_else(|e| panic!("{}: {e}", at.display()));
}

/// FNV-1a over 64 bits: a tag, not a guard.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
