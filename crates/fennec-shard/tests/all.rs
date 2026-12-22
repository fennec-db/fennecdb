//! The crate's integration tests, one binary: each file was a binary of
//! its own, each linked with everything under it, and on macOS each
//! waited out the system's check of a new program on its first run.
//! The files apart (Cargo.toml) read the process's own counts, or hold
//! so many threads that beside the rest the process would pass macOS's
//! 2 048 threads a process.

mod admin_lines;
mod answer_ceiling;
// fennec-server's: the three binaries' dumps are made and held one way.
#[path = "../../fennec-server/tests/api_dump.rs"]
mod api_dump;
mod api_golden;
mod chunked;
mod cors;
mod digests;
mod directory_writes;
mod fanout;
mod gate;
mod gzip;
mod hooks;
mod leases;
mod listen;
mod no_thread;
// fennec-server's stand-in for a 0.2.0 primary, which a standby router's
// comparison meets as a file's replica's does.
#[path = "../../fennec-server/tests/older.rs"]
mod older;
mod openapi;
mod refusing;
mod regions;
mod replicas;
mod request_rate;
mod router;
mod slow_clients;
mod standby;
mod tls;
mod tls_nodes;
mod tokens;
mod unsent;
mod upstream;
mod version;
