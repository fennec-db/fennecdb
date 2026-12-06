# AGENTS.md

fennec studio's invariants, for code in `studio/` and in fennec-http, which embeds and serves its files (`src/studio.rs`, `build.rs`, `src/gzip/`). The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The HTTP server

**[fennec studio is a page with no authority of its
own.](../docs/design/http.md#studio)** Its files are served before any token
under a strict CSP; it sends the pasted token as any client does. An app
embedding it hands over a frozen `window.fennecHost.session`, taken for the
page's own origin alone, never stored, with no sign-in or sign-out beside
it. Its statements are written in `studio/statements*.js`: values as
parameters, a name only as FennecQL writes one, the typed `where` inside
parentheses it cannot close; `transport.test.mjs` holds the in-page answers
to a server's.

**[A studio file goes as its build's gzip, under that gzip's own
tag.](../docs/design/http.md#the-studios-files-as-gzip)** `build.rs` gzips
each of its `FILES` with the crate's deflate (`compress_best`), inflates it
back and fails unless it is the file, and embeds the gzip alone (a file it
does not shrink as it is). A request taking gzip is sent those bytes as they
are, `--http-gzip` and a local client aside, with `Content-Encoding`, `Vary`
and the gzip's `ETag`; one taking none, the file, inflated once and kept,
under the file's tag, never a 406. Either is written from where it is kept
(`studio::Answer`), never copied or inflated a request. A tag names the
bytes sent: a conditional request is judged by the representation its
`Accept-Encoding` selects. fennec-server's `tests/studio.rs` holds it, and
the first load to 80 000 bytes. A new file goes in `FILES`; the script
empties `OUT_DIR/read/` and copies there all it reads, which
`tools/image-cargo.sh` holds to the sources.
