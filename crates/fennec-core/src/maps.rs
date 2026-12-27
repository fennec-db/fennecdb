//! The hash maps the derived indexes are built into.
//!
//! In the browser, std's SipHash takes its keys from where a value on the
//! stack and one on the heap lie -- wasm32-unknown-unknown has no source of
//! randomness -- and those are the same in every page, so it keeps out
//! nothing there that a fixed hash lets in. The browser's maps hash a word
//! at a time with a rotate and a multiply instead (`Fx`, as rustc hashes):
//! the first `match` over 20 000 short texts builds its index in 7.5 ms
//! against 8.0, a hash index 3.12 against 3.45, for 69 bytes brotli. A
//! server keeps SipHash, keyed at random, against keys written to collide.
//!
//! A simulation's build (`--cfg fennec_sim`) hashes as the browser does: it
//! runs each seed twice, each run a process of its own, and compares what
//! the two did, so every map must hold its keys in one order in both. It
//! may where a server may not: a simulation is never served, so no one
//! writes its keys to collide, and no release is built with the cfg --
//! every crate that ships refuses it.

use crate::value::DocId;
use std::borrow::Borrow;
use std::collections::HashMap;
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
use std::hash::BuildHasher;
use std::hash::{Hash, Hasher};

/// What builds an index map's hashers: `Fx` in the browser and in a
/// simulation's build, std's random keys everywhere else, which a Durable
/// Object's module has of its host ([`keyed`]).
#[cfg(any(all(target_arch = "wasm32", not(feature = "statements")), fennec_sim))]
pub type Keys = std::hash::BuildHasherDefault<Fx>;
#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
pub type Keys = std::collections::hash_map::RandomState;
#[cfg(all(target_arch = "wasm32", feature = "statements", not(fennec_sim)))]
pub use keyed::Keys;

/// A Durable Object's hashers: std's, begun with a number its host drew, where
/// wasm32 has none to draw and std's own keys there are the same in every
/// module. A page's rows are its own user's; an object's callers write its rows
/// and its searches, and keys that share a known hash are found by the thousand
/// a second: 50 000 rows of one `@hash` key's, 1.4 MB, held the first read after
/// every opening 14 s, where as many others hold it 24 ms.
#[cfg(any(test, all(target_arch = "wasm32", feature = "statements")))]
pub mod keyed {
    use std::hash::{BuildHasher, DefaultHasher, Hasher};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    static DRAWN: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

    /// Takes the number each map made from now on hashes by. Its host says it
    /// before it opens a database: a map keeps the one it was made with.
    pub fn draw(number: [u32; 4]) {
        for (held, n) in DRAWN.iter().zip(number) {
            held.store(n, Relaxed);
        }
    }

    /// The hasher every key begins with, the number already in it.
    #[derive(Clone)]
    pub struct Keys(DefaultHasher);

    impl Default for Keys {
        fn default() -> Self {
            let mut h = DefaultHasher::new();
            for held in &DRAWN {
                h.write_u32(held.load(Relaxed));
            }
            Keys(h)
        }
    }

    impl BuildHasher for Keys {
        type Hasher = DefaultHasher;
        #[inline]
        fn build_hasher(&self) -> DefaultHasher {
            self.0.clone()
        }
    }
}

/// A map a derived index is built into.
pub type Map<K, V> = HashMap<K, V, Keys>;

/// A map whose growth is paid a share at a time. A map that outgrows its
/// table moves every key into one twice its size, in the one insert that
/// found it full and under whatever lock its caller holds: the `@unique`
/// index over a ledger's journal went from 1.8 to 3.7 million keys in one
/// transfer, 150 ms with every request on the server waiting for it, and a
/// `@hash` or `@unique` field of a value a row -- an email, an order's
/// reference, an idempotency key -- does that at every doubling, each
/// twice as long as the last: 7, 19, 49, 108 and 240 ms from 229 376 keys
/// to 3.7 million; a text index's terms 9-10, 23-25, 55-59, 125-132 and
/// 276-324 ms over the same doublings. So natively a map past [`SPLIT_AT`] keys
/// is split into [`SHARDS`] maps, and each grows on its own: a 256th of
/// the keys at a time.
///
/// Natively each key is kept beside its hash ([`Hashed`]), which its table
/// takes as it is ([`Pass`]): a lookup hashes the key once, with the map's
/// own random SipHash keys, and its shard is bits of that hash. Picked by
/// an `Fx` of the key, each shard then hashing it again with keys of its
/// own -- read from the shard, after the pick -- a lookup over a million
/// keys took 94 to 135 ns, over four million 121 to 144, against 68 to 87
/// and 83 to 93 now, under the split 33 to 42 against 24 to 34; the
/// index's build after an open is 15 to 25% quicker, and a table grows and
/// the split moves its keys with no key hashed again (the split's put 6 to
/// 8 ms -> 2.5 to 3.6). What it costs is 8 bytes a key's slot: 48 -> 56 a
/// hash index's, 80 -> 88 a text index's. Kept whole, the table was taken
/// step by step from the old one into a new one instead -- a lookup looking
/// in both until the steps were done, which a map that stops taking keys
/// never finishes -- and lookups were 163 ns and the build a third slower.
#[cfg(not(target_arch = "wasm32"))]
pub struct Sharded<K, V> {
    /// What every key of this map is hashed with, drawn as it is made.
    keys: Keys,
    one: Stored<K, V>,
    /// Empty until the one map is split; then every key is in one of them.
    shards: Vec<Stored<K, V>>,
}

/// The browser's has one thread, a page's data, and the one map it had.
#[cfg(target_arch = "wasm32")]
pub struct Sharded<K, V> {
    one: Map<K, V>,
}

/// A native [`Sharded`]'s tables: each key beside its hash.
#[cfg(not(target_arch = "wasm32"))]
type Stored<K, V> = HashMap<Hashed<K>, V, std::hash::BuildHasherDefault<Pass>>;

/// Keys at which a [`Sharded`] map is split: as many as a table of 2^17
/// buckets holds, moved once into the shards in 2.5 to 3.6 ms, 4.9 to 5.3
/// a text index's. Split at 57 344 keys the longest pause was half, and
/// maps of half the size paid the shard's pick.
#[cfg(not(target_arch = "wasm32"))]
const SPLIT_AT: usize = 114_688;

/// How many maps a split one becomes.
#[cfg(not(target_arch = "wasm32"))]
const SHARDS: usize = 256;

/// The shard of [`SHARDS`] a hash's key is in: the byte below the seven
/// bits a table tags its buckets with -- picked by the top byte, every key
/// of a shard had one tag, and each probe read every key it passed.
#[cfg(not(target_arch = "wasm32"))]
#[inline]
fn shard(hash: u64) -> usize {
    (hash >> 49) as usize & (SHARDS - 1)
}

impl<K, V> Default for Sharded<K, V> {
    fn default() -> Self {
        Sharded {
            #[cfg(not(target_arch = "wasm32"))]
            keys: Keys::default(),
            one: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            shards: Vec::new(),
        }
    }
}

/// A key and its hash, as a native [`Sharded`] keeps them.
#[cfg(not(target_arch = "wasm32"))]
pub struct Hashed<K> {
    hash: u64,
    key: K,
}

/// What a key is looked up by: its hash and a form of it -- a `Hashed`
/// key, or the hash beside the form a caller holds (`&str` for a `String`).
#[cfg(not(target_arch = "wasm32"))]
trait Probe<Q: ?Sized> {
    fn hash(&self) -> u64;
    fn key(&self) -> &Q;
}

#[cfg(not(target_arch = "wasm32"))]
impl<K: Borrow<Q>, Q: ?Sized> Probe<Q> for Hashed<K> {
    fn hash(&self) -> u64 {
        self.hash
    }
    fn key(&self) -> &Q {
        self.key.borrow()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<Q: ?Sized> Probe<Q> for (u64, &Q) {
    fn hash(&self) -> u64 {
        self.0
    }
    fn key(&self) -> &Q {
        self.1
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a, K: Borrow<Q> + 'a, Q: ?Sized + 'a> Borrow<dyn Probe<Q> + 'a> for Hashed<K> {
    fn borrow(&self) -> &(dyn Probe<Q> + 'a) {
        self
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<Q: ?Sized + Eq> PartialEq for dyn Probe<Q> + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.hash() == other.hash() && self.key() == other.key()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<Q: ?Sized + Eq> Eq for dyn Probe<Q> + '_ {}

#[cfg(not(target_arch = "wasm32"))]
impl<Q: ?Sized> Hash for dyn Probe<Q> + '_ {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64(self.hash())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<K: Eq> PartialEq for Hashed<K> {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.key == other.key
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<K: Eq> Eq for Hashed<K> {}

#[cfg(not(target_arch = "wasm32"))]
impl<K> Hash for Hashed<K> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64(self.hash)
    }
}

/// A hash taken as it was written: a [`Hashed`] key's.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct Pass(u64);

#[cfg(not(target_arch = "wasm32"))]
impl Hasher for Pass {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(8) ^ b as u64;
        }
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

// A key is looked up as whatever form of it the caller holds -- the hash
// index's `&Vec<u8>`, the text index's `&str` -- and each form a caller
// passes is a copy of the search: the hash index takes its keys as the
// `Vec<u8>` the map holds for that reason, one copy rather than two.
#[cfg(not(target_arch = "wasm32"))]
impl<K: Hash + Eq, V> Sharded<K, V> {
    #[inline]
    fn hash<Q: Hash + ?Sized>(&self, key: &Q) -> u64 {
        use std::hash::BuildHasher;
        self.keys.hash_one(key)
    }

    /// The map a hash's key is in, or would go in.
    #[inline]
    fn of(&self, hash: u64) -> &Stored<K, V> {
        match self.shards.is_empty() {
            true => &self.one,
            false => &self.shards[shard(hash)],
        }
    }

    #[inline]
    fn of_mut(&mut self, hash: u64) -> &mut Stored<K, V> {
        match self.shards.is_empty() {
            true => &mut self.one,
            false => &mut self.shards[shard(hash)],
        }
    }

    #[inline]
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let hash = self.hash(key);
        self.of(hash).get(&(hash, key) as &dyn Probe<Q>)
    }

    #[inline]
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let hash = self.hash(key);
        self.of_mut(hash).get_mut(&(hash, key) as &dyn Probe<Q>)
    }

    /// `key`'s value, made where it has none; the one map split first once
    /// it holds [`SPLIT_AT`] keys.
    #[inline]
    pub fn or_default(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        self.room();
        let hash = self.hash(&key);
        self.of_mut(hash).entry(Hashed { hash, key }).or_default()
    }

    #[inline]
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.room();
        let hash = self.hash(&key);
        self.of_mut(hash).insert(Hashed { hash, key }, value)
    }

    /// Whether `key` was in none: put in now, a copy made of it only then,
    /// and hashed once for both.
    #[inline]
    pub fn added<Q>(&mut self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ToOwned<Owned = K> + ?Sized,
        V: Default,
    {
        let hash = self.hash(key);
        let new = !(self.of(hash)).contains_key(&(hash, key) as &dyn Probe<Q>);
        if new {
            self.room();
            let key = key.to_owned();
            (self.of_mut(hash)).insert(Hashed { hash, key }, V::default());
        }
        new
    }

    #[inline]
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let hash = self.hash(key);
        self.of_mut(hash).remove(&(hash, key) as &dyn Probe<Q>)
    }

    #[inline]
    pub fn remove_entry<Q>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let hash = self.hash(key);
        let (k, v) = self
            .of_mut(hash)
            .remove_entry(&(hash, key) as &dyn Probe<Q>)?;
        Some((k.key, v))
    }

    #[inline]
    fn room(&mut self) {
        if self.shards.is_empty() && self.one.len() >= SPLIT_AT {
            self.split();
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.one.len() + self.shards.iter().map(HashMap::len).sum::<usize>()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The keys the tables have room for.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.one.capacity() + self.shards.iter().map(HashMap::capacity).sum::<usize>()
    }

    /// What the tables hold in memory: a slot each key they have room for,
    /// its hash beside it, and a byte of the table's own.
    pub fn table_bytes(&self) -> usize {
        self.capacity() * (std::mem::size_of::<(Hashed<K>, V)>() + 1)
    }

    /// Every key and its value, in no order.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        (self.one.iter())
            .chain(self.shards.iter().flat_map(|m| m.iter()))
            .map(|(k, v)| (&k.key, v))
    }

    /// Every key and its value, in no order.
    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        (self.one.iter_mut())
            .chain(self.shards.iter_mut().flat_map(|m| m.iter_mut()))
            .map(|(k, v)| (&k.key, v))
    }

    /// Every value, in no order.
    #[inline]
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }

    /// Each table no larger than its keys need.
    pub fn shrink_to_fit(&mut self) {
        self.one.shrink_to_fit();
        for m in &mut self.shards {
            m.shrink_to_fit();
        }
    }

    /// Every key gone, and the one map again.
    pub fn clear(&mut self) {
        self.one.clear();
        self.shards = Vec::new();
    }

    /// The one map's keys moved into the shards, each with room for twice
    /// its share, as the one map would have grown -- by the hashes they
    /// hold, none taken again.
    #[cold]
    fn split(&mut self) {
        let room = 2 * self.one.len() / SHARDS;
        let mut shards: Vec<Stored<K, V>> = (0..SHARDS)
            .map(|_| HashMap::with_capacity_and_hasher(room, Default::default()))
            .collect();
        for (k, v) in std::mem::take(&mut self.one) {
            shards[shard(k.hash)].insert(k, v);
        }
        self.shards = shards;
    }
}

#[cfg(target_arch = "wasm32")]
impl<K: Hash + Eq, V> Sharded<K, V> {
    #[inline]
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.one.get(key)
    }

    #[inline]
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.one.get_mut(key)
    }

    #[inline]
    pub fn or_default(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        self.one.entry(key).or_default()
    }

    #[inline]
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.one.insert(key, value)
    }

    #[inline]
    pub fn added<Q>(&mut self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ToOwned<Owned = K> + ?Sized,
        V: Default,
    {
        let new = !self.one.contains_key(key);
        if new {
            self.one.insert(key.to_owned(), V::default());
        }
        new
    }

    #[inline]
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.one.remove(key)
    }

    #[inline]
    pub fn remove_entry<Q>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.one.remove_entry(key)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.one.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.one.is_empty()
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.one.capacity()
    }

    pub fn table_bytes(&self) -> usize {
        self.capacity() * (std::mem::size_of::<(K, V)>() + 1)
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.one.iter()
    }

    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        self.one.iter_mut()
    }

    #[inline]
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.one.values()
    }

    #[inline]
    pub fn shrink_to_fit(&mut self) {
        self.one.shrink_to_fit();
    }

    #[inline]
    pub fn clear(&mut self) {
        self.one.clear();
    }

    /// Whether the table holds `n` keys more, grown for them where it does
    /// not: `false` where the memory has no room to grow it, rather than
    /// the abort a full table's insert makes (`engine/room.rs`).
    #[inline]
    pub fn try_reserve(&mut self, n: usize) -> bool {
        self.one.try_reserve(n).is_ok()
    }
}

/// A word at a time: the running hash turned five bits, the word mixed in,
/// the whole multiplied by an odd constant.
#[derive(Default)]
pub struct Fx(u64);

impl Fx {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for Fx {
    fn write(&mut self, mut bytes: &[u8]) {
        while let Some((word, rest)) = bytes.split_first_chunk::<8>() {
            self.add(u64::from_le_bytes(*word));
            bytes = rest;
        }
        if !bytes.is_empty() {
            let mut word = [0u8; 8];
            word[..bytes.len()].copy_from_slice(bytes);
            self.add(u64::from_le_bytes(word));
        }
    }
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    /// Turned half way round. On wasm32 the map takes a key's bucket and
    /// its tag both from the low 32 bits, and a product's low bits hear only
    /// the low bits of what was multiplied: encoded values that differ past
    /// their fourth byte all fell in one bucket, and the hash index was
    /// built slower than under SipHash. The top half hears every bit.
    fn finish(&self) -> u64 {
        self.0.rotate_left(32)
    }
}

/// A map from document ids: the id index's and the documents' maps' ids
/// that lie outside their arrays (`store.rs`).
pub type ById<V> = HashMap<DocId, V, IdKeys>;

/// The names of a list each of the next is looked for among by a walk of
/// them, a few nanoseconds; past them by its hash ([`Places`]).
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
pub const FEW: usize = 32;

/// Where each name of a list that gains them one at a time stands in it: the
/// words of a search read by `prefix` or `fuzzy`, a call's arguments. Looked
/// through while they are [`FEW`], and past them looked up by their hashes,
/// the names staying the list's alone: a map of them held each a second time,
/// an allocation a word. Two of one hash -- which no caller can write, the
/// hash being begun with a number none knows ([`Keys`]) -- are told apart by
/// the list.
///
/// Not in a page's module, whose names are its own user's.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
#[derive(Default)]
pub struct Places {
    many: Option<(Keys, ById<u32>)>,
}

#[cfg(test)]
thread_local! {
    /// The names of lists that others were compared with one at a time
    /// ([`Places::find`]).
    pub(crate) static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
impl Places {
    /// Where `name` stands in `list`, each of whose names, `of` its item,
    /// was told as it came ([`Self::add`]).
    #[inline]
    pub fn find<T>(&self, list: &[T], name: &str, of: impl Fn(&T) -> &str) -> Option<usize> {
        let through = || {
            list.iter().position(|t| {
                #[cfg(test)]
                COMPARED.with(|c| c.set(c.get() + 1));
                of(t) == name
            })
        };
        let Some((keys, at)) = &self.many else {
            return through();
        };
        let i = *at.get(&keys.hash_one(name))? as usize;
        match list.get(i).is_some_and(|t| of(t) == name) {
            true => Some(i),
            // Another of its hash, come after it.
            false => through(),
        }
    }

    /// `list` gained its last name, which [`Self::find`] found nowhere in it.
    #[inline]
    pub fn add<T>(&mut self, list: &[T], of: impl Fn(&T) -> &str) {
        if list.len() <= FEW {
            return;
        }
        let (keys, at) = self.many.get_or_insert_with(Default::default);
        let from = match at.is_empty() {
            true => 0,
            false => list.len() - 1,
        };
        for (i, t) in list.iter().enumerate().skip(from) {
            at.insert(keys.hash_one(of(t)), i as u32);
        }
    }

    /// Room for one name more, asked before the list gains it: refused where a
    /// Durable Object's memory has none for the table to double in
    /// (`engine/room.rs`). Doubled unasked, a caller's search of 70 000 words
    /// stopped a full module.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    #[inline]
    pub fn room(&mut self) -> crate::error::Result<()> {
        if let Some((_, at)) = &mut self.many {
            at.try_reserve(1)
                .map_err(|_| crate::engine::no_room_to_read())?;
        }
        Ok(())
    }
}

/// What builds a [`ById`]'s hashers. An id is one word, which two
/// multiplies spread over every bit: SipHash took 10 of the 17 ns a row's
/// location took among 60 000, and a `match` looks an id up a posting. An id is
/// whatever its writer gives, so what it is xored with and what it is
/// multiplied by come of a number drawn at random for the map, as a facet's
/// table's is (`members.rs`): ids to collide are chosen blind. One number
/// rather than two, a collection being as large as it was.
#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
#[derive(Clone)]
pub struct IdKeys(u64);

/// The browser's and a simulation's, which draw none: `Fx`, whose half turn
/// brings an id's spread bits to where a map reads them.
#[cfg(any(target_arch = "wasm32", fennec_sim))]
pub type IdKeys = Keys;

#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
impl Default for IdKeys {
    fn default() -> Self {
        IdKeys(Keys::default().hash_one(0u64))
    }
}

#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
impl BuildHasher for IdKeys {
    type Hasher = IdHash;
    #[inline(always)]
    fn build_hasher(&self) -> IdHash {
        IdHash(self.0)
    }
}

/// The hash of the one id written to it ([`IdKeys`]).
#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
pub struct IdHash(u64);

#[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
impl Hasher for IdHash {
    /// Both halves of the product, so that a map's bucket, its low bits,
    /// and its tag, the top seven, hear every bit of the id: of ids a
    /// multiple of 4 096 apart a product's own low bits are all one. Then
    /// multiplied again and turned half way round: ids a stride apart leave
    /// the first product a stride apart too, and for one number drawn in
    /// some fifty that stride came back on itself after a few steps, a
    /// `get` of an id looking at two groups of buckets or more, at the
    /// worst 25, where it looks at one.
    #[inline(always)]
    fn write_u64(&mut self, id: u64) {
        let by = self.0.rotate_left(32) | 1;
        let m = (id ^ self.0) as u128 * by as u128;
        let folded = m as u64 ^ (m >> 64) as u64;
        self.0 = folded.wrapping_mul(by).rotate_left(32);
    }
    /// Never asked: an id is written as the one word it is.
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::BuildHasherDefault;

    /// The browser's hash, as a map uses it: every key found again, and
    /// the keys an index holds -- terms, encoded values, ids -- spread over
    /// the tags the map sorts them by.
    #[test]
    fn fx_holds_what_a_map_holds() {
        let mut terms: HashMap<String, u32, BuildHasherDefault<Fx>> = HashMap::default();
        let mut ids: HashMap<u64, u32, BuildHasherDefault<Fx>> = HashMap::default();
        for i in 0..100_000u32 {
            terms.insert(format!("word{i}"), i);
            ids.insert(i as u64 * 7, i);
        }
        for i in 0..100_000u32 {
            assert_eq!(terms.get(&format!("word{i}")), Some(&i));
            assert_eq!(ids.get(&(i as u64 * 7)), Some(&i));
        }
        assert_eq!(terms.get("word100000"), None);
        // On wasm32 a bucket and its tag are the low 32 bits: keys that
        // differ only past their fourth byte, as encoded values do, spread
        // over every tag and every bucket of a small table.
        let (mut tags, mut buckets) = ([0u32; 128], [0u32; 64]);
        for i in 0..10_000u32 {
            let mut h = Fx::default();
            std::hash::Hash::hash(&format!("k{:04}", 1000 + i % 9000).into_bytes(), &mut h);
            let low = h.finish() as u32;
            tags[(low >> 25) as usize] += 1;
            buckets[(low & 63) as usize] += 1;
        }
        assert!(tags.iter().all(|&n| n > 30), "{tags:?}");
        assert!(buckets.iter().all(|&n| n > 80), "{buckets:?}");
    }

    /// Keys written to share one hash of `Fx`'s, which take a multiply each to
    /// find, share none by a number a host drew: every map made under it
    /// hashes alike, and one under another number apart.
    #[test]
    fn a_host_s_number_parts_the_keys_written_to_collide() {
        let written = |i: u64| {
            // A length and two words, then the one that brings the hash to 1.
            let mut h = Fx::default();
            h.write_usize(24);
            h.write_u64(i);
            h.write_u64(!i);
            let last = h.0.rotate_left(5) ^ 1;
            [i, !i, last].map(u64::to_le_bytes).concat()
        };
        fn all(keys: &impl std::hash::BuildHasher, of: impl Fn(u64) -> Vec<u8>) -> Vec<u64> {
            (0..1000).map(|i| keys.hash_one(of(i))).collect()
        }
        let few = |mut hashes: Vec<u64>| {
            hashes.sort_unstable();
            hashes.dedup();
            hashes.len()
        };
        assert_eq!(few(all(&BuildHasherDefault::<Fx>::default(), written)), 1);
        keyed::draw([1, 2, 3, 4]);
        let one = all(&keyed::Keys::default(), written);
        assert_eq!(few(one.clone()), 1000);
        assert_eq!(all(&keyed::Keys::default(), written), one);
        keyed::draw([1, 2, 3, 5]);
        let another = all(&keyed::Keys::default(), written);
        assert!(one.iter().zip(&another).all(|(a, b)| a != b));
    }

    /// A name is found where its list holds it, looked through or looked up,
    /// and one no list holds is not: one whose hash another's place is kept
    /// under too, which no writer can bring about, but a test's table can.
    #[test]
    fn a_name_is_found_where_its_list_holds_it() {
        let (mut list, mut at) = (Vec::<String>::new(), Places::default());
        for i in 0..3 * FEW {
            let name = format!("n{i}");
            assert_eq!(at.find(&list, &name, |n| n), None, "{name}");
            list.push(name);
            at.add(&list, |n| n);
            for (k, name) in list.iter().enumerate() {
                assert_eq!(at.find(&list, name, |n| n), Some(k), "{name} of {i}");
            }
        }
        let (keys, table) = at.many.as_mut().expect("past those looked through");
        for name in ["n0", "none"] {
            table.insert(keys.hash_one(name), 5);
        }
        assert_eq!(at.find(&list, "n0", |n| n), Some(0));
        assert_eq!(at.find(&list, "none", |n| n), None);
    }

    /// Ids as writers give them -- one after another, a stride apart, a
    /// clock's, from 2^52 on -- fall evenly over a table's buckets, a
    /// hash's low bits, and over the tags they are told apart by there, the
    /// top seven of the word a map reads: whatever number a map draws. Some
    /// laid a stride's ids in a few of the buckets, which a test of the one
    /// number it drew met one run in a hundred.
    #[test]
    fn ids_fall_evenly_whatever_lies_between_them() {
        use std::hash::BuildHasher;
        const N: u64 = 1 << 12;
        // The browser's and a simulation's draw none: once is every one.
        #[cfg(any(target_arch = "wasm32", fennec_sim))]
        let keys = [IdKeys::default()];
        #[cfg(not(any(target_arch = "wasm32", fennec_sim)))]
        let keys = (1..=500u64).map(|i| {
            let x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            IdKeys(x ^ (x >> 27))
        });
        for keys in keys {
            for (from, step) in [
                (1, 1),
                (64, 64),
                (300, 300),
                (4_096, 4_096),
                (1 << 52, 1 << 20),
                (1_766_000_000_000 << 22, 1 << 22),
            ] {
                let (mut tags, mut buckets) = ([0u32; 128], [0u32; 128]);
                for i in 0..N {
                    let h = keys.hash_one(from + i * step) as usize;
                    tags[h >> (usize::BITS - 7)] += 1;
                    buckets[h & 127] += 1;
                }
                // 32 each were they thrown there.
                assert!(tags.iter().all(|&n| n < 96), "{step}: {tags:?}");
                assert!(buckets.iter().all(|&n| n < 96), "{step}: {buckets:?}");
            }
        }
    }

    /// Past the split every key is found where it went, each grows a shard
    /// at a time -- no insert makes room for more than a few shares of the
    /// keys, where one map's made room for all of them at once -- and the
    /// shards take the keys an index holds evenly, encoded values that
    /// differ only in their last bytes among them.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sharded_map_grows_a_share_at_a_time() {
        const N: u32 = 300_000;
        let key = |i: u32| format!("{i}:dr").into_bytes();
        let mut m: Sharded<Vec<u8>, u32> = Sharded::default();
        let mut one: Map<Vec<u8>, u32> = Map::default();
        let (mut most, mut most_one) = (0, 0);
        for i in 0..N {
            let (before, before_one) = (m.capacity(), one.capacity());
            *m.or_default(key(i)) = i;
            one.insert(key(i), i);
            // The split moves what the one map held, 114 688 keys, once.
            if m.len() > SPLIT_AT + 1 {
                most = most.max(m.capacity() - before);
            }
            most_one = most_one.max(one.capacity() - before_one);
        }
        assert_eq!(m.len(), N as usize);
        assert!(most_one > 200_000, "{most_one}");
        assert!(most < 4 * N as usize / SHARDS, "{most}");
        for i in (0..N).step_by(7) {
            assert_eq!(m.get(&key(i)), Some(&i));
        }
        assert_eq!(m.get(&key(N)), None);
        let mut seen: Vec<u32> = m.iter().map(|(_, &v)| v).collect();
        seen.sort_unstable();
        assert!(seen.iter().copied().eq(0..N));
        let sizes: Vec<usize> = m.shards.iter().map(|s| s.len()).collect();
        let (lo, hi) = (sizes.iter().min().unwrap(), sizes.iter().max().unwrap());
        // A simulation's `Fx` spreads them wider, 845 to 1 451 keys a shard
        // in every run: a shard is bits 49 to 56 of the hash, bits 17 to 24
        // of `Fx`'s last product, which hear only the low 25 bits of what it
        // multiplied. A server's SipHash keeps them within its own bounds.
        let (least, most) = if cfg!(fennec_sim) {
            (800, 1_500)
        } else {
            (870, 1_480)
        };
        assert!(*lo > least && *hi < most, "{lo} to {hi}");

        // Removals, updates and keys put back answer as a plain map's, and
        // keys that come and go -- idempotency keys past their time -- leave
        // the shards no bigger than the keys they hold need.
        let mut seed = 0x9e37_79b9_u64;
        for i in 0..N {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let j = (seed >> 33) as u32 % N;
            match i % 3 {
                0 => assert_eq!(m.remove_entry(&key(j)), one.remove_entry(&key(j))),
                1 => {
                    if let (Some(a), Some(b)) = (m.get_mut(&key(j)), one.get_mut(&key(j))) {
                        *a += 1;
                        *b += 1;
                    }
                }
                _ => {
                    *m.or_default(key(j)) += 2;
                    *one.entry(key(j)).or_default() += 2;
                }
            }
            assert_eq!(m.get(&key(j)), one.get(&key(j)));
        }
        assert_eq!(m.len(), one.len());
        let mut seen: Vec<(&Vec<u8>, &u32)> = m.iter().collect();
        let mut want: Vec<(&Vec<u8>, &u32)> = one.iter().collect();
        seen.sort_unstable();
        want.sort_unstable();
        assert_eq!(seen, want);
        for i in N..N + N / 2 {
            let gone = m.iter().next().map(|(k, _)| k.clone()).unwrap();
            assert!(m.remove_entry(&gone).is_some());
            *m.or_default(key(i)) = i;
        }
        assert_eq!(m.len(), one.len());
        assert!(m.capacity() < 4 * m.len(), "{} {}", m.capacity(), m.len());
    }

    /// A server's maps each draw keys of their own, at random; the
    /// browser's and a simulation's hash with `Fx`, every map and every run
    /// alike.
    #[test]
    fn only_a_server_keys_its_maps_at_random() {
        use std::hash::BuildHasher;
        let (a, b) = (Keys::default(), Keys::default());
        let drawn = a.hash_one("key") != b.hash_one("key");
        assert_eq!(drawn, cfg!(not(any(target_arch = "wasm32", fennec_sim))));
        if !drawn {
            let mut fx = Fx::default();
            "key".hash(&mut fx);
            assert_eq!(a.hash_one("key"), fx.finish());
        }
    }

    /// A key put in where it is new is hashed once, whether it was or not
    /// and as the table grows and splits: `count(distinct ...)` hashed each
    /// new value for its look, for its place and at each doubling.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_new_key_is_hashed_once() {
        use super::{Hash, Hasher, Sharded, SPLIT_AT};
        thread_local! {
            static HASHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        #[derive(Clone, PartialEq, Eq)]
        struct Key(usize);
        impl Hash for Key {
            fn hash<H: Hasher>(&self, h: &mut H) {
                HASHED.set(HASHED.get() + 1);
                self.0.hash(h);
            }
        }
        let mut m: Sharded<Key, ()> = Sharded::default();
        let n = SPLIT_AT + 5_000;
        for (round, new) in [(1, true), (2, false)] {
            for i in 0..n {
                assert_eq!(m.added(&Key(i)), new, "{i}");
            }
            assert_eq!((HASHED.get(), m.len()), (round * n, n));
        }
    }
}
