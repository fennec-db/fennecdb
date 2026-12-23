//! The documents' maps' floor (`DocMap::cut_before`), judged by a model
//! that knows only each id's number and the next new id, and by main's map
//! itself: its code as it stood before the floor, driven by the same
//! writes, whose bytes -- as the counting allocator of `id_floor_tests`
//! reads them -- the floor's are held at or under, and whose array the
//! floor's is a suffix of.

use super::id_floor_tests::{asked, forget_maps, map_real, Rng};
use super::*;
use std::collections::BTreeMap;

/// Main's `DocMap` (`store.rs` at a2e8dd4c), its code as it was: the array
/// from id 1 to the highest, the sparse map past the gap, a sparse number
/// the array grows over left in the map until its id is written again.
/// Its map hashes with the floor's keys, so that the two maps, given the
/// same ids in the same order, take the same room.
struct MainDocs {
    dense: Vec<u32>,
    sparse: ById<u32>,
    count: usize,
}

impl MainDocs {
    fn new(keys: &crate::maps::IdKeys) -> MainDocs {
        MainDocs {
            dense: Vec::new(),
            sparse: ById::with_hasher(keys.clone()),
            count: 0,
        }
    }

    fn in_dense(&self, id: DocId) -> bool {
        id >= 1 && id <= self.dense.len() as u64
    }

    fn get(&self, id: DocId) -> u32 {
        if self.in_dense(id) {
            let n = self.dense[id as usize - 1];
            if n != 0 || self.sparse.is_empty() {
                return n;
            }
        }
        self.sparse.get(&id).copied().unwrap_or(0)
    }

    fn insert(&mut self, id: DocId, n: u32) -> Option<u32> {
        if !self.in_dense(id) && id >= 1 && id - self.dense.len() as u64 <= MAX_DENSE_GAP {
            self.dense.resize(id as usize, 0);
        }
        let old = match self.in_dense(id) {
            true => match std::mem::replace(&mut self.dense[id as usize - 1], n) {
                0 => self.take_sparse(id),
                old => old,
            },
            false => self.sparse.insert(id, n).unwrap_or(0),
        };
        if old != 0 {
            return Some(old);
        }
        self.count += 1;
        None
    }

    fn remove(&mut self, id: DocId) -> Option<u32> {
        let old = match self.in_dense(id) {
            true => match std::mem::replace(&mut self.dense[id as usize - 1], 0) {
                0 => self.take_sparse(id),
                old => old,
            },
            false => self.take_sparse(id),
        };
        if old == 0 {
            return None;
        }
        self.count -= 1;
        Some(old)
    }

    fn take_sparse(&mut self, id: DocId) -> u32 {
        match self.sparse.is_empty() {
            true => 0,
            false => self.sparse.remove(&id).unwrap_or(0),
        }
    }

    fn reserve(&mut self, n: usize) {
        self.dense.reserve(n);
    }

    fn shrink_to_fit(&mut self) {
        self.dense.shrink_to_fit();
        self.sparse.shrink_to_fit();
    }

    /// Its array's allocation and its map's, as the allocator gave them.
    fn bytes(&self) -> usize {
        self.dense.capacity() * 4 + map_real(&self.sparse)
    }
}

/// The floor's map's allocations, as [`MainDocs::bytes`] reads main's: its
/// array's, its sparse map's, and where ids are below the floor their map's.
fn bytes(m: &DocMap) -> usize {
    m.dense.capacity() * 4 + map_real(&m.sparse) + m.under.as_ref().map_or(0, map_real)
}

/// The map held to main's after every write: its bytes at or under main's;
/// its array main's from its floor to the same end, holding main's room at
/// a floor of 1 and main's room less the floor's at most above it, `room`
/// main's then; its sparse map main's, to its room; its count main's.
fn held(m: &DocMap, main: &MainDocs, what: &str) {
    let shown = || {
        format!(
            "{} bytes where main's held {} (array {} of {} at floor {}, room {}, map {} of {} \
             with {} below; main's array {} of {}, map {} of {})",
            bytes(m),
            main.bytes(),
            m.dense.len(),
            m.dense.capacity(),
            m.floor,
            m.room,
            m.sparse.len(),
            m.sparse.capacity(),
            m.floor().1,
            main.dense.len(),
            main.dense.capacity(),
            main.sparse.len(),
            main.sparse.capacity()
        )
    };
    let end = m.floor - 1 + m.dense.len() as u64;
    // Past the slots an array spans whatever it holds, main's went on over
    // gaps out of proportion to its ids, whose ids lie in the map here
    // ([`in_proportion`]): the layouts are no longer one. The array ends
    // within main's, and the map is over by itself at the most, where
    // main's room took its ids already.
    let past = main.dense.len() as u64 > DENSE_FREE;
    let map = if past { map_real(&m.sparse) } else { 0 };
    assert!(bytes(m) <= main.bytes() + map, "{what}: {}", shown());
    if past {
        assert!(end <= main.dense.len() as u64, "{what}: {}", shown());
        return;
    }
    assert_eq!(end, main.dense.len() as u64, "{what}: the end, {}", shown());
    match m.floor {
        1 => assert_eq!(
            m.dense.capacity(),
            main.dense.capacity(),
            "{what}: main's room, {}",
            shown()
        ),
        _ => assert!(
            m.room == main.dense.capacity() as u64
                && m.dense.capacity() as u64 + m.floor - 1 <= m.room,
            "{what}: within main's room, {}",
            shown()
        ),
    }
    assert!(
        m.sparse.len() == main.sparse.len() && m.sparse.capacity() == main.sparse.capacity(),
        "{what}: main's map, {}",
        shown()
    );
    assert_eq!(m.len(), main.count, "{what}: the count, {}", shown());
}

/// The block open: each write's id and the number it had, and the next
/// new id where it began.
struct Open {
    undo: Vec<(DocId, u32)>,
    next_id: DocId,
}

/// A map, the model and main's map driven together, a block at a time, as
/// an index's owner drives its map: a block's first write asks the cut
/// with the next new id where the block began, a block put back writes
/// each id's number back, its last write first.
struct Run {
    m: DocMap,
    main: MainDocs,
    model: BTreeMap<DocId, u32>,
    next_id: DocId,
    block: Option<Open>,
    wrote: bool,
    n: u32,
    cuts: usize,
    belows: usize,
    drops: usize,
}

impl Run {
    fn new() -> Run {
        forget_maps();
        let m = DocMap::default();
        let main = MainDocs::new(m.sparse.hasher());
        Run {
            m,
            main,
            model: BTreeMap::new(),
            next_id: 1,
            block: None,
            wrote: false,
            n: 0,
            cuts: 0,
            belows: 0,
            drops: 0,
        }
    }

    /// A number of its own, above zero.
    fn number(&mut self) -> u32 {
        self.n = self.n % 1_000_000 + 1;
        self.n
    }

    /// `f`'s writes as one block, put back where `back` says.
    fn block(&mut self, back: bool, f: impl FnOnce(&mut Run)) {
        self.block = Some(Open {
            undo: Vec::new(),
            next_id: self.next_id,
        });
        self.wrote = false;
        f(self);
        let open = self.block.take().unwrap();
        if back {
            for &(id, n) in open.undo.iter().rev() {
                self.set(id, n);
            }
            self.next_id = open.next_id;
        }
    }

    /// `id` given `n`, 0 taking it out, in the open block: the cut asked at
    /// its first write.
    fn write(&mut self, id: DocId, n: u32) {
        if !self.wrote {
            self.wrote = true;
            let (floor, below) = self.m.floor();
            self.m.cut_before(self.block.as_ref().unwrap().next_id);
            self.cuts += (self.m.floor > floor) as usize;
            assert_eq!(self.m.floor().1, below, "a cut moves no id below the floor");
        }
        let was = self.model.get(&id).copied().unwrap_or(0);
        self.block.as_mut().unwrap().undo.push((id, was));
        self.set(id, n);
    }

    /// `id` given `n` in the map, main's and the model, each answer the
    /// same, and the map held to main's.
    fn set(&mut self, id: DocId, n: u32) {
        let (floor, below) = self.m.floor();
        let (ours, mains) = match n {
            0 => (self.m.remove(id), self.main.remove(id)),
            n => (self.m.insert(id, n), self.main.insert(id, n)),
        };
        let was = match n {
            0 => self.model.remove(&id),
            n => self.model.insert(id, n),
        };
        assert_eq!((ours, mains), (was, was), "{id} given {n}");
        assert_eq!(self.m.get(id), n, "{id} read back");
        assert_eq!(self.main.get(id), n, "{id} read back from main's");
        if n != 0 && id != 0 && id < floor && self.m.floor().0 == floor {
            self.belows += (self.m.floor().1 > below) as usize;
        }
        self.drops += (floor > 1 && self.m.floor().0 == 1) as usize;
        held(&self.m, &self.main, &format!("{id} given {n}"));
    }

    fn put_new(&mut self) -> DocId {
        let id = self.next_id;
        self.next_id += 1;
        let n = self.number();
        self.write(id, n);
        id
    }

    /// `id` from outside: one within the gap of the next new id raises it
    /// past it, as a store's does; one past the gap does not, as a
    /// replica's pending row does not, so that the array grows over it in
    /// the sparse map, and a cut raises the floor past it there.
    fn put(&mut self, id: DocId) {
        let n = self.number();
        self.write(id, n);
        if id >= self.next_id && id - self.next_id < MAX_DENSE_GAP {
            self.next_id = id + 1;
        }
    }

    fn del(&mut self, id: DocId) {
        self.write(id, 0);
    }

    /// Every id the model holds reads back, and ids it does not read none,
    /// from the map and from main's; the map's entries are the model's.
    fn judge(&self, what: &str) {
        for (&id, &n) in &self.model {
            assert_eq!(self.m.get(id), n, "{what}: {id}");
        }
        let entries: Vec<(DocId, u32)> = self.model.iter().map(|(&k, &n)| (k, n)).collect();
        assert_eq!(self.m.entries(), entries, "{what}: the entries");
        let end = self.next_id + 2 * MAX_DENSE_GAP;
        for id in (0..end.min(200_000)).step_by(13).chain([1 << 52, u64::MAX]) {
            if !self.model.contains_key(&id) {
                assert_eq!((self.m.get(id), self.main.get(id)), (0, 0), "{what}: {id}");
            }
        }
        held(&self.m, &self.main, what);
    }

    /// The oldest live id at or past `from`.
    fn oldest(&self, from: DocId) -> Option<DocId> {
        self.model.range(from..).next().map(|(&k, _)| k)
    }
}

/// One phase of writes drawn from `g`, in blocks, some of them put back.
fn phase(r: &mut Run, g: &mut Rng) {
    let back = |g: &mut Rng| g.chance(8);
    match g.below(11) {
        // A queue: a row in and the oldest out, `live` held.
        0..=2 => {
            let live = 50 + g.below(1_500) as usize;
            for _ in 0..1 + g.below(4_000) {
                let n = 1 + g.below(8);
                r.block(back(g), |r| {
                    for _ in 0..n {
                        r.put_new();
                        if r.model.len() > live {
                            let id = r.oldest(0).unwrap();
                            r.del(id);
                        }
                    }
                });
            }
        }
        // A stack: the newest in and out, beside long-lived rows.
        3 => {
            for _ in 0..1 + g.below(1_000) {
                r.block(back(g), |r| {
                    match r.model.len() > 10 && r.model.len() % 3 == 0 {
                        true => {
                            let id = *r.model.keys().next_back().unwrap();
                            r.del(id);
                        }
                        false => _ = r.put_new(),
                    }
                });
            }
        }
        // The oldest rows deleted in one block, in each order, as a refused
        // `del q where id <= n order id desc` puts them back.
        4 => {
            let take: Vec<DocId> = r
                .model
                .keys()
                .copied()
                .take(g.below(3_000) as usize)
                .collect();
            let desc = g.chance(2);
            r.block(back(g), |r| {
                let mut take = take;
                if desc {
                    take.reverse();
                }
                take.into_iter().for_each(|id| r.del(id));
            });
        }
        // Ids from outside: below the floor, at random under the next id,
        // a stride past the end, 0 and 2^52; written and deleted in no order.
        5 | 6 => {
            for _ in 0..1 + g.below(600) {
                let floor = r.m.floor;
                let id = match g.below(8) {
                    0..=3 if floor > 1 => 1 + g.below(floor - 1),
                    0..=4 => g.below(r.next_id.max(2)),
                    5 => {
                        r.next_id + [2, 64, 1_000, 4_095, 4_096, 4_097, 10_000][g.below(7) as usize]
                    }
                    6 => [0, 1 << 52][g.below(2) as usize],
                    _ => match r.model.keys().nth(g.below(r.model.len() as u64) as usize) {
                        Some(&id) => id,
                        None => 1,
                    },
                };
                let del = g.chance(3);
                r.block(back(g), |r| match del {
                    true => r.del(id),
                    false => r.put(id),
                });
            }
        }
        // Rows written over with numbers of their own.
        7 => {
            for _ in 0..1 + g.below(500) {
                let Some(&id) = r
                    .model
                    .keys()
                    .nth(g.below(r.model.len().max(1) as u64) as usize)
                else {
                    break;
                };
                r.block(back(g), |r| r.put(id));
            }
        }
        // A graph's restore reserves room, a text index's build gives its
        // slack back, outside any block.
        8 => {
            let n = g.below(5_000) as usize;
            r.m.reserve(n);
            r.main.reserve(n);
            held(&r.m, &r.main, "reserved");
        }
        9 => {
            r.m.shrink_to_fit();
            r.main.shrink_to_fit();
            forget_maps();
            held(&r.m, &r.main, "shrunk");
        }
        // Rarely, a map cleared, as its index's is, beside main's.
        _ => {
            if g.chance(6) {
                r.m.clear();
                r.main = MainDocs::new(r.m.sparse.hasher());
                r.main.count = 0;
                r.model.clear();
                forget_maps();
                held(&r.m, &r.main, "cleared");
            }
        }
    }
}

/// The map, main's and the model driven side by side, 40 phases a seed:
/// queues, stacks, batches of the oldest deleted in each order, ids from
/// outside below the floor and past the gap, rows written over, blocks put
/// back, room reserved and given back, maps cleared. After every write the
/// map's bytes are at or under main's as the allocator reads them, its end
/// main's, its room within main's and its sparse map main's; after each
/// phase every id reads back. 40 seeds by default, `FENNEC_DOC_FLOOR_SEEDS`
/// more, `FENNEC_DOC_FLOOR_SEED=n` the one a failure names.
#[test]
fn the_doc_map_holds_every_workload_under_mains_memory_and_reads_back() {
    let seeds: Vec<u64> = match std::env::var("FENNEC_DOC_FLOOR_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => {
            let n = std::env::var("FENNEC_DOC_FLOOR_SEEDS")
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(40);
            (1..=n).collect()
        }
    };
    let (mut cuts, mut belows, mut drops) = (0, 0, 0);
    for seed in seeds {
        let result = std::panic::catch_unwind(|| {
            let mut g = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let mut r = Run::new();
            for p in 0..40 {
                phase(&mut r, &mut g);
                r.judge(&format!("seed {seed}, phase {p}"));
            }
            (r.cuts, r.belows, r.drops)
        });
        match result {
            Ok((c, b, d)) => (cuts, belows, drops) = (cuts + c, belows + b, drops + d),
            Err(e) => {
                eprintln!("seed {seed} failed: FENNEC_DOC_FLOOR_SEED={seed} reruns it");
                std::panic::resume_unwind(e);
            }
        }
    }
    println!("{cuts} cuts, {belows} ids written below a floor, {drops} drops");
    assert!(
        cuts > 0 && belows > 0 && drops > 0,
        "{cuts} {belows} {drops}"
    );
}

/// A queue's map: cut as its first half empties, its bytes main's at first
/// and its live rows' after, an id written below the floor in the map
/// apart, and the floor dropped to 1, main's array in main's room, once
/// those ids cost more than its slots.
#[test]
fn a_queues_map_is_cut_and_drops_in_mains_room() {
    let mut r = Run::new();
    for _ in 0..1_000 {
        r.block(false, |r| _ = r.put_new());
    }
    r.block(false, |r| (1..=600).for_each(|id| r.del(id)));
    r.block(false, |r| _ = r.put_new());
    assert_eq!((r.m.floor, r.m.dense.len()), (601, 401));
    assert_eq!(
        r.m.dense.capacity(),
        1_024 - 600,
        "main's room past the floor"
    );
    // Below the floor: the map apart, until it outweighs the slots.
    let mut written = 0;
    while r.m.floor > 1 {
        r.block(false, |r| r.put(1 + written));
        written += 1;
        if r.m.floor > 1 {
            assert_eq!(r.m.floor().1 as u64, written);
        }
    }
    // 600 slots, 2 400 bytes: 256 buckets of 17 bytes, 4 368, outweigh them
    // at the 113th id, the map's growth past 112, where 128 buckets, 2 192
    // bytes, did not.
    assert_eq!(written, 113);
    assert_eq!((r.m.dense.len(), r.m.dense.capacity()), (1_001, 1_024));
    assert!(r.m.under.is_none());
    r.judge("dropped");
}

/// A sparse number the array grew over, left in the sparse map as main's
/// left it, then below a floor a cut raised past its empty slot: written
/// again, it moves from the sparse map into the map below the floor, as
/// main's took it into its slot, counted once; deleted, it leaves both.
#[test]
fn a_sparse_number_below_a_raised_floor_moves_into_the_map_below_it() {
    let mut r = Run::new();
    // Past the gap from an empty array: sparse, the next new id left at 1.
    r.block(false, |r| r.put(5_000));
    r.block(false, |r| (1..=4_000).for_each(|id| r.put(id)));
    // Within the gap of 4 000: the array grows over 5 000, left sparse.
    r.block(false, |r| r.put(6_000));
    assert_eq!((r.m.dense.len(), r.m.sparse.len()), (6_000, 1));
    r.block(false, |r| (1..=4_000).for_each(|id| r.del(id)));
    r.block(false, |r| r.put(5_000));
    assert_eq!(r.m.floor(), (6_000, 1), "cut past 5 000's empty slot");
    assert!(r.m.sparse.is_empty());
    assert_eq!(r.m.len(), 2);
    r.block(false, |r| r.del(5_000));
    assert_eq!((r.m.floor(), r.m.len()), ((6_000, 0), 1));
    r.judge("moved below");
}

/// The oracle reads a `DocMap`'s maps as hashbrown allocates them, as it
/// reads the id index's: a map churned with tombstones, counted as it was
/// built, is its clone's bytes.
#[test]
fn the_oracle_reads_a_doc_maps_own_bytes() {
    let mut g = Rng(0xd0c);
    let mut live: Vec<DocId> = Vec::with_capacity(20_000);
    let mut map: ById<u32> = ById::default();
    // The readings' own list allocated before the count starts.
    map_real(&map);
    let before = super::id_floor_tests::held_bytes();
    for step in 0..20_000u64 {
        match live.is_empty() || !g.chance(3) {
            true => {
                let id = 1 + g.below(1 << 40);
                if map.insert(id, 1).is_none() {
                    live.push(id);
                }
            }
            false => {
                let id = live.swap_remove(g.below(live.len() as u64) as usize);
                map.remove(&id);
            }
        }
        if step % 31 == 0 {
            let own = super::id_floor_tests::held_bytes().wrapping_sub(before);
            assert_eq!(asked(|| map.clone()), own, "step {step}");
        }
    }
}

/// A `sessions`-like churn, a million ids given and 3 000 live at any
/// time, in a queue and in `@ttl` sweeps of 55, a block each: the map's
/// bytes at their peak and at the end against main's, each step's at or
/// under main's (the array's alone: the sparse maps hold nothing here).
#[test]
fn a_sessions_churn_holds_its_live_rows_where_main_held_every_id() {
    for sweep in [1u64, 55] {
        let mut m = DocMap::default();
        let mut main = MainDocs::new(m.sparse.hasher());
        let (mut next, mut oldest) = (1u64, 1u64);
        let (mut peak, mut main_peak) = (0, 0);
        while next <= 1_000_000 {
            m.cut_before(next);
            for _ in 0..sweep {
                m.insert(next, 7);
                main.insert(next, 7);
                next += 1;
            }
            if next - oldest > 3_000 {
                m.cut_before(next);
                for _ in 0..sweep {
                    m.remove(oldest);
                    main.remove(oldest);
                    oldest += 1;
                }
            }
            let (ours, mains) = (m.dense.capacity() * 4, main.dense.capacity() * 4);
            assert!(
                ours <= mains,
                "{next}: {ours} bytes where main's held {mains}"
            );
            (peak, main_peak) = (peak.max(ours), main_peak.max(mains));
        }
        assert!(m.sparse.is_empty() && m.under.is_none());
        let end = (m.dense.capacity() * 4, main.dense.capacity() * 4);
        println!(
            "sweeps of {sweep}: {peak} bytes at the peak, {} at the end; main's {main_peak} and {}",
            end.0, end.1
        );
        assert!(peak <= 4 * 3_000 * 4 + 4 * 55 * 4, "{peak}");
        assert_eq!(main_peak, 4 << 20);
    }
}

/// The same churn after an open at 500 000 ids given: each index is built
/// again from the 3 000 rows left, whose ids lie past the array's reach of
/// an empty map, so every id goes to the sparse map -- the text index's
/// built from them and shrunk (`text_of`), a graph's restored with room
/// for its nodes first -- and stays there, as in main's, byte for byte:
/// no cut is due in an array that holds nothing. Main's map, not 4 MB:
/// 68 KB as it opens, 136 KB once its tombstones grow it.
#[test]
fn a_sessions_map_built_at_an_open_is_mains() {
    for room in [0usize, 3_000] {
        let mut m = DocMap::default();
        let mut main = MainDocs::new(m.sparse.hasher());
        forget_maps();
        m.reserve(room);
        main.reserve(room);
        let (mut next, mut oldest) = (500_001u64, 497_001u64);
        for id in oldest..next {
            m.insert(id, 7);
            main.insert(id, 7);
        }
        if room == 0 {
            m.shrink_to_fit();
            main.shrink_to_fit();
        }
        let opened = bytes(&m);
        let mut peak = opened;
        while next <= 1_000_000 {
            m.cut_before(next);
            m.insert(next, 7);
            main.insert(next, 7);
            next += 1;
            m.cut_before(next);
            m.remove(oldest);
            main.remove(oldest);
            oldest += 1;
            assert_eq!(bytes(&m), main.bytes(), "{next}");
            peak = peak.max(bytes(&m));
        }
        assert_eq!((m.floor, m.dense.len(), m.sparse.len()), (1, 0, 3_000));
        println!(
            "room for {room}: {opened} bytes as it opens, {peak} at the peak, {} at the end",
            bytes(&m)
        );
        assert!(peak <= 2 * opened, "{peak}");
    }
}
