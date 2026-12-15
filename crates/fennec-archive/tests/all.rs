//! The archive's integration tests, one binary (crates/CLAUDE.md, "Unit
//! tests live inline"): a directory's archive, a node's, a line in a
//! bucket, a node's root in one, the layout both write, and every
//! release's sealed and plain archives opened by this build.

mod archive;
mod bucket_layout;
mod bucket_line;
mod compat;
mod node_archive;
mod node_bucket;
