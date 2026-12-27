//! The browser binding -- **no wasm-bindgen**.
//!
//! Why the raw ABI: wasm-bindgen needs `wasm-bindgen-cli`/`wasm-pack` and an
//! npm chain, and it adds a fair amount of glue to the output. Everything
//! fennecdb needs in the browser is "take text, return text". The exported
//! surface is therefore plain C ABI, and the output of `cargo build --target
//! wasm32-unknown-unknown` runs directly through `WebAssembly.instantiate`.
//! The JS glue totals ~100 lines (`web/fennec.js`).
//!
//! ## Memory contract
//! Every returned buffer is `[u32 length (LE)][contents]`. Once the caller
//! has read the contents it must call `fennec_free(ptr, 4 + length)`.

// The crate is the browser's C ABI: `#[no_mangle]` exports reading the page's buffers.
#![allow(unsafe_code)]

use fennec_core::collate;
use fennec_core::engine::{ImageOut, Kept};
use fennec_core::json;
use fennec_core::prelude::*;
use std::alloc::{dealloc, GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicPtr, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

thread_local! {
    static HANDLES: UnsafeCell<Vec<Option<Box<Slot>>>> = const { UnsafeCell::new(Vec::new()) };
}

/// The handles' table. The module runs on one thread and its exports never call one another, so
/// no two of them hold it at once; native tests run each on a thread of its own, with a table of
/// its own. Reached through a pointer rather than a closure handed to `LocalKey::with` and a
/// `RefCell`'s borrow: generic over each export's closure, those were 15 copies of the access and
/// the borrow, 2.7 KB of the module and 0.7 brotli, and handed the closure as `dyn` the work moved
/// into each caller with the glue around it, 319 bytes more.
fn table() -> &'static mut Vec<Option<Box<Slot>>> {
    // Every call reaching a database takes the reserve back first.
    #[cfg(target_arch = "wasm32")]
    RESERVE.take(core::arch::wasm32::memory_size(0));
    // SAFETY: as above -- nothing else holds the table while an export
    // runs, and an export lets go of it before it returns.
    unsafe { &mut *HANDLES.with(UnsafeCell::get) }
}

/// A handle's database, and the journal `fennec_journal` started for it. In
/// one slot rather than a second table: that table's code was 1.5 KB of the
/// module.
struct Slot {
    db: Database,
    journal: Option<Arc<Mutex<Journal>>>,
    /// The bytes the last `fennec_load` took (`fennec_loaded`).
    loaded: usize,
    /// An image `fennec_snapshot_chunks` began, its chunks yet to be taken.
    chunks: Chunks,
    lines: Lines,
    /// What `fennec_hold` holds the database to.
    #[cfg(feature = "object")]
    held: object::Held,
}

/// What the next text of `fennec_query` is, as the page last said by
/// [`fennec_block`]: never read off an open block, which a batch holding a
/// `compact` has none of.
#[derive(Clone, Copy, PartialEq)]
enum Lines {
    /// A text on its own, its list a value for each place it names: a
    /// batch's statement too, until the page looked at the batch whole.
    Alone,
    /// A batch's statement, which may be handed what another names: once the
    /// page looked, and in a block an older page opened, which looks at none.
    Shared,
    /// One to be read, its parameters counted and the places it names told,
    /// and not run.
    Asked,
}

/// A snapshot's chunk: a mebibyte, written into and never grown.
const CHUNK: usize = 1 << 20;

/// An image taken [`CHUNK`] bytes at a time. Into one `Vec` it grew by
/// doubling, old and new side by side: a 12 MB image took the module's
/// memory, which WebAssembly never gives back, up by 37 MB. Made whole in
/// chunks, it stood beside the rows until the first was taken: 50 000
/// 128-dim rows at 73 MB went to 109 checkpointed. So the stores' own
/// bytes are held rather than copied ([`Kept`]) -- a segment written to
/// meanwhile is copied then, and the image is the database as it stood --
/// and each chunk is made as it is taken.
///
/// What it makes it asks the memory for first, and refuses where there is
/// none (`try_reserve_exact`): a graph's record has its room asked whole
/// (`Database::image_into`), and copied into parts made unasked, near the
/// memory's end the copy -- the record a second time -- stopped the module.
#[derive(Default)]
struct Chunks {
    parts: Vec<Part>,
    len: u64,
    /// The bytes handed out in chunks so far.
    taken: u64,
    /// What the host held stored as the image was begun (`Database::stored`).
    #[cfg(all(feature = "object", target_arch = "wasm32"))]
    since: u64,
    /// The first part not taken whole, and how much of it has been.
    next: usize,
    head: usize,
}

enum Part {
    /// Written by the image itself: its records' heads, schemas, graphs.
    Own(Vec<u8>),
    Kept(Kept),
}

impl Part {
    fn bytes(&self) -> &[u8] {
        match self {
            Part::Own(v) => v,
            Part::Kept(k) => k.bytes(),
        }
    }
}

impl Chunks {
    /// The next chunk, [`CHUNK`] bytes or what is left, behind the four
    /// bytes of its length: the buffer `fennec_snapshot_chunk` hands out,
    /// made where it goes, its room asked first -- `None` where the memory
    /// has none. Made apart and copied into a buffer of its own, as it
    /// was, each chunk was in the module twice, and made unasked it could
    /// stop the module.
    fn take(&mut self) -> Option<Vec<u8>> {
        let want = 4 + self.len.saturating_sub(self.taken).min(CHUNK as u64) as usize;
        let mut out = Vec::new();
        out.try_reserve_exact(want).ok()?;
        out.extend_from_slice(&[0; 4]);
        while out.len() < want {
            let Some(part) = self.parts.get_mut(self.next) else {
                break;
            };
            let rest = &part.bytes()[self.head..];
            let n = rest.len().min(want - out.len());
            out.extend_from_slice(&rest[..n]);
            self.head += n;
            if self.head == part.bytes().len() {
                // Let go of as soon as it is taken.
                *part = Part::Own(Vec::new());
                self.next += 1;
                self.head = 0;
            }
        }
        let n = out.len() - 4;
        out[..4].copy_from_slice(&(n as u32).to_le_bytes());
        self.taken += n as u64;
        Some(out)
    }
}

#[cfg(feature = "object")]
impl Chunks {
    /// One part more, its place in the list asked of the memory.
    fn part(&mut self, part: Part) -> Result<()> {
        if self.parts.try_reserve(1).is_err() {
            return Err(fennec_core::engine::refused());
        }
        self.parts.push(part);
        Ok(())
    }
}

impl fennec_core::engine::ImageOut for Chunks {
    fn write(&mut self, mut bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.len += bytes.len() as u64;
        // A Durable Object's holds most records where they lie, and what is
        // between two is a few bytes: a part of its own each, grown as it
        // fills, where one of a mebibyte would be most of the image.
        #[cfg(feature = "object")]
        while !bytes.is_empty() {
            if !matches!(self.parts.last(), Some(Part::Own(v)) if v.len() < CHUNK) {
                self.part(Part::Own(Vec::new()))?;
            }
            if let Some(Part::Own(part)) = self.parts.last_mut() {
                let n = (CHUNK - part.len()).min(bytes.len());
                if part.try_reserve(n).is_err() {
                    return Err(fennec_core::engine::refused());
                }
                part.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
            }
        }
        #[cfg(not(feature = "object"))]
        while !bytes.is_empty() {
            if !matches!(self.parts.last(), Some(Part::Own(v)) if v.len() < CHUNK) {
                let mut part = Vec::new();
                if part.try_reserve_exact(CHUNK).is_err() {
                    return Err(fennec_core::engine::refused());
                }
                self.parts.push(Part::Own(part));
            }
            let Some(Part::Own(part)) = self.parts.last_mut() else {
                break;
            };
            let n = (CHUNK - part.len()).min(bytes.len());
            part.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
        }
        Ok(())
    }

    fn write_kept(&mut self, kept: Kept) -> fennec_core::error::Result<()> {
        self.len += kept.len as u64;
        // One stretch where the last ends as this one begins.
        #[cfg(feature = "object")]
        if let Some(Part::Kept(k)) = self.parts.last_mut() {
            if Arc::ptr_eq(&k.whole, &kept.whole) && k.at + k.len == kept.at {
                k.len += kept.len;
                return Ok(());
            }
        }
        if kept.len > 0 {
            #[cfg(feature = "object")]
            self.part(Part::Kept(kept))?;
            #[cfg(not(feature = "object"))]
            self.parts.push(Part::Kept(kept));
        }
        Ok(())
    }

    fn at(&self) -> u64 {
        self.len
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        // The counter's header, once the image's length is known: in the
        // image's own bytes, the first it wrote.
        let mut start = 0usize;
        for part in self.parts.iter_mut() {
            let len = part.bytes().len();
            let at = at as usize;
            if at < start + len {
                if let Part::Own(v) = part {
                    if let Some(dst) = v.get_mut(at - start..at - start + bytes.len()) {
                        dst.copy_from_slice(bytes);
                        return Ok(());
                    }
                }
                break;
            }
            start += len;
        }
        Err(Error::Corrupt(
            "an image patched outside its own bytes".into(),
        ))
    }
}

/// What a page's database wrote since the page last took it: the frames
/// appended, or a whole image when a `compact` rewrote it, followed by the
/// frames after that. Either is what a file holds, so the page appends the
/// first to what it stored and replaces what it stored with the second.
///
/// Kept in the buffer `fennec_drain` answers, room for its head before
/// them ([`HEAD`]): a drain hands it over as it is. Joined into a `Vec` that
/// doubled and copied from there into the answer's buffer, a drain after
/// a compact held the image three to four times, and past the memory it
/// trapped.
#[derive(Default)]
struct Journal {
    /// Whether `bytes` begin with an image rather than frames.
    image: bool,
    /// [`HEAD`] bytes, then the image and the frames; empty when nothing
    /// was written since the last drain.
    bytes: Vec<u8>,
}

/// The room before a journal's bytes for what `fennec_drain` answers in
/// front of them: the length and whether an image follows.
const HEAD: usize = 5;

/// The sink a journaling database writes through. `Arc<Mutex>` rather than
/// `Rc<RefCell>` only because a sink has to be `Send`; there is one thread.
///
/// What it takes it grows with `try_reserve`, and refuses where the memory
/// has no room, before it takes any of it: the frames double until the
/// page drains them, and an image is as large as the database. Grown
/// unasked, a page's writes or a compact past its memory trapped; refused,
/// the engine puts the block back, or refuses the compact, and goes on
/// (`fennec_core::engine`'s `room.rs`).
struct JournalSink(Arc<Mutex<Journal>>);

impl Sink for JournalSink {
    fn append(&mut self, bytes: &[u8]) -> Result<()> {
        let mut j = self.0.lock().unwrap_or_else(|e| e.into_inner());
        Taking(&mut j.bytes).write(bytes)
    }
    fn rewrite(&mut self, bytes: &[u8]) -> Result<()> {
        self.rewrite_with(&mut |out| out.write(bytes))
    }
    /// The image made straight into what the journal keeps, rather than
    /// into a buffer the trait's own makes it in and copied from there: a
    /// compact held it twice, the first doubled as it was made.
    fn rewrite_with(
        &mut self,
        image: &mut dyn FnMut(&mut dyn ImageOut) -> Result<()>,
    ) -> Result<()> {
        let mut made = Vec::new();
        image(&mut Taking(&mut made))?;
        let mut j = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *j = Journal {
            image: true,
            bytes: made,
        };
        Ok(())
    }
}

/// What a journal takes into, its [`HEAD`] first, grown by `try_reserve`:
/// refused where the memory has no room, none of it taken.
struct Taking<'a>(&'a mut Vec<u8>);

impl ImageOut for Taking<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let head = if self.0.is_empty() { HEAD } else { 0 };
        if self.0.try_reserve(head + bytes.len()).is_err() {
            return Err(fennec_core::engine::refused());
        }
        self.0.resize(self.0.len() + head, 0);
        self.0.extend_from_slice(bytes);
        Ok(())
    }

    #[cfg(all(feature = "object", target_arch = "wasm32"))]
    fn expect(&mut self, bytes: usize) -> Result<()> {
        match self.0.try_reserve_exact(HEAD + bytes) {
            Ok(()) => Ok(()),
            Err(_) => Err(fennec_core::engine::refused()),
        }
    }

    fn at(&self) -> u64 {
        self.0.len().saturating_sub(HEAD) as u64
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        // The counter's header, written before: in place, within the image.
        let at = (at as usize).saturating_add(HEAD);
        match self.0.get_mut(at..).and_then(|v| v.get_mut(..bytes.len())) {
            Some(dst) => {
                dst.copy_from_slice(bytes);
                Ok(())
            }
            None => Err(Error::Corrupt(
                "an image patched outside its own bytes".into(),
            )),
        }
    }
}

// ------------------------------------------------------------ reserve
//
// The global allocator of every build. Natively it never holds a reserve
// -- only the module's calls take one (`table()`) -- and is the system's
// beneath, as in the module: a page's buffer, which `fennec_alloc` makes
// with `System`, is freed through it (`fennec_free`, `fennec_load_owned`'s
// `Vec`) natively as in the module. Left natively to std's own allocator,
// the system's too at run time, the pair was two heaps to Miri: undefined
// behaviour. The reserve's logic is held by a unit test of its own.

/// What the module holds aside for an allocation its memory cannot grow
/// for (`fennec_core::engine`'s `room.rs`): the rest of one document's
/// write, the statement's putting back and its answer.
const RESERVE_LEN: usize = 4 << 20;

/// The module's memory from which it holds a reserve: below, the reserve
/// would be most of what the module takes, and no browser stops a module
/// so small. A Durable Object's takes it in the middle of a call too
/// ([`Reserve::reach`]).
const RESERVE_FROM: usize = 16 << 20;

/// [`RESERVE_LEN`]'s layout. A Durable Object's is aligned as every piece of
/// the module's allocator is, so that the place it gave up holds it again:
/// aligned to 16 it was cut out of a longer piece, and with a neighbour on
/// each side never fitted where it had lain. A module filled until it refused,
/// 30 000 rows deleted, then refused every small write from one list of 300 KB
/// on, that list refused, until 30 000 rows more were.
const RESERVE_LAYOUT: Layout =
    match Layout::from_size_align(RESERVE_LEN, if cfg!(feature = "object") { 8 } else { 16 }) {
        Ok(l) => l,
        Err(_) => panic!("the reserve's layout"),
    };

/// What a piece of `n` bytes takes: its length after it, in eights, sixteen at
/// the least, as dlmalloc keeps one on wasm32.
#[cfg(feature = "object")]
#[inline(always)]
fn whole(n: usize) -> usize {
    match n {
        0 => 0,
        n => (n.wrapping_add(11) & !7).max(16),
    }
}

/// The module's allocator: `A`, and a reserve of [`RESERVE_LEN`] bytes it holds
/// once its memory is [`RESERVE_FROM`], given up for an allocation `A` has
/// no room for. A `Vec` that cannot grow aborts, which in a module is a
/// trap that ends every database in it; from the reserve the write goes
/// on, and the engine, told it is short (`set_short`), refuses it and every
/// other block that adds until a call into the module takes the reserve
/// back ([`Self::take`]) -- from the memory the refused block gave back.
/// The reserve is an `AtomicPtr` for the static to be `Sync` without an
/// `unsafe impl`: the module has no threads, and its atomics are plain
/// loads and stores.
struct Reserve<A> {
    inner: A,
    held: AtomicPtr<u8>,
    /// Whether the call running gave it up, or found no room to take it: not
    /// taken again before the next.
    #[cfg(feature = "object")]
    given: std::sync::atomic::AtomicBool,
    /// The most the memory may grow to, as `fennec_bound` was told, or 0.
    #[cfg(feature = "object")]
    bound: std::sync::atomic::AtomicUsize,
    /// How much further it can truly grow: 0, but in the larger memory a
    /// database that its own no longer opens is compacted in.
    #[cfg(feature = "object")]
    beyond: std::sync::atomic::AtomicUsize,
    /// The bytes handed out and not given back, each piece as the module's
    /// allocator rounds it ([`Reserve::counts`]).
    #[cfg(feature = "object")]
    used: std::sync::atomic::AtomicUsize,
}

#[global_allocator]
static RESERVE: Reserve<System> = Reserve::new(System);

impl<A: GlobalAlloc> Reserve<A> {
    const fn new(inner: A) -> Self {
        Self {
            inner,
            held: AtomicPtr::new(std::ptr::null_mut()),
            #[cfg(feature = "object")]
            given: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "object")]
            bound: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "object")]
            beyond: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(feature = "object")]
            used: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Gives the reserve up: false where none is held.
    #[cold]
    #[inline(never)]
    fn spend(&self) -> bool {
        let held = self.held.swap(std::ptr::null_mut(), Relaxed);
        if held.is_null() {
            return false;
        }
        // SAFETY: `held` is `inner`'s allocation of the reserve's layout
        // (`take`), freed once: the reserve holds it no more.
        unsafe { self.inner.dealloc(held, RESERVE_LAYOUT) };
        #[cfg(feature = "object")]
        self.given.store(true, Relaxed);
        fennec_core::engine::set_short(true);
        true
    }

    /// Takes the reserve where none is held and the memory, `pages` of 64
    /// KiB, is at least [`RESERVE_FROM`]: no longer short once one is
    /// held -- an array the memory could not double for leaves the module
    /// short with its reserve held (`store.rs`'s `doubled_or_short`), and
    /// the next write that needs it doubled is refused again. Compared in
    /// pages: at wasm32's 65 536, 4 GiB, the bytes are a `usize`'s 0, and
    /// a module there never took its reserve back.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    fn take(&self, pages: usize) {
        fennec_core::engine::asked_back();
        if pages >= RESERVE_FROM >> 16 {
            self.hold();
        }
        if !self.held.load(Relaxed).is_null() {
            fennec_core::engine::set_short(false);
        }
        #[cfg(feature = "object")]
        {
            self.given.store(false, Relaxed);
            if pages >= RESERVE_FROM >> 16 {
                self.took();
            }
        }
    }

    /// The reserve taken as a call brings the memory past [`RESERVE_FROM`],
    /// asked before each allocation of a Durable Object's module. Taken as
    /// calls begin alone, one `group` over a database of 5.5 MB, opened under
    /// 16 MiB, grew from there to the end of 64 with nothing held, and stopped
    /// the module at every opening again. Held from the first call, it was 4
    /// MiB of each small database's memory, of the 128 MB its isolate shares.
    #[cfg(all(feature = "object", target_arch = "wasm32"))]
    #[inline(always)]
    fn reach(&self) {
        if self.held.load(Relaxed).is_null()
            && core::arch::wasm32::memory_size(0) >= RESERVE_FROM >> 16
            && !self.given.load(Relaxed)
        {
            self.took();
        }
    }

    /// The reserve held, or the module said to be short of it, though nothing
    /// was given up: what reads is asked for a row's room at each, as after a
    /// refusal that left none to take back.
    #[cfg(feature = "object")]
    #[cold]
    #[inline(never)]
    fn took(&self) {
        if !self.hold() {
            self.given.store(true, Relaxed);
            fennec_core::engine::set_short(true);
            fennec_core::engine::asked_back();
        }
    }

    /// Whether what is held takes no more than `n` bytes less than the database
    /// is to open in, `true` where no host said how much that is. What is held,
    /// not what the memory grew to, or a piece of it free: a statement that wrote
    /// 20 000 rows again left a memory of 64 MiB at its bound with 25 held and no
    /// 8 in one piece, and asked so, no small write landed until the database was
    /// opened again.
    #[cfg(feature = "object")]
    pub(crate) fn spares(&self, n: usize) -> bool {
        self.within(n, 0)
    }

    /// The same of the memory as far as it can truly grow.
    #[cfg(all(feature = "object", target_arch = "wasm32"))]
    pub(crate) fn fits(&self, n: usize) -> bool {
        self.within(n, self.beyond.load(Relaxed))
    }

    #[cfg(feature = "object")]
    fn within(&self, n: usize, more: usize) -> bool {
        let bound = self.bound.load(Relaxed);
        bound == 0 || self.used.load(Relaxed).saturating_add(n) <= bound.saturating_add(more)
    }

    /// A piece of `size` bytes more held, or given back. Plain loads and stores
    /// in the module, which has no threads.
    #[cfg(feature = "object")]
    #[inline(always)]
    fn counts(&self, given: usize, taken: usize) {
        let used = self.used.load(Relaxed).wrapping_add(whole(given));
        self.used.store(used.wrapping_sub(whole(taken)), Relaxed);
    }

    /// Whether the reserve is held, taken now where it was not: at a call
    /// ([`Self::take`]), and from the start of a load its image would
    /// bring past [`RESERVE_FROM`] (`loading`).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    fn hold(&self) -> bool {
        if self.held.load(Relaxed).is_null() {
            // SAFETY: the reserve's layout is not of size 0.
            let held = unsafe { self.inner.alloc(RESERVE_LAYOUT) };
            self.held.store(held, Relaxed);
        }
        !self.held.load(Relaxed).is_null()
    }
}

// SAFETY: each method is `inner`'s, asked again from the reserve given up
// where it answered null: what `inner` hands out meets the layout asked.
//
// Each asks `inner` twice at most: a null gives the reserve up, which
// `spend` does once, and only `take` holds one again. A loop, rather than
// the call written twice or a closure called twice: 38 and 303 bytes of
// the module less.
unsafe impl<A: GlobalAlloc> GlobalAlloc for Reserve<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        #[cfg(all(feature = "object", target_arch = "wasm32"))]
        self.reach();
        loop {
            // SAFETY: the caller's layout, as `GlobalAlloc::alloc` asks.
            let p = unsafe { self.inner.alloc(layout) };
            if !p.is_null() || !self.spend() {
                #[cfg(feature = "object")]
                self.counts(if p.is_null() { 0 } else { layout.size() }, 0);
                return p;
            }
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        loop {
            // SAFETY: as `alloc`'s.
            let p = unsafe { self.inner.alloc_zeroed(layout) };
            if !p.is_null() || !self.spend() {
                #[cfg(feature = "object")]
                self.counts(if p.is_null() { 0 } else { layout.size() }, 0);
                return p;
            }
        }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        #[cfg(feature = "object")]
        self.counts(0, layout.size());
        // SAFETY: the caller's, which this allocator -- `inner` -- made.
        unsafe { self.inner.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        #[cfg(all(feature = "object", target_arch = "wasm32"))]
        self.reach();
        loop {
            // SAFETY: the caller's, as `GlobalAlloc::realloc` asks; a null
            // leaves `ptr` as it was, asked again.
            let p = unsafe { self.inner.realloc(ptr, layout, new_size) };
            if !p.is_null() || !self.spend() {
                #[cfg(feature = "object")]
                if !p.is_null() {
                    self.counts(new_size, layout.size());
                }
                return p;
            }
        }
    }
}

// ------------------------------------------------------------- memory

/// Allocates a buffer of `len` bytes. The JS side uses it to write input.
/// Null where it cannot: no memory left, or a length past `isize::MAX` --
/// on wasm32 2 GiB -- which no allocation, `Vec` or slice may be; handed
/// to the allocator as a `Layout` it was undefined behaviour, and the
/// `Vec` `fennec_load_owned` made of it too.
#[no_mangle]
pub extern "C" fn fennec_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::dangling().as_ptr();
    }
    if len > isize::MAX as usize {
        return std::ptr::null_mut();
    }
    // SAFETY: an alignment of 1 is a power of two, and `len`, which needs
    // no rounding up to it, is at most `isize::MAX` (above): the layout's
    // conditions. `len` is not 0, as `alloc` asks. The system's, never the
    // reserve's: a text or an image the memory has no room for is refused
    // before anything runs (`#write`, `#room`), and a page asks whether a
    // seed has room so, the reserve kept for the write (`roomIn`).
    let p = unsafe { System.alloc(Layout::from_size_align_unchecked(len, 1)) };
    // Given back through the global allocator, which counts it out.
    #[cfg(feature = "object")]
    RESERVE.counts(if p.is_null() { 0 } else { len }, 0);
    p
}

/// Frees a `fennec_alloc` buffer or a returned one.
///
/// # Safety
/// `ptr` must come from `fennec_alloc(len)`, or be a returned buffer with
/// `len` its whole length (`4 +` the one written at its front), and not be
/// freed twice.
#[no_mangle]
pub unsafe extern "C" fn fennec_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: as the contract says, `ptr` is `fennec_alloc(len)`'s, or a
    // returned buffer, `boxed`'s, freed once with the layout it was made
    // with, which both made only for a length of at most `isize::MAX`.
    // `System` made the one and the global allocator the other, which
    // makes and frees through `System` (`Reserve`) in every build.
    unsafe { dealloc(ptr, Layout::from_size_align_unchecked(len, 1)) }
}

/// Produces a `[u32 len][payload]` buffer and gives up ownership: null
/// where the module's memory has no room for it, which the page reads as
/// that refusal (`#len` in web/fennec.js).
fn boxed(payload: &[u8]) -> *mut u8 {
    boxed_by(&RESERVE, payload)
}

/// [`boxed`] through `a`. Null rather than the abort it was: an answer is
/// made once its statement ran, and one the memory held once and not
/// twice -- the rows, then their copy here -- stopped the module, every
/// database in it, what the statement wrote with them. Written through the
/// null, as before the abort, the copies went over the module's address 0,
/// the bottom of its stack.
fn boxed_by(a: &impl GlobalAlloc, payload: &[u8]) -> *mut u8 {
    // At most `isize::MAX`, a slice's length, and 4 more.
    let total = payload.len().saturating_add(4);
    if total > isize::MAX as usize {
        return std::ptr::null_mut();
    }
    // SAFETY: an alignment of 1 is a power of two, and `total`, from 4,
    // at most `isize::MAX` (above): the layout's conditions, of no size 0.
    // The global allocator's, the reserve's where the memory has no room.
    // `ptr`, not null, is then a fresh allocation of `total` bytes that
    // nothing else points at: the length's 4 bytes, then the payload's
    // `payload.len()` from 4, end at `total`. `payload` is memory already
    // borrowed, which a fresh allocation cannot overlap.
    unsafe {
        let ptr = a.alloc(Layout::from_size_align_unchecked(total, 1));
        if !ptr.is_null() {
            let len_bytes = (payload.len() as u32).to_le_bytes();
            std::ptr::copy_nonoverlapping(len_bytes.as_ptr(), ptr, 4);
            std::ptr::copy_nonoverlapping(payload.as_ptr(), ptr.add(4), payload.len());
        }
        ptr
    }
}

/// The text JavaScript handed over, read where it lies: the page's buffer
/// outlives the call. Copied out, as it was, a page of 200 768-dim vectors'
/// parameters were 3 MB more to write before the first was read, and took
/// 23.7 ms to read against 21.9.
///
/// # Safety
/// `ptr` is null, `len` is 0, or `ptr` is valid for `len` bytes that do not
/// change while the text lives.
unsafe fn str_from<'a>(ptr: *const u8, len: usize) -> std::borrow::Cow<'a, str> {
    if ptr.is_null() || len == 0 {
        return "".into();
    }
    // SAFETY: not null and not empty, so valid for `len` bytes, as the
    // contract says: an allocation the page made with `fennec_alloc(len)`
    // and wrote, `len` at most `isize::MAX`, which `fennec_alloc` refuses
    // past, kept unchanged until the export reading it returns.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    match std::str::from_utf8(bytes) {
        Ok(s) => s.into(),
        Err(_) => lossy(bytes).into(),
    }
}

/// `bytes` with each sequence that is not UTF-8 replaced by U+FFFD, as
/// `String::from_utf8_lossy` replaces them -- `Utf8Error` names the same
/// sequences -- through the check every text goes through anyway: the
/// standard library's walk was 1.1 KB of the module for text that
/// `TextEncoder`, which writes what JavaScript hands over, never makes.
#[cold]
fn lossy(mut bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, bad) = bytes.split_at(e.valid_up_to());
                // SAFETY: `good` is `bytes` up to `valid_up_to`, the length
                // of their longest prefix that is UTF-8, as `Utf8Error`
                // documents it.
                out.push_str(unsafe { std::str::from_utf8_unchecked(good) });
                out.push('\u{FFFD}');
                bytes = bad
                    .get(e.error_len().unwrap_or(bad.len())..)
                    .unwrap_or_default();
            }
        }
    }
}

/// The answer for a handle no database holds.
fn no_handle(handle: u32) -> String {
    json::error_to_string(&Error::NotFound(format!("handle {handle}")))
}

// --------------------------------------------------------- lifecycle

/// Opens a new in-memory database and returns a handle: the next slot of the table, never one a
/// closed database left. A `Fennec` closed keeps its handle, and handed out again, a call it made
/// after its close reached the database that took its slot, a sibling in the same page (the native
/// library never reuses one either). So a closed slot stays, boxed to cost a word: in line it kept
/// the slot's whole size, a database's and its journal's, which a page calling `restore` in a loop
/// never got back.
#[no_mangle]
pub extern "C" fn fennec_open() -> u32 {
    let h = table();
    #[cfg_attr(not(feature = "object"), allow(unused_mut))]
    let mut db = Database::new();
    #[cfg(feature = "object")]
    let held = object::opened(&mut db);
    h.push(Some(Box::new(Slot {
        db,
        journal: None,
        loaded: 0,
        chunks: Chunks::default(),
        lines: Lines::Alone,
        #[cfg(feature = "object")]
        held,
    })));
    (h.len() - 1) as u32
}

/// Closes the database and releases its memory, the handle's slot a word
/// that no open takes again.
#[no_mangle]
pub extern "C" fn fennec_close(handle: u32) {
    if let Some(slot) = table().get_mut(handle as usize) {
        *slot = None;
    }
}

#[no_mangle]
pub extern "C" fn fennec_version() -> *mut u8 {
    boxed(fennec_core::VERSION.as_bytes())
}

/// `f` over the handle's slot, `None` when no database holds it.
fn with_slot<T>(handle: u32, f: impl FnOnce(&mut Slot) -> T) -> Option<T> {
    table().get_mut(handle as usize)?.as_deref_mut().map(f)
}

fn with_db<T>(handle: u32, f: impl FnOnce(&mut Database) -> T) -> Option<T> {
    with_slot(handle, |s| f(&mut s.db))
}

// ------------------------------------------------------------- query

/// Runs FennecQL. `params` is a JSON array (it may be empty), and `vectors`
/// the parameters that are vectors, handed over as `f32`s rather than as
/// text (`with_vectors`); a client with none passes none. `now` is the
/// time, in milliseconds since the epoch, a read of a collection whose rows
/// expire (`@ttl`) is answered at: the module has no clock, and is handed
/// every time. A client from before it passes none -- `NaN` here -- and
/// such a read is refused rather than answered at some time it was not.
/// Returns: JSON (`{"kind":"rows"|"affected"|"ok"|"schemas"|"error", ...}`).
///
/// # Safety
/// `sql_ptr`/`params_ptr`/`vectors_ptr` must be valid and of the given length.
#[no_mangle]
pub unsafe extern "C" fn fennec_query(
    handle: u32,
    sql_ptr: *const u8,
    sql_len: usize,
    params_ptr: *const u8,
    params_len: usize,
    vectors_ptr: *const u8,
    vectors_len: usize,
    now: f64,
) -> *mut u8 {
    // SAFETY: each pointer is null, or valid for its length, as the
    // contract says -- the page's `fennec_alloc` buffers, written, alive
    // across the call -- which `str_from` asks.
    let sql = unsafe { str_from(sql_ptr, sql_len) };
    // SAFETY: as for `sql`.
    let params_src = unsafe { str_from(params_ptr, params_len) };
    let vectors = match vectors_ptr.is_null() || vectors_len == 0 {
        true => &[][..],
        // SAFETY: not null and not empty, so valid for `vectors_len` bytes,
        // as the contract says, at most `isize::MAX` (`fennec_alloc`).
        false => unsafe { std::slice::from_raw_parts(vectors_ptr, vectors_len) },
    };

    let now = now.is_finite().then_some(now as i64);
    with_db(handle, |db| db.set_clock(now));
    let out = run(handle, &sql, &params_src, vectors);
    boxed(out.as_bytes())
}

/// Reads, runs and answers, through the code the native library answers
/// with as well (`fennec-abi`).
fn run(handle: u32, sql: &str, params_src: &str, vectors: &[u8]) -> String {
    let wide = json::wide::count();
    let lines = with_slot(handle, |s| s.lines).unwrap_or(Lines::Alone);
    let shared = lines != Lines::Alone;
    let mut p = match fennec_abi::prepare_of(sql, params_src, vectors, shared) {
        Ok(p) => p,
        Err(e) => return json::error_to_string(&e),
    };
    if lines == Lines::Asked {
        return fennec_abi::names(sql, &p);
    }
    // A note left by anything before is not these statements'.
    collate::take_missing();
    let res = with_db(handle, |db| {
        fennec_abi::exact(db, &mut p, sql, params_src, vectors)?;
        // Natively, where nothing is counted, every parameter is looked at.
        // A space ahead of them: the page met a BigInt, and wrote each
        // number as every digit of its int.
        if (json::wide::count() != wide || cfg!(not(target_arch = "wasm32")))
            && !params_src.starts_with(' ')
        {
            p.params.iter_mut().for_each(as_double);
        }
        fennec_abi::execute(db, &p)
    });
    match res {
        None => no_handle(handle),
        Some(r) => fennec_abi::answer(&r),
    }
}

/// How many ints past 2^53 the reader has met (`json::wide`). A sync's
/// replica runs a page's write before it is sent, and its count moving is
/// what tells the line it must write such a number as every digit: a walk
/// of the line's values for it cost a line of 1 000 documents 18%
/// (`jsonOf`, docs/design/indexes.md#sorted).
#[no_mangle]
pub extern "C" fn fennec_wide() -> u32 {
    json::wide::count()
}

// -------------------------------------------------------------- schema

/// Compares the database with a schema declared in code -- a description, `fennec_core::declared` --
/// and brings it there as `mode` says: 0 plans, 1 applies (the migrations not yet recorded, then
/// what only adds, one block). `now` is when a migration is recorded. A replica's schema is its
/// server's, which the server compares (`POST /_schema/plan`): the browser module carries no
/// comparison it would not apply, and a Durable Object's answers a server's as mode 2, `follow`.
/// Returns `{"kind":"schema", ...}` (`fennec_abi::Outcome`) or an error, naming the collation data
/// a migration needs as `fennec_query`'s do. Modes 3 and 4 take no request and describe the
/// database: 3 as a description, the native library's `FENNEC_SCHEMA_DESCRIBE` and a server's
/// `GET /_schema`, 4 as the FennecQL that makes it, `?as=fennecql` -- what fennec studio shows of a
/// database in the page.
///
/// # Safety
/// `ptr` must be valid and `len` bytes long under modes 0, 1 and 2; the others read it not at all.
#[cfg(feature = "schema")]
#[no_mangle]
pub unsafe extern "C" fn fennec_schema(
    handle: u32,
    ptr: *const u8,
    len: usize,
    mode: u32,
    now: f64,
) -> *mut u8 {
    // Read only where a mode takes it, as the native library's
    // `FENNEC_SCHEMA_DESCRIBE` does: the page hands a description none
    // (`describe`), and read first, any pointer with a length was a slice.
    let request = match mode {
        // SAFETY: under these modes, as the contract says, `ptr` is valid
        // for `len` bytes, which the page wrote and keeps across the call.
        0..=ASKED => unsafe { str_from(ptr, len) },
        _ => "".into(),
    };
    let now = now.is_finite().then_some(now as i64);
    collate::take_missing();
    let out = with_db(handle, |db| {
        db.set_clock(now);
        match mode {
            0 | 1 => fennec_abi::schema(db, &request, mode == 1, now).map(|o| o.json()),
            #[cfg(feature = "object")]
            2 => Ok(object::followed(db, &request)),
            3 | 4 => Ok(fennec_abi::describe(db, mode == 4)),
            _ => Err(Error::Query(
                "the schema modes are 0, a plan, 1, an apply, 3 and 4, the database described"
                    .into(),
            )),
        }
    });
    let out = match out {
        None => no_handle(handle),
        Some(Ok(o)) => o,
        Some(Err(e)) => fennec_abi::refused(&e, 0, None),
    };
    boxed(out.as_bytes())
}

// ------------------------------------------------------------- blocks

/// Opens (5), lands (1) or puts back (2) a block of writes over several
/// calls of `fennec_query`: `Fennec.batch`, which has each statement answered
/// with its own parameters and the writes land whole or not at all, as a
/// server's `/batch`. Within one text the module opens a block of its own
/// (`fennec_abi::execute`); this is for statements handed over one by one,
/// none of which another call comes between. A statement that fails in the
/// block leaves it to be put back.
///
/// Each statement is held to its list as a text on its own is. One refused so
/// may be of a batch whose lines share a list, which the page then looks at
/// whole, as a server does (`fennec_ql::unnamed`): under 3 each text of
/// `fennec_query` is read, its parameters counted and nothing of it run, and
/// answers the places it names, `{"kind":"ok","names":[..]}`; and after 4, in
/// a block or out of one, each runs whatever it is handed to spare. A batch
/// holding a `compact`, whose statements land each on its own, opens no block
/// and is looked at so before the first; 2 ends it.
///
/// 0 opens a block too, whose statements run whatever they are handed to
/// spare: 0.2.0's `fennec.js` and 1.0.0-rc.1's begin every batch so and look at
/// none, and one a page still holds may load this module.
///
/// Returns `{"kind":"ok",..}` -- under 3 and 5 with `asks`, which a module from
/// before does not say: it runs what 3 hands it, and puts back under 5, where a
/// block is yet to be opened -- or an error.
#[no_mangle]
pub extern "C" fn fennec_block(handle: u32, op: u32) -> *mut u8 {
    let r = with_slot(handle, |s| {
        s.lines = match op {
            3 => Lines::Asked,
            0 | 4 => Lines::Shared,
            _ => Lines::Alone,
        };
        match op {
            0 | 5 => s.db.begin(),
            1 => s.db.commit(),
            3 | 4 => Ok(()),
            _ => {
                s.db.rollback();
                Ok(())
            }
        }
        .inspect_err(|_| s.lines = Lines::Alone)
    });
    let out = match r {
        None => no_handle(handle),
        Some(Ok(())) if op == 3 || op == 5 => String::from("{\"kind\":\"ok\",\"asks\":true}"),
        Some(Ok(())) => String::from(OK),
        Some(Err(e)) => json::error_to_string(&e),
    };
    boxed(out.as_bytes())
}

/// What a call with nothing to say answers.
const OK: &str = "{\"kind\":\"ok\"}";

// ----------------------------------------------------------- collation

/// The collation data: `{"chunks":[names],"loaded":mask}`, a chunk's bit its
/// place in the list. The module carries `latin`; the others are handed to
/// it (`fennec_add_chunk`) from `collate/<name>.bin` beside it -- and, after
/// them, `zones`, the time zones' table a `bucket` by a zone's name reads.
#[no_mangle]
pub extern "C" fn fennec_collation() -> *mut u8 {
    let mut s = String::from("{\"chunks\":[");
    for (i, name) in collate::CHUNKS.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        json::escape_into(&mut s, name);
    }
    let mut loaded = collate::loaded();
    if fennec_core::tz::PARTIAL {
        s.push_str(",\"zones\"");
        loaded |= (fennec_core::tz::loaded() as u32) << collate::CHUNKS.len();
    }
    s.push_str(&format!("],\"loaded\":{loaded}}}"));
    boxed(s.as_bytes())
}

/// Hands the module a chunk of collation data, the bytes of its `.bin`.
/// Returns its place in `fennec_collation`'s list, or -1 for bytes that are
/// not one of this module's chunks -- another version's among them.
///
/// # Safety
/// `ptr` must be valid and `len` bytes long.
#[no_mangle]
pub unsafe extern "C" fn fennec_add_chunk(ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() {
        return -1;
    }
    // SAFETY: not null, so valid for `len` bytes, as the contract says: the
    // page's `fennec_alloc(len)` buffer holding the chunk, alive across the
    // call, `len` at most `isize::MAX`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    match collate::add_chunk(bytes) {
        Some(name) => collate::CHUNKS
            .iter()
            .position(|n| *n == name)
            .map_or(-1, |i| i as i32),
        None if fennec_core::tz::add_chunk(bytes) => collate::CHUNKS.len() as i32,
        None => -1,
    }
}

// ------------------------------------------------------------- changes

/// What has changed since `since`:
/// `{"seq":N,"horizon":M,"collections":["a","b"]}`.
///
/// When `collections` is **null**, the cursor fell behind the ring, or a
/// collection written since was dropped, and it cannot be known which
/// collection changed: the caller must treat everything as stale.
/// Collection granularity is enough for live queries -- re-running a local
/// query is already sub-millisecond, and incremental bookkeeping does not
/// pay for itself on that budget.
///
/// This is how a caller learns what a statement wrote, rather than the
/// answer of `fennec_query` carrying it: asked once after a burst of writes
/// rather than built into every answer, it costs a write nothing, and a
/// binding with no live query never asks. A block's writes reach the ring
/// as it lands, so one put back names nothing. A `fennec_load` empties the
/// ring and sets the counter to the image's, which may be the very number
/// the caller holds: a load is the caller's to note, as everything stale.
///
/// Why `since` is an `f64`: a JS number is already an `f64` and the change
/// counter stays exact up to 2^53. As an `i64` it would need a `BigInt`
/// conversion at the ABI boundary -- buying only a range never reached.
#[no_mangle]
pub extern "C" fn fennec_changes(handle: u32, since: f64) -> *mut u8 {
    let since = if since.is_finite() && since >= 0.0 {
        since as u64
    } else {
        0
    };
    let out = with_db(handle, |db| fennec_abi::changes(db, since))
        .unwrap_or_else(|| "{\"seq\":0,\"horizon\":0,\"collections\":null}".to_string());
    boxed(out.as_bytes())
}

/// Sets the entry count of the change ring.
#[no_mangle]
pub extern "C" fn fennec_set_change_capacity(handle: u32, n: u32) {
    with_db(handle, |db| db.set_change_capacity(n.max(1) as usize));
}

// --------------------------------------------------------- persistence

/// Begins the database's image, to be taken [`CHUNK`] bytes at a time by
/// `fennec_snapshot_chunk`, and returns how many: the page stores each and
/// lets it go before the next is made, so the image is never whole in the
/// module, nor in the page -- a Durable Object's storage takes it a piece
/// at a time anyway.
///
/// `u32::MAX` where the image was refused for room -- a graph's record the
/// memory has no room for (`Database::image_into`) -- and `u32::MAX - 1`
/// for any other refusal, the page's to word (`snapshotChunks`): its error
/// let go of, the page was handed the image up to the refused record as
/// if it were whole, and stored it lost every collection after it. The
/// module's own words in a chunk were 456 bytes of it more.
#[no_mangle]
pub extern "C" fn fennec_snapshot_chunks(handle: u32) -> u32 {
    with_slot(handle, |s| {
        let mut out = Chunks::default();
        let n = match s.db.snapshot_into(&mut out) {
            Ok(()) => {
                #[cfg(all(feature = "object", target_arch = "wasm32"))]
                {
                    out.since = s.db.stored();
                }
                (out.len as usize).div_ceil(CHUNK) as u32
            }
            Err(e) => {
                out = Chunks::default();
                match e {
                    Error::Quota(_) => u32::MAX,
                    _ => u32::MAX - 1,
                }
            }
        };
        s.chunks = out;
        n
    })
    .unwrap_or(0)
}

/// The next chunk `fennec_snapshot_chunks` made, let go of here; empty when
/// none is left. Null where the memory has no room for it, which the page
/// reads as the image refused (`snapshotChunks`): the image is let go of
/// with it, whose parts held what the page needs room in.
#[no_mangle]
pub extern "C" fn fennec_snapshot_chunk(handle: u32) -> *mut u8 {
    let chunk = with_slot(handle, |s| {
        let chunk = s.chunks.take();
        if chunk.is_none() {
            s.chunks = Chunks::default();
        }
        // Handed out whole, it is what the host keeps, and what was written
        // since it was begun after it.
        #[cfg(all(feature = "object", target_arch = "wasm32"))]
        if s.chunks.len > 0 && s.chunks.taken == s.chunks.len {
            let after = s.db.stored().saturating_sub(s.chunks.since);
            s.db.stored_as(s.chunks.len + after);
            s.chunks = Chunks::default();
        }
        chunk
    });
    match chunk {
        // A box of exactly its length, which `fennec_free` frees with the
        // layout it was made with, as `fennec_drain`'s.
        Some(Some(c)) => Box::into_raw(c.into_boxed_slice()).cast::<u8>(),
        Some(None) => std::ptr::null_mut(),
        None => boxed(&[]),
    }
}

/// Starts keeping the database's writes for `fennec_drain`, or with `off`
/// stops. Off until asked for: a page that never drains would hold every
/// write it made -- which is why a page that lets its file go stops it. What
/// was written before is not kept; the page stores a snapshot first.
#[no_mangle]
pub extern "C" fn fennec_journal(handle: u32, off: u32) {
    with_slot(handle, |s| {
        if off != 0 {
            s.db.set_sink(Box::new(fennec_core::engine::NullSink));
            s.journal = None;
            return;
        }
        let journal = Arc::new(Mutex::new(Journal::default()));
        s.db.set_sink(Box::new(JournalSink(Arc::clone(&journal))));
        s.journal = Some(journal);
    });
}

/// What the database wrote since the last drain, and forgets it: `[0]` and
/// the frames to append to what the page stored, or `[1]` and an image to
/// replace it with. Empty frames when nothing was written or no journal
/// was started.
///
/// The journal's own buffer, its head written in the room it kept and its
/// spare capacity given back: a drain makes no copy (`Journal`).
#[no_mangle]
pub extern "C" fn fennec_drain(handle: u32) -> *mut u8 {
    let taken = with_slot(handle, |s| {
        let mut j = s
            .journal
            .as_ref()?
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Some(std::mem::take(&mut *j))
    })
    .flatten();
    let Some(Journal { image, mut bytes }) = taken.filter(|j| !j.bytes.is_empty()) else {
        return boxed(&[0]);
    };
    // Its length and its kind in the room before them, `HEAD` bytes; the
    // length at most `isize::MAX`, a `Vec`'s, which a `u32` holds.
    let len = (bytes.len() - 4) as u32;
    bytes[..4].copy_from_slice(&len.to_le_bytes());
    bytes[4] = u8::from(image);
    // A box of exactly its length, which `fennec_free` frees with the
    // layout it was made with: shrunk in place, the spare given back.
    Box::into_raw(bytes.into_boxed_slice()).cast::<u8>()
}

/// Loads from a byte image in place of the database, whatever it held:
/// 0 when it did, 1 when the bytes are not one,
/// and bit 1 when its collated text needs collation data the module has not
/// been handed -- a bit a chunk from bit 2, a chunk's bit its place in
/// `fennec_collation`'s list. Its `@sorted` indexes were then built comparing
/// without it, so the database is emptied, to be loaded again once the
/// module has it. -1, the database emptied too, when the module's memory had
/// no room for what the load builds: never 1, which a page takes for bytes
/// that are no database and lets go of (`loads` in web/fennec.js). Refused
/// for any of these, the database is left empty ([`took`]).
///
/// # Safety
/// `ptr` must be valid and `len` bytes long, or `len` 0.
#[no_mangle]
pub unsafe extern "C" fn fennec_load(handle: u32, ptr: *const u8, len: usize) -> i32 {
    let bytes = match ptr.is_null() || len == 0 {
        // No image, refused as bytes that are not one.
        true => &[][..],
        // SAFETY: not null and not empty, so valid for `len` bytes, as the
        // contract says: the page's `fennec_alloc(len)` buffer holding the
        // image, alive across the call, `len` at most `isize::MAX`.
        false => unsafe { std::slice::from_raw_parts(ptr, len) },
    };
    collate::take_missing();
    loaded(with_slot(handle, |s| {
        emptied(s);
        let r = loading(len).and_then(|()| s.db.load(bytes));
        took(s, r)
    }))
}

/// `s`'s database let go of for an empty one, its change ring's capacity
/// and its journal kept, and an image begun of it with it: a load replaces
/// the database whole. Loaded into as it stood, a load added the image's
/// collections to its own under the ids the image gave them, two sharing
/// one where each database had made its first -- the journal's frames
/// name a collection by its id, and a restore replayed one's writes into
/// the other -- and what the database held stood beside the image's in
/// memory as it loaded, freed only where a create replaced it.
fn emptied(s: &mut Slot) {
    let mut empty = Database::new();
    empty.set_change_capacity(s.db.change_capacity());
    if let Some(j) = &s.journal {
        empty.set_sink(Box::new(JournalSink(Arc::clone(j))));
    }
    s.db = empty;
    s.chunks = Chunks::default();
}

/// What a load into `s` answers: the collation data it found missing, the
/// database emptied when it did -- its `@sorted` indexes were built without
/// it -- and on any refusal: no room for what the load builds, bytes that do
/// not read, a record of a later version. A load applies each record as it
/// reads it and builds the indexes after, so one refused part way held part
/// of the image, its later collections' indexes built empty and its change
/// ring reset; left so on a refusal for the bytes, as it was, the page
/// read and stored that half.
fn took(s: &mut Slot, r: Result<usize>) -> Result<u32> {
    let missing = match &r {
        Ok(n) => {
            s.loaded = *n;
            s.db.collation_missing() | collate::take_missing()
        }
        Err(_) => 0,
    };
    if missing != 0 || r.is_err() {
        emptied(s);
    }
    // The database another now, held as the one it replaced was.
    #[cfg(feature = "object")]
    s.held.on(&mut s.db);
    r.map(|_| missing)
}

/// What `fennec_load` and `fennec_load_owned` answer, written once for both.
fn loaded(out: Option<Result<u32>>) -> i32 {
    match out {
        Some(Ok(0)) => 0,
        Some(Ok(missing)) => (2 | missing << 2) as i32,
        Some(Err(Error::Quota(_))) => -1,
        _ => 1,
    }
}

/// [`fennec_load`] over bytes it takes: an allocation `fennec_alloc` made
/// for `len`, which the database keeps and reads its documents from rather
/// than copy them out of it. The caller does not free it.
///
/// # Safety
/// `ptr` must come from `fennec_alloc(len)` and not be used after.
#[no_mangle]
pub unsafe extern "C" fn fennec_load_owned(handle: u32, ptr: *mut u8, len: usize) -> i32 {
    if ptr.is_null() {
        return 1;
    }
    let bytes: Vec<u8> = match len {
        // `fennec_alloc(0)`'s dangling pointer, which owns nothing: no
        // image, refused as bytes that are not one.
        0 => Vec::new(),
        // SAFETY: as its contract says, `ptr` is `fennec_alloc(len)`'s,
        // never used after: `System`'s block of `len` bytes at an
        // alignment of 1 -- the layout a `Vec<u8>` of capacity `len` frees
        // with, through the global allocator, which frees through `System`
        // (`Reserve`) -- `len` no more than `isize::MAX`, which
        // `fennec_alloc` refuses past, and every byte written, the page
        // having copied the image in.
        _ => unsafe { Vec::from_raw_parts(ptr, len, len) },
    };
    let base: fennec_core::store::Base = Arc::new(bytes);
    collate::take_missing();
    loaded(with_slot(handle, |s| {
        emptied(s);
        let r = loading(len).and_then(|()| s.db.load_mapped(base));
        took(s, r)
    }))
}

/// Whether a load of an image of `len` bytes may begin: the reserve held
/// from its start where the memory, the image counted again for what the
/// load builds of it, comes past `RESERVE_FROM`, and the load refused,
/// before it takes anything, where the memory has no room for it -- the
/// module short no longer than the call. Begun holding none, a load of 15
/// MB grew past `RESERVE_FROM` as it took the documents in, and under 18
/// MiB trapped there, before any of what it builds asked.
#[cfg(target_arch = "wasm32")]
fn loading(len: usize) -> Result<()> {
    let reach = core::arch::wasm32::memory_size(0).saturating_add(len >> 16);
    match reach < RESERVE_FROM >> 16 || RESERVE.hold() {
        true => Ok(()),
        false => Err(fennec_core::engine::refused()),
    }
}

/// Natively every load may begin: no reserve is held.
#[cfg(not(target_arch = "wasm32"))]
fn loading(_: usize) -> Result<()> {
    Ok(())
}

/// The bytes the last `fennec_load` took: all of them, or those before a
/// last record a crash cut short. A page's file is cut back there before
/// anything is appended to it: a write appended after the torn bytes is
/// read back as the rest of them, and the next load loses it.
#[no_mangle]
pub extern "C" fn fennec_loaded(handle: u32) -> usize {
    with_slot(handle, |s| s.loaded).unwrap_or(0)
}

/// Returns the collection statistics as JSON.
#[no_mangle]
pub extern "C" fn fennec_stats(handle: u32) -> *mut u8 {
    let out = with_db(handle, |db| {
        let mut s = String::from("[");
        for (i, st) in db.stats().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str("{\"name\":");
            json::escape_into(&mut s, &st.name);
            s.push_str(&format!(
                ",\"documents\":{},\"bytes\":{},\"dead_bytes\":{},\"segments\":{},\"vector_indexes\":[",
                st.documents, st.bytes, st.dead_bytes, st.segments
            ));
            for (j, v) in st.vector_indexes.iter().enumerate() {
                if j > 0 {
                    s.push(',');
                }
                s.push_str("{\"field\":");
                json::escape_into(&mut s, &v.field);
                s.push_str(&format!(
                    ",\"count\":{},\"dim\":{},\"arena_bytes\":{},\"precision\":\"{}\"}}",
                    v.count,
                    v.dim,
                    v.arena_bytes,
                    if v.precision == fennec_core::value::VecPrec::F16 { "f16" } else { "f32" }
                ));
            }
            s.push_str("]}");
        }
        s.push(']');
        s
    })
    .unwrap_or_else(|| "[]".to_string());
    boxed(out.as_bytes())
}

/// A parameter is a JavaScript value, which `JSON.stringify` wrote: a
/// double from 1e16 up as the shortest digits reading back as it, 2^60 as
/// `1152921504606847000` -- an int no double holds, another number than the
/// one the page held, and as an int and a float compare by their true
/// values, one finding none of 2^60's rows. No JavaScript value is an int
/// no double holds, so such an int is read as the double it rounds to, the
/// int that double is. None rounds to 2^63: `JSON.stringify` writes 2^63
/// and past as digits past an `i64`, read as the float, and the double
/// below it, 2^63 - 1024, as `9223372036854775000`, which rounds back to
/// it; changing the value's kind there cost the module 126 bytes of drop
/// glue for none of the page's values. A BigInt is one, though, and beside
/// one the page writes every number as every digit of its int, which is not
/// looked through (`run`). Looked for in the page
/// instead, before its `JSON.stringify` -- a walk of its values -- a `run`
/// putting 1 000 documents took 2.3% longer, and after it, a match for 16
/// digits in a row, 30%, every long fraction a match; here only a text
/// whose reading met an int past 2^53 is looked through
/// (`json::wide::count`).
fn as_double(v: &mut Value) {
    const PAST: f64 = 9_223_372_036_854_775_808.0;
    match v {
        Value::Int(i) => {
            let d = *i as f64;
            if d < PAST {
                *i = d as i64;
            }
        }
        Value::List(items) => items.iter_mut().for_each(as_double),
        Value::Object(members) => members.iter_mut().for_each(|(_, v)| as_double(v)),
        _ => {}
    }
}

/// The last mode of `fennec_schema` that reads a request: a comparison as a
/// server's, `follow`, in a Durable Object's module alone.
#[cfg(feature = "schema")]
const ASKED: u32 = if cfg!(feature = "object") { 2 } else { 1 };

/// A Durable Object's module: the server's answers, and what its database is
/// held to.
#[cfg(feature = "object")]
mod object;

// A release holds no simulation: under `--cfg fennec_sim` the clocks and
// the index maps' hasher are a simulator's (`fennec_core::time::sim`,
// `fennec_core::maps::Keys`). A cfg reaches rustc from RUSTFLAGS,
// CARGO_ENCODED_RUSTFLAGS, a target's rustflags or build.rustflags alike,
// so the crate refuses it here, whichever set it. Above the tests, so
// that no line a panic's location names moves.
#[cfg(fennec_sim)]
compile_error!("fennec-wasm is never built with --cfg fennec_sim, a simulation's build");

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A handle closed answers no database and is never handed out again,
    /// its slot a pointer's size: 100 opened and closed leave 100 words,
    /// and the next open takes a slot past them all. A hundred, not ten
    /// thousand: Miri runs this crate's tests whole (`tools/miri.sh`), and
    /// ten thousand opens there ran the job past its 30 minutes.
    #[test]
    fn a_closed_handle_is_a_word_and_never_reused() {
        assert_eq!(
            std::mem::size_of::<Option<Box<Slot>>>(),
            std::mem::size_of::<usize>()
        );
        let first = fennec_open();
        let mut last = first;
        for _ in 0..100 {
            let h = fennec_open();
            assert!(h > last, "handle {h} after {last}");
            fennec_close(h);
            assert!(with_slot(h, |_| ()).is_none());
            last = h;
        }
        assert!(with_slot(first, |_| ()).is_some());
        let next = fennec_open();
        assert!(next > last);
        // A closed handle's calls answer that no database holds it.
        assert_eq!(run(last, "get t", "", &[]), no_handle(last));
        assert!(with_db(last, |_| ()).is_none());
        fennec_close(first);
        fennec_close(next);
    }

    /// An int no double holds is the double JavaScript wrote it from; any
    /// other is itself, inside lists and objects too. `9223372036854775000`,
    /// what `JSON.stringify` writes of 2^63 - 1024, the greatest double short
    /// of 2^63, is that double.
    #[test]
    fn a_parameter_is_the_double_javascript_held() {
        let p60 = 1i64 << 60;
        let mut v = Value::List(vec![
            Value::Int(1_152_921_504_606_847_000),
            Value::Int(p60 + 1),
            Value::Int(p60),
            Value::Int((1 << 53) + 1),
            Value::Int((1 << 53) + 3),
            Value::Int(i64::MAX),
            Value::Int(i64::MIN),
            Value::Int(-1_152_921_504_606_847_000),
            Value::Object(vec![("a".into(), Value::Int(1_152_921_504_606_847_000))]),
            Value::Float(0.5),
            Value::Int(9_223_372_036_854_775_000),
        ]);
        as_double(&mut v);
        let want = Value::List(vec![
            Value::Int(p60),
            Value::Int(p60),
            Value::Int(p60),
            Value::Int(1 << 53),
            Value::Int((1 << 53) + 4),
            Value::Int(i64::MAX),
            Value::Int(i64::MIN),
            Value::Int(-p60),
            Value::Object(vec![("a".into(), Value::Int(p60))]),
            Value::Float(0.5),
            Value::Int(9_223_372_036_854_774_784),
        ]);
        assert_eq!(v, want);
    }

    /// A space ahead of the parameters is the page's word that each int in
    /// them is every digit of it, a BigInt's; with none, 2^53 + 1 is the
    /// double it rounds to.
    #[test]
    fn a_space_ahead_keeps_every_digit_of_a_parameter() {
        let h = fennec_open();
        run(h, "create collection t (n int, l [int], j json)", "[]", &[]);
        run(
            h,
            "put t {n: $1, l: $2, j: $3}",
            " [9007199254740993,[9007199254740993],{\"a\":9007199254740993}]",
            &[],
        );
        let found = |text: &str, params: &str| run(h, text, params, &[]).contains("\"count\":1");
        assert!(found(
            "get t where n = 9007199254740993 and l has 9007199254740993 and j.a = 9007199254740993 count",
            "[]"
        ));
        assert!(found("get t where n = $1 count", " [9007199254740993]"));
        assert!(!found("get t where n = $1 count", "[9007199254740993]"));
        run(h, "set t {n: $1} where true", "[9007199254740993]", &[]);
        assert!(found("get t where n = 9007199254740992 count", "[]"));
        fennec_close(h);
    }

    #[test]
    fn text_that_is_not_utf8_reads_as_from_utf8_lossy_reads_it() {
        let mut cases: Vec<Vec<u8>> = vec![
            b"\xff".to_vec(),
            b"a\xffb".to_vec(),
            b"\xe2\x82".to_vec(),
            b"x\xe2\x82".to_vec(),
            b"\xe2\x82y\xf0\x9f\x98".to_vec(),
            b"\xed\xa0\x80".to_vec(),
            b"\xc0\x80\xf8\x88\x80\x80\x80".to_vec(),
            "ok \u{1F600}".as_bytes().to_vec(),
        ];
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        for _ in 0..5_000 {
            let mut b = Vec::new();
            for _ in 0..(x % 12) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                b.push([b'a', 0x80, 0xc3, 0xa9, 0xe2, 0xf0, 0x9f, 0xff][(x % 8) as usize]);
            }
            cases.push(b);
        }
        for b in &cases {
            let want = String::from_utf8_lossy(b);
            // SAFETY: `b` is a `Vec` of `b.len()` bytes, alive across the
            // call and the comparison after.
            let got = unsafe { str_from(b.as_ptr(), b.len()) };
            assert_eq!(got, want, "{b:?}");
        }
    }

    /// An allocator with a budget of bytes, as a module's memory that can
    /// grow no further: past it, null.
    struct Budget(Cell<usize>);

    // SAFETY: the system's allocations, each counted against the budget
    // while it is held; `realloc` is the trait's, through these two.
    unsafe impl GlobalAlloc for Budget {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if layout.size() > self.0.get() {
                return std::ptr::null_mut();
            }
            self.0.set(self.0.get() - layout.size());
            // SAFETY: the caller's layout.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            self.0.set(self.0.get() + layout.size());
            // SAFETY: the caller's, made by `alloc` above.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    /// The module's allocator past its memory: an allocation, or a buffer
    /// grown, that the memory has no room for is made from the reserve,
    /// where a `Vec` would have aborted -- a trap that ends the module --
    /// and one past the reserve too is null, never an abort; the reserve is
    /// taken back once what took it is freed, and held only from
    /// `RESERVE_FROM` on; a statement being read stops once it is given up
    /// (`read_on`), and reads on from the next call. A reserve never given
    /// up (`spend`), never asked again, or a call that does not let the
    /// reading on, fails it.
    #[test]
    fn an_allocation_past_the_memory_is_made_from_the_reserve() {
        let r = Reserve::new(Budget(Cell::new(RESERVE_LEN + 1024)));
        let held = |r: &Reserve<Budget>| !r.held.load(Relaxed).is_null();
        let from = RESERVE_FROM >> 16;
        r.take(from - 1);
        assert!(!held(&r), "below RESERVE_FROM no reserve is held");
        r.take(from);
        assert!(held(&r));
        let small = Layout::from_size_align(2048, 8).unwrap();
        // SAFETY: a layout of 2 KiB.
        let p = unsafe { r.alloc(small) };
        assert!(!p.is_null(), "made from the reserve");
        assert!(!held(&r));
        let big = Layout::from_size_align(RESERVE_LEN, 16).unwrap();
        // SAFETY: a layout of the reserve's size.
        assert!(unsafe { r.alloc(big) }.is_null(), "no reserve left: null");
        assert!(
            fennec_core::engine::read_on().is_err(),
            "a statement read on refused once spent"
        );
        r.take(from);
        assert!(
            fennec_core::engine::read_on().is_ok(),
            "a call asking it back reads on, held or not"
        );
        assert!(
            !held(&r),
            "no room to take it back while 2 KiB of it is held"
        );
        // SAFETY: `p` is `r`'s allocation of `small`.
        unsafe { r.dealloc(p, small) };
        r.take(from);
        assert!(held(&r), "taken back once freed");
        // A buffer grown past the memory: the reserve's, its bytes kept.
        let half = Layout::from_size_align(512, 8).unwrap();
        // SAFETY: a layout of 512 bytes, which the budget's 1 KiB left holds.
        let p = unsafe { r.alloc(half) };
        assert!(!p.is_null() && held(&r));
        // SAFETY: `p` holds 512 bytes.
        unsafe { p.write_bytes(7, 512) };
        // SAFETY: `p` is `r`'s allocation of `half`, grown to 4 KiB.
        let q = unsafe { r.realloc(p, half, 4096) };
        assert!(!q.is_null() && !held(&r));
        // SAFETY: `q` holds 4 096 bytes, the first 512 copied.
        assert!(unsafe { std::slice::from_raw_parts(q, 512) }
            .iter()
            .all(|&b| b == 7));
        // SAFETY: `q` is `r`'s allocation of 4 096 bytes, alignment 8.
        unsafe { r.dealloc(q, Layout::from_size_align(4096, 8).unwrap()) };
    }

    /// A length past `isize::MAX` is no allocation Rust can describe: it is
    /// refused with a null, which the page reads as no room (`#room`),
    /// never made into a `Layout` the allocator is handed. On wasm32 that
    /// is an image of 2 GiB or more, which `fennec_load_owned` then took as
    /// a `Vec` and `fennec_load` as a slice, neither of which may be that
    /// long. An empty one is the dangling pointer, freed as nothing.
    #[test]
    fn an_allocation_past_isize_max_is_refused() {
        assert!(fennec_alloc(isize::MAX as usize + 1).is_null());
        assert!(fennec_alloc(usize::MAX).is_null());
        let empty = fennec_alloc(0);
        assert!(!empty.is_null());
        // SAFETY: what `fennec_alloc(0)` answered, freed as its length.
        unsafe { fennec_free(empty, 0) };
        let p = fennec_alloc(3);
        assert!(!p.is_null());
        // SAFETY: `fennec_alloc(3)`'s, freed once.
        unsafe { fennec_free(p, 3) };
    }

    /// An answer the memory has no room for is a null, which the page reads
    /// as that refusal (`#len` in web/fennec.js): never the abort it was,
    /// which stopped the module once its statement had run, nor a write
    /// through the null. One that fits is its length and its bytes.
    #[test]
    fn an_answer_the_memory_has_no_room_for_is_a_null() {
        let a = Budget(Cell::new(64));
        assert!(
            boxed_by(&a, &[7; 61]).is_null(),
            "65 bytes past a budget of 64"
        );
        assert_eq!(a.0.get(), 64, "nothing taken");
        let p = boxed_by(&a, b"abc");
        assert!(!p.is_null());
        // SAFETY: `boxed_by`'s buffer of 7 bytes, made through `a` with an
        // alignment of 1: read, then freed once with that layout.
        unsafe {
            assert_eq!(
                std::slice::from_raw_parts(p, 7),
                &[3, 0, 0, 0, b'a', b'b', b'c']
            );
            a.dealloc(p, Layout::from_size_align_unchecked(7, 1));
        }
        assert_eq!(a.0.get(), 64);
    }

    /// Modes 3 and 4 describe the database and take no request: their text
    /// is not read, whatever pointer and length come with it, as the native
    /// library's `FENNEC_SCHEMA_DESCRIBE` leaves its text unread. Read
    /// first, a pointer to nothing with a length was made a slice: the
    /// standard library's precondition check aborted this test.
    #[cfg(feature = "schema")]
    #[test]
    fn a_description_reads_no_request() {
        let h = fennec_open();
        run(h, "create collection t (a int)", "", &[]);
        for (mode, has) in [(3, "\"name\":\"t\""), (4, "create collection t (a int)")] {
            let nothing = std::ptr::NonNull::<u8>::dangling().as_ptr();
            // SAFETY: under modes 3 and 4 the contract asks nothing of the
            // pointer and the length, which are not read.
            let out = read(unsafe { fennec_schema(h, nothing, usize::MAX, mode, 0.0) });
            assert!(out.contains(has), "{mode}: {out}");
        }
        fennec_close(h);
    }

    /// A page's buffers go through the exports as a page hands them: a
    /// text, its parameters and its vectors each in a `fennec_alloc` buffer
    /// of its own length, the image taken a chunk at a time, loaded from a
    /// buffer the page keeps (`fennec_load`) and from one the module takes
    /// (`fennec_load_owned`), a description handed back as a request and
    /// read to its length, and bytes that are no chunk of collation data,
    /// every answer freed as its length says. The page's own tests run
    /// these in the module, where nothing watches its memory; here they
    /// run natively, each pointer's use read by Miri (`make miri`,
    /// docs/design/conventions.md#miri).
    #[cfg(feature = "schema")]
    #[test]
    fn a_pages_buffers_go_through_the_exports() {
        /// A buffer the page made for `bytes` and wrote them into.
        fn handed(bytes: &[u8]) -> *mut u8 {
            let p = fennec_alloc(bytes.len());
            assert!(!p.is_null());
            // SAFETY: `fennec_alloc(len)`'s block of `len` bytes, which
            // nothing else points at -- or, for none, its dangling
            // pointer, through which a copy of no byte writes nothing.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
            p
        }
        /// An answer's bytes, its buffer freed as its length says.
        fn taken(ptr: *mut u8) -> Vec<u8> {
            // SAFETY: as `read`'s: a buffer `boxed` made, its length's four
            // bytes and then that many, freed once with its whole length.
            unsafe {
                let mut len = [0u8; 4];
                std::ptr::copy_nonoverlapping(ptr, len.as_mut_ptr(), 4);
                let len = u32::from_le_bytes(len) as usize;
                let bytes = std::slice::from_raw_parts(ptr.add(4), len).to_vec();
                fennec_free(ptr, 4 + len);
                bytes
            }
        }
        fn ask(h: u32, text: &str, params: &str, vectors: &[u8]) -> String {
            let bufs = [text.as_bytes(), params.as_bytes(), vectors].map(|b| (handed(b), b.len()));
            let [(t, tn), (p, pn), (v, vn)] = bufs;
            // SAFETY: each pointer is `fennec_alloc`'s for the length beside
            // it, written whole and alive across the call.
            let out = unsafe { fennec_query(h, t, tn, p, pn, v, vn, 0.0) };
            for (ptr, len) in bufs {
                // SAFETY: `fennec_alloc(len)`'s, freed once.
                unsafe { fennec_free(ptr, len) };
            }
            read(out)
        }
        let h = fennec_open();
        let r = ask(h, "create collection t (a int, e vector<17>)", "", &[]);
        assert!(r.contains("\"ok\""), "{r}");
        // The vector beside the JSON (`fennec_abi::with_vectors`): its
        // place, its length, its `f32`s -- seventeen, a block of sixteen
        // and one past it (`value::held_copy`).
        let e: Vec<f32> = (0..17).map(|i| i as f32 * 0.5).collect();
        let mut beside = [1u32.to_le_bytes(), 17u32.to_le_bytes()].concat();
        e.iter().for_each(|x| beside.extend(x.to_le_bytes()));
        let r = ask(h, "put t {a: $1, e: $2}", "[7, null]", &beside);
        assert!(r.contains("\"affected\""), "{r}");
        let rows = ask(h, "get t select a, e", "", &[]);
        assert!(rows.contains("\"a\":7") && rows.contains("7.5"), "{rows}");

        // The image, a chunk at a time as a page stores it, then none.
        let mut image = Vec::new();
        for _ in 0..fennec_snapshot_chunks(h) {
            image.extend(taken(fennec_snapshot_chunk(h)));
        }
        assert!(!image.is_empty() && taken(fennec_snapshot_chunk(h)).is_empty());
        let (kept, owned) = (fennec_open(), fennec_open());
        let p = handed(&image);
        // SAFETY: the page's buffer of the image's length, alive across
        // the load, which copies what it keeps, and freed once after it.
        unsafe {
            assert_eq!(fennec_load(kept, p, image.len()), 0);
            fennec_free(p, image.len());
        }
        assert_eq!(fennec_loaded(kept), image.len());
        // SAFETY: `fennec_alloc`'s buffer for the image's length, written
        // whole, and the module's from here: neither used nor freed after.
        let loaded = unsafe { fennec_load_owned(owned, handed(&image), image.len()) };
        assert_eq!(loaded, 0);
        for copy in [kept, owned] {
            assert_eq!(ask(copy, "get t select a, e", "", &[]), rows);
        }

        // The database described, and its description handed back as a
        // request: a plan, read to its length.
        // SAFETY: mode 3 reads no request, whatever comes with it.
        let described = taken(unsafe { fennec_schema(h, std::ptr::null(), 0, 3, 0.0) });
        let p = handed(&described);
        // SAFETY: the page's buffer of the description's length, alive
        // across the call and freed once after it.
        let plan = unsafe {
            let plan = fennec_schema(owned, p, described.len(), 0, 0.0);
            fennec_free(p, described.len());
            read(plan)
        };
        assert!(plan.contains("\"kind\":\"schema\""), "{plan}");

        let junk = b"no chunk of collation data";
        let p = handed(junk);
        // SAFETY: the page's buffer of that length, freed once after.
        unsafe {
            assert_eq!(fennec_add_chunk(p, junk.len()), -1);
            fennec_free(p, junk.len());
        }
        for h in [h, kept, owned] {
            fennec_close(h);
        }
    }

    #[test]
    fn query_through_abi() {
        let h = fennec_open();
        let r = run(
            h,
            "create collection t (a int, e vector<2> @hnsw(l2))",
            "",
            &[],
        );
        assert!(r.contains("\"ok\""), "{r}");
        let r = run(h, r#"put t {a: 1, e: [1.0, 0.0]}"#, "", &[]);
        assert!(r.contains("\"affected\""), "{r}");
        let r = run(h, "get t near e $1 limit 1", "[[1.0, 0.0]]", &[]);
        assert!(r.contains("_score"), "{r}");
        let r = run(h, "broken query", "", &[]);
        assert!(r.contains("\"error\""), "{r}");
        fennec_close(h);
    }

    #[test]
    fn changes_through_abi() {
        let h = fennec_open();
        run(h, "create collection t (a int)", "", &[]);
        let at = fennec_changes(h, 0.0);
        let seq_only = read(at);
        assert!(seq_only.contains("\"collections\":[\"t\"]"), "{seq_only}");

        // A text whose last statement fails is put back whole: nothing to name.
        run(h, "create collection u (a int)", "", &[]);
        let seq = seq_of(h);
        let r = run(h, "put t {a: 1}; put u {a: \"x\"}", "", &[]);
        assert!(r.contains("error"), "{r}");
        let out = read(fennec_changes(h, seq as f64));
        assert!(out.contains("\"collections\":[]"), "{out}");
        run(h, "put t {a: 1}; put u {a: 2}", "", &[]);
        let out = read(fennec_changes(h, seq as f64));
        assert!(out.contains("\"collections\":[\"t\",\"u\"]"), "{out}");
        // A dropped collection has no name left: everything is stale.
        let seq = seq_of(h);
        run(h, "drop collection u", "", &[]);
        let out = read(fennec_changes(h, seq as f64));
        assert!(out.contains("\"collections\":null"), "{out}");

        // Shrink the ring and overflow it to check that the horizon rises.
        fennec_set_change_capacity(h, 1);
        run(h, "put t [{a: 1}, {a: 2}]", "", &[]);
        let out = read(fennec_changes(h, 0.0));
        assert!(out.contains("\"collections\":null"), "{out}");
        fennec_close(h);
    }

    /// The change counter, as `changeSeq` reads it.
    fn seq_of(h: u32) -> u64 {
        let out = read(fennec_changes(h, f64::MAX));
        let n = &out["{\"seq\":".len()..];
        n[..n.find(',').unwrap()].parse().unwrap()
    }

    /// Turns a `boxed` buffer into a string (`[u32 len][contents]`).
    fn read(ptr: *mut u8) -> String {
        // SAFETY: `ptr` is a buffer `boxed` made, as every export answering
        // one does: its length's four bytes, then that many, which it frees
        // with its whole length, once.
        unsafe {
            let mut len = [0u8; 4];
            std::ptr::copy_nonoverlapping(ptr, len.as_mut_ptr(), 4);
            let len = u32::from_le_bytes(len) as usize;
            let s =
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr.add(4), len)).into_owned();
            fennec_free(ptr, 4 + len);
            s
        }
    }
}
