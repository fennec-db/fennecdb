//! The crate's integration tests, one binary: each file was a binary of
//! its own, each linked with everything under it, and on macOS each
//! waited out the system's check of a new program on its first run.
//! The files apart (Cargo.toml) read the process's own counts.

mod api_dump;
mod api_golden;
mod archive_self;
mod bucket_home;
mod calls;
mod compat;
mod crash;
mod follow;
mod hooks;
mod https;
mod logs;
mod mcp;
mod openapi;
mod otlp;
mod primaries;
mod providers;
mod scheduled;
mod shutdown;
mod small_fs;
mod start;
mod stdin;
mod studio;
mod support;
mod test_clock;
mod tokens;
mod tracing;
mod user;
mod version;
mod windows;
