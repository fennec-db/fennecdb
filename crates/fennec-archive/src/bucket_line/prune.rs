//! What `--keep` lets go of in a bucket: by keys, decided by facts that
//! never change back -- an image older than the window, a generation over
//! -- so a prune holds no lease, and a holder's prune that lands late finds
//! nothing the line needs (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! Kept: the newest image a restore would use taken by the window's start,
//! and everything after it; `began`; every claim, which stops a candidate
//! from claiming a number already used; every `.start`, which bounds the
//! generation before it -- one deleted would widen that generation's range
//! over a passed-over holder's late objects; and every slot of a
//! generation that may live, since a deleted slot takes a new create and
//! a candidate working from an old view would win it while the holder
//! renews on later slots.

use super::names::{self, Name};
use super::read::View;
use super::Line;
use fennec_http::objects::Objects;
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// How many deletes run at once: DELETE is free, and single, as
/// DeleteObjects wants a checksum header an MD5 is not worth for a free
/// call.
const DELETING: usize = 8;

/// What a prune let go of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    pub images: usize,
    pub writes: usize,
    pub slots: usize,
    pub records: usize,
}

fn keys(objects: &dyn Objects, prefix: &str) -> io::Result<Vec<(Name, String)>> {
    let mut out = Vec::new();
    objects.list(prefix, "", &mut |k, _| {
        // A key that names nothing of a line is no prune's to delete.
        if let Some(n) = Name::parse(k) {
            out.push((n, k.to_string()));
        }
        true
    })?;
    Ok(out)
}

/// Whether generation `g` is over: its `.end`, or a slot taken for the
/// next with the next claimed.
fn over(objects: &dyn Objects, view: &View, g: u64) -> io::Result<bool> {
    if view.ended(g) {
        return Ok(true);
    }
    let next = g.saturating_add(1);
    if !view.gens.get(&next).is_some_and(|n| n.claimed) {
        return Ok(false);
    }
    let prefix = format!("{}{g:010}/", names::LEASES);
    let Some(key) = objects.first(&prefix)? else {
        return Ok(false);
    };
    let mut body = Vec::new();
    match objects.get(&key, super::records::RECORD_MOST as u64, &mut body) {
        Ok(_) => Ok(super::records::Slot::parse(&body).is_ok_and(|s| s.taken_for == Some(next))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Lets go of what no restore within `keep_ms` of `now_ms` needs, and of
/// the slots of generations that are over.
pub fn prune(line: &Line, keep_ms: u64, now_ms: u64) -> io::Result<Pruned> {
    let o = &*line.objects;
    let view = View::read(line)?;
    let cutoff = now_ms.saturating_sub(keep_ms);
    let mut pruned = Pruned::default();
    let mut gone: Vec<String> = Vec::new();

    // Each generation's range, read once down the chain.
    let mut ranges: BTreeMap<u64, Option<(u64, Option<u64>)>> = BTreeMap::new();
    for &g in view.gens.keys() {
        ranges.insert(g, view.range(g)?);
    }
    let range = |g: u64| ranges.get(&g).copied().flatten();
    let images = keys(o, names::IMAGES)?;
    let usable = |n: &Name| matches!(*n, Name::Image { seq, gen, .. } if range(gen).is_some_and(|(from, until)| seq >= from && until.is_none_or(|u| seq <= u)));
    let at = |n: &Name| match *n {
        Name::Image { seq, time, .. } => (seq, time),
        _ => (0, 0),
    };
    let base = images
        .iter()
        .filter(|(n, _)| usable(n) && at(n).1 <= cutoff)
        .map(|(n, _)| at(n))
        .max()
        .or_else(|| {
            images
                .iter()
                .filter(|(n, _)| usable(n))
                .map(|(n, _)| at(n))
                .min()
        });
    if let Some((seq, time)) = base {
        let base_gen = images
            .iter()
            .find(|(n, _)| usable(n) && at(n) == (seq, time))
            .and_then(|(n, _)| n.gen())
            .unwrap_or(0);
        for (n, k) in &images {
            if at(n) < (seq, time) {
                gone.push(k.clone());
                pruned.images += 1;
            }
        }
        for (n, k) in keys(o, names::ROLLUPS)? {
            if matches!(n, Name::Rollup { last, .. } if last <= seq) {
                gone.push(k);
                pruned.writes += 1;
            }
        }
        // A segment a restore reads ends where the next one it reads
        // begins; one no restore reads -- of no generation's range -- is
        // let go of once it begins before the image.
        let segments: Vec<(u64, bool, String)> = keys(o, names::SEGMENTS)?
            .into_iter()
            .filter_map(|(n, k)| match n {
                Name::Segment { first, gen } => {
                    let read = range(gen).is_some_and(|(from, until)| {
                        first > from && until.is_none_or(|u| first <= u)
                    });
                    Some((first, read, k))
                }
                _ => None,
            })
            .collect();
        // Listed in key order, which is the first change's: no sort.
        let read: Vec<u64> = segments.iter().filter(|s| s.1).map(|s| s.0).collect();
        for (first, is_read, k) in segments {
            let let_go = match is_read {
                true => read
                    .iter()
                    .filter(|&&f| f > first)
                    .min()
                    .is_some_and(|&next| next.saturating_sub(1) <= seq),
                false => first <= seq,
            };
            if let_go {
                gone.push(k);
                pruned.writes += 1;
            }
        }
        // A generation's want, end and histories, once its range ends
        // before the image kept and the image is a later one's.
        for (&g, gen) in &view.gens {
            let ends_before = range(g).is_some_and(|(_, until)| until.is_some_and(|u| u <= seq));
            let unbegun = !gen.started && g < base_gen;
            if g < base_gen && (ends_before || unbegun) {
                if gen.wanted {
                    gone.push(Name::Want(g).key());
                    pruned.records += 1;
                }
                if gen.ended {
                    gone.push(Name::End(g).key());
                    pruned.records += 1;
                }
                for (n, k) in keys(o, &format!("{}{g:010}.", names::HISTORIES))? {
                    if n.gen() == Some(g) {
                        gone.push(k);
                        pruned.records += 1;
                    }
                }
            }
        }
    }
    // A generation's slots, once it is over: never a live one's.
    for &g in view.gens.keys() {
        if over(o, &view, g)? {
            for (_, k) in keys(o, &format!("{}{g:010}/", names::LEASES))? {
                gone.push(k);
                pruned.slots += 1;
            }
        }
    }
    delete_all(o, &gone)?;
    Ok(pruned)
}

/// `keys` deleted, [`DELETING`] at a time.
fn delete_all(o: &dyn Objects, keys: &[String]) -> io::Result<()> {
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<io::Error>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..DELETING.min(keys.len()) {
            s.spawn(|| {
                while let Some(k) = keys.get(next.fetch_add(1, Ordering::SeqCst)) {
                    if let Err(e) = o.delete(k) {
                        failed
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_or_insert(e);
                        return;
                    }
                }
            });
        }
    });
    match failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
