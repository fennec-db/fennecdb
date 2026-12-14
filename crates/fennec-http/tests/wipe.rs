//! A secret's bytes are gone from the block that held it by the time the
//! allocator takes the block back (`crypto::wipe`): what a hash, an HMAC
//! key, a sealing key, a secret held as text, a follower's token and a
//! server's replication token leave in their blocks as they are dropped,
//! every byte of each written. An allocator of this binary's own copies a
//! block out as it is handed back, before the system frees it: the one
//! place a freed block may be read.
//!
//! The wipes a function makes of buffers of its own are read another way:
//! no case can name a block the function makes and lets go inside itself,
//! so while a case looks for a secret ([`holding`]) the allocator searches
//! every block of bytes handed back for it, as the lib tests' allocator
//! (`crypto::freed`) does -- a key file's text and a JWKS file's, the texts
//! parsed from it and its `k` decoded, a verified token's text as the cache
//! lets it go, what base64 had decoded of a text it refused. Each fails
//! with its wipe taken out (docs/design/security.md's row 42 names them).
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
//!
//! The cases that read a file are named without `wipe`: Miri, which runs
//! this binary's cases named so (`tools/miri.sh`), refuses a program the
//! machine's files.

use fennec_archive::seal::Key;
use fennec_http::access::{Access, Demands};
use fennec_http::crypto::{
    b64_decode, b64_encode, b64url_encode, hmac_sha256, HmacKey, Secret, Sha256,
};
use fennec_http::replication::{Replication, Upstream};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

/// The block watched, by its address (0: none), and what it held as it was
/// handed back: its first [`MOST`] bytes and how many of them were copied
/// (`usize::MAX` before it was).
static WATCHED: AtomicUsize = AtomicUsize::new(0);
const MOST: usize = 1024;
static SEEN: [AtomicU8; MOST] = [const { AtomicU8::new(0) }; MOST];
static SEEN_LEN: AtomicUsize = AtomicUsize::new(usize::MAX);

/// While a case looks for a secret ([`holding`]): its bytes, its length
/// (0: none is looked for), and the blocks handed back holding it since
/// the look began.
const SOUGHT_MOST: usize = 128;
static SOUGHT: [AtomicU8; SOUGHT_MOST] = [const { AtomicU8::new(0) }; SOUGHT_MOST];
static SOUGHT_LEN: AtomicUsize = AtomicUsize::new(0);
static FOUND: AtomicUsize = AtomicUsize::new(0);

/// One case at a time: the watch and the look are the process's.
static ONE: Mutex<()> = Mutex::new(());

struct Watching;

/// Counts the block at `p` of `l` if it is one of bytes holding the
/// secret looked for.
///
/// # Safety
///
/// `p` is a block of `l` this allocator made, not yet handed back.
unsafe fn look(p: *const u8, l: Layout) {
    let n = SOUGHT_LEN.load(SeqCst);
    if n == 0 || l.align() != 1 || l.size() < n {
        return;
    }
    let mut sought = [0u8; SOUGHT_MOST];
    for (s, a) in sought.iter_mut().zip(&SOUGHT).take(n) {
        *s = a.load(SeqCst);
    }
    // SAFETY: `p` is a live block of `l.size()` bytes (the caller's), each
    // written: a block of bytes is made zeroed, and zeroed as it grows
    // (`alloc`, `realloc`), whatever was written over that since.
    let block = unsafe { std::slice::from_raw_parts(p, l.size()) };
    if block.windows(n).any(|w| w == &sought[..n]) {
        FOUND.fetch_add(1, SeqCst);
    }
}

// SAFETY: every block is `System`'s, made, resized and freed with the
// layout the caller gives, as `GlobalAlloc` asks; the copy and the look
// read a block before it is freed, inside its size.
unsafe impl GlobalAlloc for Watching {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: `l` is the caller's, of a nonzero size. A block of bytes
        // is made zeroed, so that a look reads only bytes written.
        unsafe {
            if l.align() == 1 {
                System.alloc_zeroed(l)
            } else {
                System.alloc(l)
            }
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // SAFETY: `l` is the caller's, of a nonzero size.
        unsafe { System.alloc_zeroed(l) }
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
        // SAFETY: `p` is a block this allocator made with `l`, handed back
        // by the caller: looked at before `System` frees it (`alloc`).
        unsafe {
            look(p, l);
            System.dealloc(p, l)
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        if l.align() == 1 && SOUGHT_LEN.load(SeqCst) != 0 {
            // While a look is on, a block of bytes resized is made anew and
            // the old one handed back through `dealloc`: one a move leaves
            // behind is let go like any.
            // SAFETY: `size` is nonzero and within `isize` (the caller's
            // contract), and an alignment of 1 is a power of two; `p` holds
            // `l.size()` bytes and the new block `size`, apart, and `p` is
            // handed back once.
            unsafe {
                let new = System.alloc_zeroed(Layout::from_size_align_unchecked(size, 1));
                if !new.is_null() {
                    std::ptr::copy_nonoverlapping(p, new, l.size().min(size));
                    self.dealloc(p, l);
                }
                return new;
            }
        }
        // SAFETY: the caller's block, layout and size, as `realloc` takes
        // them; the room added is inside the block it answered.
        unsafe {
            let new = System.realloc(p, l, size);
            if l.align() == 1 && !new.is_null() && size > l.size() {
                new.add(l.size()).write_bytes(0, size - l.size());
            }
            new
        }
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

/// How many blocks of bytes handed back while `f` ran, on any thread,
/// held `secret`: 0 where every holder wiped it as it let it go.
fn holding(secret: &[u8], f: impl FnOnce()) -> usize {
    assert!(
        (1..=SOUGHT_MOST).contains(&secret.len()),
        "a secret of 1 to {SOUGHT_MOST} bytes"
    );
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            SOUGHT_LEN.store(0, SeqCst);
        }
    }
    for (a, b) in SOUGHT.iter().zip(secret) {
        a.store(*b, SeqCst);
    }
    FOUND.store(0, SeqCst);
    SOUGHT_LEN.store(secret.len(), SeqCst);
    let off = Off;
    f();
    drop(off);
    FOUND.load(SeqCst)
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

/// The look's control: a text nothing wipes is found in the block it is
/// handed back in, so a look that finds none read the blocks let go.
#[test]
fn a_text_nothing_wipes_is_found_as_it_is_let_go() {
    let text = String::from("a text nothing wipes, let go as it was");
    assert_eq!(holding(b"nothing wipes", move || drop(text)), 1);
}

/// base64 refused half-way wipes what it had decoded before the digit it
/// refused: a key's bytes, where the text is a JWKS's `k` or a hook's
/// `whsec_` secret.
#[test]
fn base64_refused_half_way_wipes_what_it_had_decoded() {
    const DECODED: &[u8; 36] = b"the bytes of a key, decoded, refused";
    let text = format!("{}!", b64_encode(DECODED));
    let found = holding(DECODED, || assert_eq!(b64_decode(&text), None));
    assert_eq!(found, 0, "a block let go holding what was decoded");
}

/// An HS256 token for `claims` exactly as given.
fn signed(secret: &[u8], claims: &str) -> String {
    let head = b64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = b64url_encode(claims.as_bytes());
    let sig = hmac_sha256(secret, format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", b64url_encode(&sig))
}

/// A token verified is kept by its text, so as not to verify it again, and
/// the text wiped as the cache lets it go (`access::forget`): here as the
/// demands change, for which every shard is emptied.
#[test]
fn a_verified_tokens_text_is_wiped_as_the_cache_lets_it_go() {
    const SECRET: &[u8] = b"an HS256 secret of thirty-two bytes or more";
    let access = Access::new(SECRET, "").unwrap();
    let token = signed(SECRET, r#"{"sub":"a","exp":4000000000}"#);
    // Verified, and kept.
    assert!(access.scope(&token, 1_000).is_ok());
    // The signature, which no text but the token's holds.
    let sig = token.rsplit('.').next().unwrap();
    let mut access = Some(access);
    let found = holding(sig.as_bytes(), || {
        access = access.take().map(|a| a.demanding(Demands::default()));
    });
    assert_eq!(found, 0, "a block let go holding the token's text");
}

/// A file holding a secret's text, in a directory of a case's own, removed
/// as it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str, text: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("fennec-wipe-{}-{case}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("secret");
        std::fs::write(&path, text).unwrap();
        // Its owner's alone: a key file open to others is warned of.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        Scratch(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// A key file's text -- `fennec key`'s 64 hexadecimal digits -- is wiped
/// once the key is read from it (`Key::from_file`).
#[test]
fn no_block_a_key_files_read_lets_go_holds_its_text() {
    // A key of this case's own: the cases run at once, and a look finds a
    // block another lets go as well.
    const KEY: &str = "3b9e0f6a27c4d1588e2f7a0c49b63d15f08a7e2c6b91d4035e7f1a2c8d64b09e";
    let file = Scratch::new("key", &format!("{KEY}\n"));
    let mut key = None;
    let found = holding(KEY.as_bytes(), || key = Key::from_file(file.path()).ok());
    assert!(key.is_some(), "the key file was read");
    assert_eq!(found, 0, "a block let go holding the key file's text");
}

/// A JWKS file of the one HS256 key `key`, and its `k` as the file writes
/// it and as it is parsed: the file escapes its first digit, so that a
/// look for either finds the file's text or the parsed text alone. Each
/// case has a key of its own: the cases run at once, and a look finds a
/// block another lets go as well.
fn jwks(key: &[u8; 40]) -> (String, String, String) {
    let k = b64url_encode(key);
    let written = format!("\\u{:04x}{}", k.as_bytes()[0], &k[1..]);
    let file = format!(r#"{{"keys":[{{"kty":"oct","alg":"HS256","kid":"one","k":"{written}"}}]}}"#);
    (file, written, k)
}

/// A JWKS file's text is wiped once its keys are read
/// (`Access::from_jwks`).
#[test]
fn no_block_a_jwks_files_read_lets_go_holds_its_text() {
    let (text, written, _) = jwks(b"a JWKS file's own key, its text sought..");
    let file = Scratch::new("jwks-text", &text);
    let mut access = None;
    let found = holding(written.as_bytes(), || {
        access = Access::from_jwks(file.path(), "").ok()
    });
    assert!(access.is_some(), "the JWKS file was read");
    assert_eq!(found, 0, "a block let go holding the file's text");
}

/// The texts parsed from a JWKS file, its `k` among them, are wiped once
/// its keys are read.
#[test]
fn no_block_a_jwks_files_read_lets_go_holds_its_k_as_parsed() {
    let (text, _, k) = jwks(b"a JWKS file's own key, its `k` parsed...");
    let file = Scratch::new("jwks-parsed", &text);
    let mut access = None;
    let found = holding(k.as_bytes(), || {
        access = Access::from_jwks(file.path(), "").ok()
    });
    assert!(access.is_some(), "the JWKS file was read");
    assert_eq!(found, 0, "a block let go holding the `k` parsed");
}

/// An HS256 key's bytes, decoded from a JWKS file's `k`, are wiped once
/// the key is made of them: the key holds its padded blocks hashed.
#[test]
fn no_block_a_jwks_files_read_lets_go_holds_its_key_decoded() {
    const KEY: &[u8; 40] = b"a JWKS file's own key, its bytes sought.";
    let (text, _, _) = jwks(KEY);
    let file = Scratch::new("jwks-key", &text);
    let mut access = None;
    let found = holding(KEY, || access = Access::from_jwks(file.path(), "").ok());
    assert!(access.is_some(), "the JWKS file was read");
    assert_eq!(found, 0, "a block let go holding the key's bytes");
}

/// A JWKS file read again as it changes -- a rotation -- has its text
/// wiped once the new keys are read, as at the first read.
#[test]
fn no_block_a_jwks_files_read_again_lets_go_holds_its_text() {
    const ROTATED: &[u8; 40] = b"the key a rotation put in, forty bytes..";
    let (text, _, _) = jwks(b"a JWKS file's own key, before rotation..");
    let file = Scratch::new("jwks-again", &text);
    let access = Access::from_jwks(file.path(), "").unwrap();
    // The keys rotated: the file written again, modified at a time of its
    // own, which the next look sees.
    let (again, written, _) = jwks(ROTATED);
    std::fs::write(file.path(), &again).unwrap();
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let f = std::fs::File::options()
        .write(true)
        .open(file.path())
        .unwrap();
    f.set_modified(at).unwrap();
    drop(f);
    // A check looks at the file once a second (`now`): this one reads it
    // again, whatever the token.
    let found = holding(written.as_bytes(), || drop(access.scope("not a token", 1)));
    // Read again: a token under the rotated key is taken.
    let token = signed(ROTATED, r#"{"sub":"a","exp":4000000000}"#);
    assert!(access.scope(&token, 1).is_ok(), "the file was read again");
    assert_eq!(found, 0, "a block let go holding the file's new text");
}
