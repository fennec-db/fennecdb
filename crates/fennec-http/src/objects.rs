//! What an archive asks of a bucket: objects created once and never
//! overwritten, read back whole, listed in key order and deleted -- the
//! calls an S3-compatible store answers (`fennec-bucket`'s `Bucket`) and an
//! archive's writer and reader are written against, so that the line's
//! records and fence are tested in this crate against a store in memory
//! with faults, and the client is tested against a stand-in S3 server, each
//! without the other (docs/design/crates.md#the-bucket-client).
//!
//! A trait no code of this crate calls yet: the archive's writer and its
//! restore take it in later changes.

use std::io::{self, Write};

/// What an archive asks of a bucket.
pub trait Objects: Send + Sync {
    /// `key` created with `body` unless it is there: `Created`, `Ours` (a
    /// resend of ours that had landed: same sum), `Theirs` (another body).
    fn create(&self, key: &str, body: &[u8]) -> io::Result<Created>;
    /// The same for `len` bytes `fill` writes, multipart above 16 MiB --
    /// where the store keeps no sum: an object in parts takes its metadata
    /// as its upload begins, before its bytes are known. There `Ours` is
    /// this call's own upload, landed and its answer lost, and a key there
    /// before the call is `Theirs` whatever it holds, the same bytes a
    /// later call sends again among them: a body past 16 MiB is sent again
    /// under a key of its own, or read back to be judged.
    fn create_with(
        &self,
        key: &str,
        len: u64,
        fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Created>;
    /// `key`'s bytes into `out`, refused past `most`; `NotFound` as
    /// `io::ErrorKind::NotFound`.
    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64>;
    fn exists(&self, key: &str) -> io::Result<bool>;
    /// Keys under `prefix` after `after`, ascending, each with its size;
    /// `each` false stops.
    fn list(
        &self,
        prefix: &str,
        after: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()>;
    /// The first key under `prefix` (one ListObjectsV2 page of
    /// `max-keys=1`): a slot numbered down is the newest.
    fn first(&self, prefix: &str) -> io::Result<Option<String>>;
    fn delete(&self, key: &str) -> io::Result<()>;
    /// Uploads in progress under `prefix` whose key `stale` says to abort;
    /// how many.
    fn abort_uploads(&self, prefix: &str, stale: &dyn Fn(&str) -> bool) -> io::Result<usize>;
}

/// How a create ended: the key made by this call; there already with the
/// body this call sent -- a resend of a create that had landed, its answer
/// lost -- or there with another body, which someone else wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Created {
    Created,
    Ours,
    Theirs,
}
