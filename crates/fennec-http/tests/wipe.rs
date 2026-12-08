//! A secret's bytes are gone from the block that held it by the time the
//! allocator takes the block back (`crypto::wipe`): what a hash, an HMAC
//! key, a sealing key, a secret held as text, a follower's token and a
//! server's replication token leave in their blocks as they are dropped,
//! every byte of each written. An allocator of this binary's own copies a
//! block out as it is handed back, before the system frees it: the one
//! place a freed block may be read. (The lib tests' allocator,
//! `crypto::freed`, searches every block of bytes let go instead, for what
//! a path leaves behind: a tenant hook's secrets.)
//!
//! What it holds is that each holder wipes at all: a `Drop` taken away, or
//! a holder keeping its secret in a plain `String`, fails its case in any
//! build. Not that the optimizer kept the stores: no test inside the
//! program sees a dead store go, since the read that looks at the block is
//! what makes a store before it live. With `wipe`'s volatile stores made
//! plain ones every case passes here in a release build too, and the
//! machine code keeps them as well while `wipe` and the drops are out of
//! line: the volatile stores are what keeps them whatever the compiler
//! inlines (docs/design/security.md#secrets-wiped-from-memory).

use fennec_http::crypto::{HmacKey, Secret, Sha256};
use fennec_http::replication::{Replication, Upstream};
use fennec_http::seal::Key;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

/// The block watched, by its address (0: none), and what it held as it was
/// handed back: its first [`MOST`] bytes and how many of them were copied
/// (`usize::MAX` before it was).
static WATCHED: AtomicUsize = AtomicUsize::new(0);
const MOST: usize = 1024;
static SEEN: [AtomicU8; MOST] = [const { AtomicU8::new(0) }; MOST];
static SEEN_LEN: AtomicUsize = AtomicUsize::new(usize::MAX);

/// One case at a time: the watch is the process's.
static ONE: Mutex<()> = Mutex::new(());

struct Watching;

// SAFETY: every block is `System`'s, made and freed with the layout the
// caller gives, as `GlobalAlloc` asks; the copy reads a block before it is
// freed, inside its size.
unsafe impl GlobalAlloc for Watching {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: `l` is the caller's, of a nonzero size.
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if p as usize == WATCHED.load(SeqCst) {
            let n = l.size().min(MOST);
            for (i, seen) in SEEN.iter().enumerate().take(n) {
                // SAFETY: `p` is a block of `l.size()` bytes, not yet freed,
                // `i` inside it; each byte was written as what it held was
                // made (a text's whole capacity by its wipe).
                seen.store(unsafe { p.add(i).read_volatile() }, SeqCst);
            }
            SEEN_LEN.store(n, SeqCst);
            WATCHED.store(0, SeqCst);
        }
        // SAFETY: `p` is a block `System` made with `l` (`alloc`).
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static WATCHING: Watching = Watching;

/// What the block at `at` held as it was handed back, `drop` dropping
/// what holds it.
fn freed(at: *const u8, drop: impl FnOnce()) -> Vec<u8> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    SEEN_LEN.store(usize::MAX, SeqCst);
    WATCHED.store(at as usize, SeqCst);
    drop();
    let n = SEEN_LEN.load(SeqCst);
    assert_ne!(n, usize::MAX, "the block watched was not handed back");
    SEEN[..n].iter().map(|b| b.load(SeqCst)).collect()
}

/// What the block of a boxed `value` held as it was handed back.
fn boxed<T>(value: T) -> Vec<u8> {
    let b = Box::new(value);
    // Its bytes made before it is dropped, whatever the optimizer sees.
    black_box(&b);
    let at = (&*b as *const T).cast::<u8>();
    freed(at, move || drop(b))
}

fn zeros(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| *b == 0)
}

const HEX: &str = "8f0c5e2a91d4b7360c1fe2a95b8d4c73e1a06f9d2b45c8e7a3f1d06b9c4e2a51";

/// The control: a block nothing wipes is handed back as it was, so the
/// watch reads the block it names.
#[test]
fn a_block_nothing_wipes_is_handed_back_as_it_was() {
    assert_eq!(boxed([0x5au8; 64]), [0x5au8; 64]);
}

#[test]
fn a_hash_is_wiped_as_it_drops() {
    let mut h = Sha256::new();
    h.update(b"a password, a key's padded block: whatever was fed it");
    let seen = boxed(h);
    assert!(zeros(&seen), "{seen:02x?}");
}

#[test]
fn an_hmac_key_is_wiped_as_it_drops() {
    let key = HmacKey::new(b"a secret of more than thirty-two bytes, as HS256 wants");
    let clone = key.clone();
    let seen = boxed(key);
    assert!(zeros(&seen), "{seen:02x?}");
    let seen = boxed(clone);
    assert!(zeros(&seen), "a clone: {seen:02x?}");
}

#[test]
fn a_sealing_key_is_wiped_as_it_drops() {
    let key = Key::from_hex(HEX).unwrap();
    let seen = boxed(key.clone());
    assert!(zeros(&seen), "{seen:02x?}");
    // A file's frames are seal.rs's `frames_wipe_their_key_as_they_drop`:
    // their kind leaves bytes of the block unwritten, which no read here
    // may take.
}

#[test]
fn a_secret_held_as_text_is_wiped_as_it_drops() {
    let mut text = String::with_capacity(96);
    text.push_str("a token of thirty-two bytes and some more besides");
    // Cut short in place: what it held past its length is its to wipe too.
    text.truncate(10);
    let at = text.as_ptr();
    let secret = Secret::from(text);
    let clone = secret.clone();
    let seen = freed(at, move || drop(secret));
    assert_eq!(seen.len(), 96);
    assert!(zeros(&seen), "{seen:02x?}");
    // A clone is a text of its own, wiped as it drops.
    let at = clone.as_ptr();
    let seen = freed(at, move || drop(clone));
    assert!(!seen.is_empty() && zeros(&seen), "a clone: {seen:02x?}");
}

/// A follower's token is a [`Secret`]: its block wiped as the follower's
/// upstream is let go.
#[test]
fn a_followers_token_is_wiped_as_it_drops() {
    let token = String::from("a replication token of thirty-two bytes and more");
    let at = token.as_ptr();
    let upstream = Upstream::new("http://127.0.0.1:1", token).unwrap();
    let seen = freed(at, move || drop(upstream));
    assert!(!seen.is_empty() && zeros(&seen), "{seen:02x?}");
}

/// A server's replication token is a [`Secret`]: a tenant's is a copy of
/// its node's, made at each open and wiped as the tenant's replication is
/// let go -- closed, moved or evicted.
#[test]
fn a_replication_token_is_wiped_as_it_drops() {
    let token = String::from("a node's replication token, of thirty-two bytes and more");
    let at = token.as_ptr();
    let repl = Replication::new(Some(token), None, None);
    let seen = freed(at, move || drop(repl));
    assert!(!seen.is_empty() && zeros(&seen), "{seen:02x?}");
}
