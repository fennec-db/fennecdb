//! # fennec-archive
//!
//! fennecdb's archives: a primary's stream kept as images and segments --
//! in a directory ([`archive`]), a node's tenants over one stream
//! ([`node_archive`]) or a line in a bucket ([`bucket_line`]) -- sealed or
//! plain ([`seal`]), and restored to any moment it holds.
//!
//! It sits above fennec-http, which nothing of it reaches: the archive
//! follows the stream a replica follows (`fennec_http::replication`),
//! seals with fennec-http's `crypto`, and writes a bucket through its
//! `objects::Objects`, which fennec-bucket's client is. `fennec-server`
//! (`--archive-to`, `--restore-from`) and the shell (`fennec archive`,
//! `backup`, `restore`, `verify`) link it; the release and `cli` profiles
//! build it at `opt-level = "z"` (the root Cargo.toml): an archive waits on
//! a disk or a bucket, and a request or a write runs none of it but the
//! fence of a server whose home is a bucket (`bucket_line::fence`'s
//! `writes_open`, `reads_open`, `answers_open`): loads of atomics against
//! the boot clock, the instructions they were at 3
//! (docs/design/crates.md#the-archive-crate).

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

pub mod archive;
pub mod bucket_line;
pub mod node_archive;
pub mod seal;

// The seal's and the archive's lib tests read every block of bytes handed
// back while a test looks for a secret (`fennec_http::crypto::freed`), as
// fennec-http's own lib tests do: the allocator is a binary's, so each
// crate's test binary names it.
#[cfg(test)]
#[global_allocator]
static LOOKING: fennec_http::crypto::freed::Looking = fennec_http::crypto::freed::Looking;
