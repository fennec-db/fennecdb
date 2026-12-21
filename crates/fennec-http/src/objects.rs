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
    /// `io::ErrorKind::NotFound`. On an error `out` may hold the object's
    /// first bytes, which the caller drops: they are written as they come,
    /// a read cut off going on into the same writer.
    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64>;
    fn exists(&self, key: &str) -> io::Result<bool>;
    /// Keys under `prefix` after `after`, ascending by their bytes, each
    /// with its size; `each` false stops. A store's listing in another
    /// order -- R2's, where one key is a proper prefix of another
    /// ([`Order`]) -- is refused, `InvalidData`, before `each` sees it.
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
    /// how many. Every one is tried: an abort that fails is counted and
    /// the rest go on, the call then an error naming how many were left
    /// and the first one's error.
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

/// The order a store lists keys in. S3, MinIO and SeaweedFS list by the
/// keys' bytes. R2 lists a key as if it ended with a byte between `9`
/// (0x39) and `:` (0x3A), measured with probe objects on 14 December 2026:
/// `a!`, `a.`, `a/x`, `a0` and `a9` came before `a`, and `a:`, `aA` and
/// `aa` after it. The two differ only where one key is a proper prefix of
/// another, and a line writes no such pair (fennec-archive's
/// `bucket_line::names`), so its listings are in byte order on either,
/// which the client holds them to (`fennec-bucket`'s `xml::list_page`).
/// The stores of the tests list in R2's unless a test asks for bytes
/// (fennec-archive's `bucket_line::mem::MemObjects`,
/// `fennec-bucket`'s stand-in): a key form a line gains that begins
/// another fails every test that lists it, not one that asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Bytes,
    R2,
}

impl Order {
    /// `a` against `b` as the store lists them.
    pub fn cmp(self, a: &str, b: &str) -> std::cmp::Ordering {
        match self {
            Order::Bytes => a.cmp(b),
            Order::R2 => as_r2_lists(a).cmp(as_r2_lists(b)),
        }
    }
}

/// `s` as R2 compares it: each byte doubled, and an end after the last of
/// `9`'s doubled and one -- between `9`'s and `:`'s, and no byte's.
fn as_r2_lists(s: &str) -> impl Iterator<Item = u16> + '_ {
    s.bytes()
        .map(|b| 2 * u16::from(b))
        .chain(std::iter::once(2 * 0x39 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The probe keys as R2 listed them on 14 December 2026, and the old
    /// line's `gen/` as it listed it. Mutation: R2's order as bytes'.
    #[test]
    fn r2_lists_as_measured() {
        let measured = [
            "a!", "a+", "a,", "a.", "a/x", "a0", "a9", "a", "a:", "a@", "aA", "aZ", "a[", "a_",
            "a`", "aa",
        ];
        let mut keys = measured.to_vec();
        keys.reverse();
        keys.sort_by(|a, b| Order::R2.cmp(a, b));
        assert_eq!(keys, measured);
        keys.sort_by(|a, b| Order::Bytes.cmp(a, b));
        assert_eq!(keys[0], "a");
        let mut old = vec![
            "gen/0000000001",
            "gen/0000000001.end",
            "gen/0000000001.start",
        ];
        old.sort_by(|a, b| Order::R2.cmp(a, b));
        assert_eq!(
            old,
            [
                "gen/0000000001.end",
                "gen/0000000001.start",
                "gen/0000000001"
            ]
        );
    }
}
