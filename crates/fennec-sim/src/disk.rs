//! A node's disk: a `Sink` keeping the file's bytes in memory and how far
//! an fsync covered them, with the faults a disk has -- an fsync that
//! fails, a process's crash, which keeps every byte written, and a power
//! loss, which cuts what no fsync covered: cleanly, inside a record, or
//! with zeros after the cut or in its place (`tests/model/draw.rs`'s `Cut`).
//! Never the OS's file layer, which the power-cut workflows hold.

use fennec_core::error::{Error, Result};
use fennec_core::prelude::*;
use std::sync::{Arc, Mutex};

/// A file in memory: what was appended, and how far an fsync covered it.
#[derive(Debug, Default)]
pub struct File {
    pub bytes: Vec<u8>,
    pub synced: usize,
    /// The next fsync fails.
    pub fail_next_sync: bool,
}

/// The disk a node's database writes through, shared with the scheduler,
/// which crashes it.
#[derive(Clone, Debug, Default)]
pub struct Disk(pub Arc<Mutex<File>>);

/// How a power loss leaves the bytes past the last fsync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// Cut at a byte: a clean cut where it falls between records, a torn
    /// record where it falls inside one.
    At,
    /// Cut, then this many zeros: a file the disk grew and never wrote.
    Zeros(usize),
    /// Zeros from the cut to the end, the file as long as it was: pages a
    /// power loss lost.
    Zeroed,
}

impl Disk {
    /// A new file: the format's magic, synced.
    pub fn new() -> Disk {
        let d = Disk::default();
        {
            let mut f = d.file();
            f.bytes = fennec_core::engine::MAGIC.to_vec();
            f.synced = f.bytes.len();
        }
        d
    }

    pub fn file(&self) -> std::sync::MutexGuard<'_, File> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A power loss's cut, from a draw: where past the last fsync, and how.
    pub fn power_cut(&self, draw: u64) -> (usize, Cut) {
        let f = self.file();
        let room = (f.bytes.len() - f.synced) as u64 + 1;
        let at = f.synced + (draw % room) as usize;
        let cut = match (draw >> 32) % 3 {
            0 => Cut::At,
            1 => Cut::Zeros(1 + ((draw >> 40) % 64) as usize),
            _ => Cut::Zeroed,
        };
        (at, cut)
    }

    /// The database this disk holds after a crash: every byte for a
    /// process's (`power` none), the bytes a power loss left otherwise.
    /// The file is cut back to what the open took, as `fs::open` cuts it
    /// before the next append: a write appended after torn bytes would be
    /// read back as the rest of them, and lost at the open after.
    pub fn reopen(&self, power: Option<(usize, Cut)>) -> (Database, String) {
        let bytes = {
            let mut f = self.file();
            if let Some((at, cut)) = power {
                let len = f.bytes.len();
                match cut {
                    Cut::At => f.bytes.truncate(at),
                    Cut::Zeros(n) => {
                        f.bytes.truncate(at);
                        f.bytes.resize(at + n, 0);
                    }
                    Cut::Zeroed => f.bytes[at..len].fill(0),
                }
            }
            f.bytes.clone()
        };
        let mut db = Database::with_sink(Box::new(self.clone()));
        let took = match bytes.len() > fennec_core::engine::MAGIC.len() {
            true => db.load(&bytes).expect("a file a crash left opens"),
            false => bytes.len(),
        };
        let mut f = self.file();
        f.bytes.truncate(took);
        f.synced = f.synced.min(took);
        (db, format!("{} bytes, {took} taken", bytes.len()))
    }
}

impl Sink for Disk {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.file().bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, bytes: &[u8]) -> Result<()> {
        // A side file fsynced and renamed into place.
        let mut f = self.file();
        f.bytes = bytes.to_vec();
        f.synced = f.bytes.len();
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        let mut f = self.file();
        if f.fail_next_sync {
            f.fail_next_sync = false;
            return Err(Error::Io("injected: the fsync failed".into()));
        }
        f.synced = f.bytes.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(db: &Database) -> usize {
        match db.query(&fennec_ql::parse_one("get t").unwrap(), &[]) {
            Ok(Response::Rows(rs)) => rs.rows.len(),
            _ => 0,
        }
    }

    /// A torn tail is cut back to what the open took, so a write appended
    /// after the reopen is read back by the next open.
    #[test]
    fn a_torn_tail_is_cut_before_the_next_append() {
        let disk = Disk::new();
        let mut db = Database::with_sink(Box::new(disk.clone()));
        for q in ["create collection t (n int)", "put t {n: 1}"] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        db.sync().unwrap();
        let synced = disk.file().bytes.len();
        db.execute(&fennec_ql::parse_one("put t {n: 2}").unwrap())
            .unwrap();
        let len = disk.file().bytes.len();
        // Inside the unsynced record, with zeros after.
        let (mut db, _) = disk.reopen(Some(((synced + len) / 2, Cut::Zeros(7))));
        assert_eq!(disk.file().bytes.len(), synced);
        assert_eq!(rows(&db), 1);
        db.execute(&fennec_ql::parse_one("put t {n: 3}").unwrap())
            .unwrap();
        let (db, _) = disk.reopen(None);
        assert_eq!(rows(&db), 2);
    }
}
