//! # fennec-server
//!
//! The process that serves a fennecdb file, or a directory of them, over
//! HTTP: the endpoint itself is `fennec-http`'s, and this crate is what runs
//! around it -- when writes reach the disk and what a shutdown does
//! ([`durability`]), and `--follow`'s mirror of a PostgreSQL table
//! ([`mirror`]), `--archive-to`'s archive of its own stream
//! ([`archive_self`]), started as root, the user it becomes before it touches a
//! file ([`user`]) and the codes it exits with ([`exit`]). A replica's
//! comparisons with its primary are fennec-http's
//! (`fennec_http::replication::compare`), which the router's standby runs
//! too; this crate starts them.
//!
//! One process writes one file: the HTTP endpoint, a replica's follower,
//! the graph keeper, the mirror and the archive are threads of it over the
//! same database, since two processes over a file corrupt it.

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

pub mod archive_self;
pub mod bucket_home;
pub mod durability;
pub mod exit;
pub mod mirror;
pub mod user;

pub use durability::SyncPolicy;
