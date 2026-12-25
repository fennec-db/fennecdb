//! The smallest crypto set SCRAM-SHA-256 and HS256 JWTs need: SHA-256,
//! HMAC, PBKDF2, and base64 in both its alphabets -- and ChaCha20-Poly1305
//! (RFC 8439), which seals an archive's files (`seal.rs`), and the RS256
//! and ES256 (`p256.rs`) verifications an identity provider's tokens need.
//!
//! No dependencies, like the rest of fennecdb. Each primitive is held to its
//! RFC's vectors in the tests at the end of the module -- SHA-256 to FIPS
//! 180-4's examples, HMAC to RFC 4231's seven cases, PBKDF2 to RFC 7914's,
//! and both where a key meets the block to Python's standard library's
//! (`hmac_pbkdf2_vectors.txt`), ChaCha20, Poly1305 and the AEAD to RFC
//! 8439's appendix A whole (`rfc8439_vectors.txt`), HChaCha20 to
//! draft-irtf-cfrg-xchacha's, RS256 at each end of the keys it takes to
//! OpenSSL's signatures (`rsa_bounds_vectors.txt`) -- the AEAD, RS256,
//! HMAC, PBKDF2 and ES256 to every case of Project Wycheproof's files
//! (`tests/wycheproof.rs`, `tests/es256.rs`), and SCRAM's exchange,
//! fennec-wire's, to RFC 7677's; hand-written crypto is only usable when it
//! can be proven against known vectors.

mod p256;
pub use p256::P256Key;

// ----------------------------------------------------------------- SHA-256

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

pub const SHA256_LEN: usize = 32;
const BLOCK: usize = 64;

#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; BLOCK],
    len: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// A hash's state, wiped as it is dropped ([`wipe`]), every byte of it:
/// what it was fed may be a secret -- an HMAC key's padded block, after
/// which `h` is as good as the key ([`HmacKey`]), a password, SCRAM's
/// client key -- and `buf` keeps a last block's bytes past `finish`. Every
/// hash's, whatever it hashed, as `ct_eq` takes every comparison of a
/// secret: a rule with no exceptions is one nobody has to weigh. Fourteen
/// stores of eight bytes beside a block's 64 rounds, made in one function
/// every drop calls: inlined, the wipes of the states a value holds grew
/// each place it is dropped, the server by kilobytes (`Drop` of `Secret`,
/// fennec-archive's `seal::Key` and `seal::Frames` the same).
impl Drop for Sha256 {
    #[inline(never)]
    fn drop(&mut self) {
        wiped(&mut self.h);
        wiped(&mut self.buf);
        wiped(core::slice::from_mut(&mut self.len));
        wiped(core::slice::from_mut(&mut self.total));
    }
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 {
            h: H0,
            buf: [0; BLOCK],
            len: 0,
            total: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.len > 0 {
            let want = BLOCK - self.len;
            let take = want.min(data.len());
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            data = &data[take..];
            if self.len == BLOCK {
                let block = self.buf;
                self.compress(&block);
                self.len = 0;
            }
        }
        while data.len() >= BLOCK {
            let (block, rest) = data.split_at(BLOCK);
            let mut b = [0u8; BLOCK];
            b.copy_from_slice(block);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.len = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; SHA256_LEN] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        // Pad with zeros until 8 bytes are left for the length field.
        while self.len != BLOCK - 8 {
            self.update(&[0x00]);
            // `update` grows total; the padding must not count towards the length.
            self.total = self.total.wrapping_sub(1);
        }
        let mut b = self.buf;
        b[BLOCK - 8..].copy_from_slice(&bits.to_be_bytes());
        self.compress(&b);
        let mut out = [0u8; SHA256_LEN];
        for (i, w) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; BLOCK]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = self.h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for (h, v) in self.h.iter_mut().zip(v) {
            *h = h.wrapping_add(v);
        }
    }
}

pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut h = Sha256::new();
    h.update(data);
    h.finish()
}

// --------------------------------------------------------------- HMAC/PBKDF2

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; SHA256_LEN] {
    HmacKey::new(key).mac(&[msg])
}

/// HMAC-SHA256 under one key, its two padded blocks hashed once: a MAC of
/// a short message is then two compressions where the key's blocks made it
/// four. What a router checks the global entry's mark on a request with
/// (`audit::EntryKey`): a mark checked, its parse and comparison included,
/// in 0.73-0.78 us, where the HMAC alone took 1.28-1.36 with the key's
/// blocks hashed each time (`make shard-bench ARGS=latency`'s `entry`
/// part).
///
/// Its two states are as good as the key -- whoever holds them MACs any
/// message -- and are wiped as they drop (`Sha256`'s `Drop`): a clone's
/// too, and the copies [`HmacKey::mac`] hashes on, each a `Sha256` of its
/// own.
#[derive(Clone)]
pub struct HmacKey {
    inner: Sha256,
    outer: Sha256,
}

impl HmacKey {
    pub fn new(key: &[u8]) -> HmacKey {
        let mut k = [0u8; BLOCK];
        if key.len() > BLOCK {
            let mut digest = sha256(key);
            k[..SHA256_LEN].copy_from_slice(&digest);
            wipe(&mut digest);
            #[cfg(any(test, feature = "test-seams"))]
            left::note(&[&digest]);
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let mut ipad = [0x36u8; BLOCK];
        let mut opad = [0x5cu8; BLOCK];
        for i in 0..BLOCK {
            ipad[i] ^= k[i];
            opad[i] ^= k[i];
        }
        let mut inner = Sha256::new();
        inner.update(&ipad);
        let mut outer = Sha256::new();
        outer.update(&opad);
        // The key and its padded blocks, which no MAC reads again: the two
        // states hold what one needs.
        wipe(&mut k);
        wipe(&mut ipad);
        wipe(&mut opad);
        #[cfg(any(test, feature = "test-seams"))]
        left::note(&[&k, &ipad, &opad]);
        HmacKey { inner, outer }
    }

    /// The MAC of the message `parts` make, one after another.
    pub fn mac(&self, parts: &[&[u8]]) -> [u8; SHA256_LEN] {
        let mut inner = self.inner.clone();
        for p in parts {
            inner.update(p);
        }
        let inner = inner.finish();
        let mut outer = self.outer.clone();
        outer.update(&inner);
        outer.finish()
    }
}

/// PBKDF2-HMAC-SHA256, a single 32-byte block of output (what SCRAM needs).
/// The password's padded blocks are hashed once (`HmacKey`), so a round is
/// two compressions where an HMAC made afresh each round took four.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iters: u32) -> [u8; SHA256_LEN] {
    let key = HmacKey::new(password);
    let mut u = key.mac(&[salt, &1u32.to_be_bytes()]);
    let mut out = u;
    for _ in 1..iters {
        u = key.mac(&[&u]);
        for i in 0..SHA256_LEN {
            out[i] ^= u[i];
        }
    }
    // The last round's MAC, from which every later one follows: wiped, as
    // the password's key is as it drops. `out` is the caller's to wipe.
    wipe(&mut u);
    #[cfg(any(test, feature = "test-seams"))]
    left::note(&[&u]);
    out
}

/// Whether `a` and `b` are the same bytes, in a time their length alone
/// sets: how every crate compares a secret -- a token, a mark, a MAC, a
/// signature -- and `tools/secret_eq_check.py` keeps `==` and `!=` off
/// them. `==` leaves at the first byte that differs, so the time an answer
/// takes says how much of a guess was right, and a guess can be grown a
/// byte at a time. Here every byte's difference is ORed into one
/// accumulator, read through `black_box`: what is asked of it is hidden
/// from the optimizer, which so cannot end the loop at the first
/// difference -- as a loop it took for a comparison it may (`bcmp`). A best
/// effort, as `black_box`'s own documentation says: the loop compiles as it
/// did, and the accumulator's store and load add two instructions to a
/// request's `authenticate`, which inlines it (a traced `handle`). A length
/// is no secret here.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    core::hint::black_box(d) == 0
}

// -------------------------------------------------------------------- wiping

/// What [`wipe`] zeros: an unsigned integer, every bit pattern of which is
/// a value and none of which is padding, so that a run of them may be
/// written as `u64`s. Sealed: a type with a pattern that is no value
/// (`bool`, `char`, a reference) is not one.
pub trait Word: Copy + word::Sealed {
    const ZERO: Self;
}

mod word {
    pub trait Sealed {}
    impl Sealed for u8 {}
    impl Sealed for u32 {}
    impl Sealed for u64 {}
    impl Sealed for usize {}
}

impl Word for u8 {
    const ZERO: u8 = 0;
}
impl Word for u32 {
    const ZERO: u32 = 0;
}
impl Word for u64 {
    const ZERO: u64 = 0;
}
impl Word for usize {
    const ZERO: usize = 0;
}

/// Overwrites `words` with zeros as what holds a secret lets it go -- a
/// key, a token, a hook's secret, a step of a derivation -- so that a core
/// dump, a page swapped out or a block the allocator hands out again does
/// not carry it on: how every crate wipes a secret (the `zeroize` pattern,
/// written here: no dependency). Volatile stores, which the optimizer must
/// make as written, where plain ones to a block about to be freed, or to a
/// value nothing reads again, are dead stores it may drop: the first build
/// of this, the wipe inlined into each drop, made an `HmacKey`'s drop the
/// free alone with plain ones and its 28 stores of eight bytes with these.
/// Out of line as it is now, plain ones are kept too, which nothing
/// promises of the next compiler or of what it inlines
/// (docs/design/security.md). Then a compiler fence, so that none is moved
/// past what frees the memory. A `u64` at a time where the run is aligned
/// to one, a word at a time at its ends.
///
/// Out of line: inlined, its alignment's arithmetic and loops at each
/// place a function wipes a buffer grew the server by 1 664 bytes of code.
/// `Sha256`'s drop alone takes the body inlined ([`wiped`]).
#[inline(never)]
pub fn wipe<W: Word>(words: &mut [W]) {
    wiped(words)
}

/// [`wipe`]'s body, which a hash's drop inlines: there it is 14 stores of
/// eight bytes, where four calls of `wipe` added 111 instructions to a
/// 64-byte hash's 6 642, 224 to a MAC's 10 201 and 3.5% to PBKDF2.
// A wipe: volatile stores into the words it is handed, which the
// optimizer may not drop as dead.
#[allow(unsafe_code)]
#[inline(always)]
fn wiped<W: Word>(words: &mut [W]) {
    // SAFETY: `align_to_mut` asks that the middle's bytes be `u64`s and
    // that what is written there leave `W`s: every bit pattern is a `u64`,
    // and a `W` (`u8`, `u32`, `u64` or `usize`, sealed) has no padding and
    // no pattern that is no value.
    let (head, middle, tail) = unsafe { words.align_to_mut::<u64>() };
    for w in middle {
        // SAFETY: `w` is a `&mut u64`: valid for a write, and aligned.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
    for w in head.iter_mut().chain(tail) {
        // SAFETY: `w` is a `&mut W`: valid for a write, and aligned.
        unsafe { core::ptr::write_volatile(w, W::ZERO) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// A text's bytes wiped ([`wipe`]) and the text left empty: a secret held
/// as a `String`, as its holder lets it go. Its whole capacity: a text cut
/// short in place (`truncate`) keeps what it held past its length.
#[inline(never)]
pub fn wipe_text(text: &mut String) {
    let mut bytes = core::mem::take(text).into_bytes();
    bytes.resize(bytes.capacity(), 0);
    wipe(&mut bytes);
}

/// A secret held as text -- a node's admin token, the token a replica
/// shows its primary, a hook's secret -- wiped as it is dropped
/// ([`wipe_text`]), a clone's as the clone is. What it holds is read as a
/// `str` (`Deref`), never shown: `Debug` writes `Secret(..)`, and no
/// `Display` is there to put it in a log line by mistake. Two are equal by
/// [`ct_eq`].
#[derive(Clone, Default)]
pub struct Secret(String);

impl Secret {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Secret {
        Secret(text)
    }
}

impl From<&str> for Secret {
    fn from(text: &str) -> Secret {
        Secret(text.to_string())
    }
}

impl core::ops::Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl PartialEq for Secret {
    fn eq(&self, other: &Secret) -> bool {
        ct_eq(self.0.as_bytes(), other.0.as_bytes())
    }
}

impl Eq for Secret {}

impl core::fmt::Debug for Secret {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    #[inline(never)]
    fn drop(&mut self) {
        wipe_text(&mut self.0);
    }
}

// -------------------------------------------------------------------- base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        s.push(B64[(n >> 18) as usize & 63] as char);
        s.push(B64[(n >> 12) as usize & 63] as char);
        s.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    decode64(s, b'+', b'/')
}

/// base64 in the alphabet whose last two digits are `d62` and `d63`. What
/// it decodes may be a key (a JWKS's `k`, a hook's `whsec_` secret): the
/// bytes are made in a block with room for all of them, so none is freed
/// with part of one as it grows, and wiped where the text is refused
/// half-way.
fn decode64(s: &str, d62: u8, d63: u8) -> Option<Vec<u8>> {
    // Four digits make three bytes, and the one, two or three after them
    // two at the most.
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 2);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            _ if c == d62 => 62,
            _ if c == d63 => 63,
            _ => {
                wipe(&mut out);
                return None;
            }
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// base64url without padding, as a JWT spells its three parts (RFC 7515).
pub fn b64url_encode(data: &[u8]) -> String {
    b64_encode(data)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

/// The inverse of [`b64url_encode`]. The standard alphabet's `+` and `/`
/// are refused: a token that mixes the two is not one this server made.
pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    if s.contains(['+', '/', '=']) {
        return None;
    }
    // In its own alphabet, where the standard one's text was made first:
    // two copies of a JWKS's key freed as they were, and two blocks a
    // token's part.
    decode64(s, b'-', b'_')
}

// -------------------------------------------------------- ChaCha20-Poly1305
//
// Chosen over AES-GCM for what hand-written crypto has to get right: ChaCha20
// is additions, rotations and xors, constant-time with no tables, where AES
// in software reads S-boxes by secret indexes. Poly1305 is the 26-bit-limb
// form (poly1305-donna), every step the same whatever the key.

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// One 64-byte block of the ChaCha20 key stream.
fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut init = [0u32; 16];
    init[..4].copy_from_slice(&[0x61707865, 0x3320646e, 0x79622d32, 0x6b206574]);
    for i in 0..8 {
        init[4 + i] = le32(&key[i * 4..]);
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = le32(&nonce[i * 4..]);
    }
    let mut s = init;
    rounds(&mut s);
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&s[i].wrapping_add(init[i]).to_le_bytes());
    }
    out
}

/// ChaCha20's 20 rounds over a state.
#[inline(always)]
fn rounds(s: &mut [u32; 16]) {
    for _ in 0..10 {
        quarter(s, 0, 4, 8, 12);
        quarter(s, 1, 5, 9, 13);
        quarter(s, 2, 6, 10, 14);
        quarter(s, 3, 7, 11, 15);
        quarter(s, 0, 5, 10, 15);
        quarter(s, 1, 6, 11, 12);
        quarter(s, 2, 7, 8, 13);
        quarter(s, 3, 4, 9, 14);
    }
}

/// HChaCha20 (draft-irtf-cfrg-xchacha, 2.2): a key of 256 bits made from
/// `key` and 128 bits of `input`, as XChaCha20 makes its subkey -- the
/// input where ChaCha20's counter and nonce stand, its 20 rounds, and the
/// state's first and last rows with nothing added back. A sealed file's
/// frames are sealed under the one made from its id (`seal.rs`): a nonce
/// can then repeat only among one file's frames, never across every file
/// a key seals. Never of a key ChaCha20 also runs under: a block's
/// keystream, 32 of its bytes known, is HChaCha20 of that key and the
/// block's counter and nonce (fennec-archive's `seal::FILE_KEYS`).
pub fn hchacha20(key: &[u8; 32], input: &[u8; 16]) -> [u8; 32] {
    let mut s = [0u32; 16];
    s[..4].copy_from_slice(&[0x61707865, 0x3320646e, 0x79622d32, 0x6b206574]);
    for i in 0..8 {
        s[4 + i] = le32(&key[i * 4..]);
    }
    for i in 0..4 {
        s[12 + i] = le32(&input[i * 4..]);
    }
    rounds(&mut s);
    let mut out = [0u8; 32];
    for (i, w) in s[..4].iter().chain(&s[12..]).enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    out
}

/// `data` xored with the key stream from block `counter` on.
pub fn chacha20_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(64).enumerate() {
        let ks = chacha20_block(key, counter.wrapping_add(i as u32), nonce);
        for (b, k) in chunk.iter_mut().zip(ks) {
            *b ^= k;
        }
    }
}

/// Poly1305's tag of `msg` under a one-time `key`.
pub fn poly1305(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    // r, clamped, in five 26-bit limbs; s the key's second half.
    let r0 = le32(&key[0..]) & 0x3ffffff;
    let r1 = (le32(&key[3..]) >> 2) & 0x3ffff03;
    let r2 = (le32(&key[6..]) >> 4) & 0x3ffc0ff;
    let r3 = (le32(&key[9..]) >> 6) & 0x3f03fff;
    let r4 = (le32(&key[12..]) >> 8) & 0x00fffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u32, 0u32, 0u32, 0u32, 0u32);
    for chunk in msg.chunks(16) {
        let mut b = [0u8; 17];
        b[..chunk.len()].copy_from_slice(chunk);
        b[chunk.len()] = 1;
        let hibit = (b[16] as u32) << 24;
        h0 += le32(&b[0..]) & 0x3ffffff;
        h1 += (le32(&b[3..]) >> 2) & 0x3ffffff;
        h2 += (le32(&b[6..]) >> 4) & 0x3ffffff;
        h3 += (le32(&b[9..]) >> 6) & 0x3ffffff;
        h4 += (le32(&b[12..]) >> 8) | hibit;
        let m = |a: u32, b: u32| a as u64 * b as u64;
        let d0 = m(h0, r0) + m(h1, s4) + m(h2, s3) + m(h3, s2) + m(h4, s1);
        let mut d1 = m(h0, r1) + m(h1, r0) + m(h2, s4) + m(h3, s3) + m(h4, s2);
        let mut d2 = m(h0, r2) + m(h1, r1) + m(h2, r0) + m(h3, s4) + m(h4, s3);
        let mut d3 = m(h0, r3) + m(h1, r2) + m(h2, r1) + m(h3, r0) + m(h4, s4);
        let mut d4 = m(h0, r4) + m(h1, r3) + m(h2, r2) + m(h3, r1) + m(h4, r0);
        let mut c = (d0 >> 26) as u32;
        h0 = d0 as u32 & 0x3ffffff;
        d1 += c as u64;
        c = (d1 >> 26) as u32;
        h1 = d1 as u32 & 0x3ffffff;
        d2 += c as u64;
        c = (d2 >> 26) as u32;
        h2 = d2 as u32 & 0x3ffffff;
        d3 += c as u64;
        c = (d3 >> 26) as u32;
        h3 = d3 as u32 & 0x3ffffff;
        d4 += c as u64;
        c = (d4 >> 26) as u32;
        h4 = d4 as u32 & 0x3ffffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x3ffffff;
        h1 += c;
    }
    // Full carry, then h - p chosen over h without a branch.
    let mut c = h1 >> 26;
    h1 &= 0x3ffffff;
    h2 += c;
    c = h2 >> 26;
    h2 &= 0x3ffffff;
    h3 += c;
    c = h3 >> 26;
    h3 &= 0x3ffffff;
    h4 += c;
    c = h4 >> 26;
    h4 &= 0x3ffffff;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= 0x3ffffff;
    h1 += c;
    let mut g0 = h0.wrapping_add(5);
    c = g0 >> 26;
    g0 &= 0x3ffffff;
    let mut g1 = h1.wrapping_add(c);
    c = g1 >> 26;
    g1 &= 0x3ffffff;
    let mut g2 = h2.wrapping_add(c);
    c = g2 >> 26;
    g2 &= 0x3ffffff;
    let mut g3 = h3.wrapping_add(c);
    c = g3 >> 26;
    g3 &= 0x3ffffff;
    let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);
    let mask = (g4 >> 31).wrapping_sub(1);
    let keep = !mask;
    h0 = (h0 & keep) | (g0 & mask);
    h1 = (h1 & keep) | (g1 & mask);
    h2 = (h2 & keep) | (g2 & mask);
    h3 = (h3 & keep) | (g3 & mask);
    h4 = (h4 & keep) | (g4 & mask);
    // h mod 2^128, plus s.
    let w0 = h0 | (h1 << 26);
    let w1 = (h1 >> 6) | (h2 << 20);
    let w2 = (h2 >> 12) | (h3 << 14);
    let w3 = (h3 >> 18) | (h4 << 8);
    let mut f = w0 as u64 + le32(&key[16..]) as u64;
    let t0 = f as u32;
    f = w1 as u64 + le32(&key[20..]) as u64 + (f >> 32);
    let t1 = f as u32;
    f = w2 as u64 + le32(&key[24..]) as u64 + (f >> 32);
    let t2 = f as u32;
    f = w3 as u64 + le32(&key[28..]) as u64 + (f >> 32);
    let t3 = f as u32;
    let mut tag = [0u8; 16];
    for (i, t) in [t0, t1, t2, t3].iter().enumerate() {
        tag[i * 4..i * 4 + 4].copy_from_slice(&t.to_le_bytes());
    }
    tag
}

/// The Poly1305 tag of `aad` and `ct` as RFC 8439's AEAD lays them out.
fn aead_tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let block = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block[..32]);
    let pad = |n: usize| (16 - n % 16) % 16;
    let mut mac = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac.extend_from_slice(aad);
    mac.resize(mac.len() + pad(aad.len()), 0);
    mac.extend_from_slice(ct);
    mac.resize(mac.len() + pad(ct.len()), 0);
    mac.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305(&otk, &mac)
}

/// Encrypts `data` in place and returns its tag: ChaCha20-Poly1305.
pub fn seal_in_place(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    chacha20_xor(key, 1, nonce, data);
    aead_tag(key, nonce, aad, data)
}

/// Decrypts `data` in place when `tag` is its tag under `key`, `nonce` and
/// `aad`, and leaves it as it was otherwise.
pub fn open_in_place(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    data: &mut [u8],
    tag: &[u8],
) -> bool {
    if !ct_eq(&aead_tag(key, nonce, aad, data), tag) {
        return false;
    }
    chacha20_xor(key, 1, nonce, data);
    true
}

// ------------------------------------------------------------------- random

// `getrandom` on Linux, `getentropy` on macOS: no file descriptor to run
// out of (crypto/unix.rs).
#[cfg(unix)]
#[path = "crypto/unix.rs"]
mod os;

/// Neither Unix nor Windows (`os` below): no randomness of the system's is
/// read, so a key, a seal or a SCRAM nonce is refused, never the clock's.
#[cfg(not(any(unix, windows)))]
mod os {
    pub(super) fn fill(_buf: &mut [u8]) -> bool {
        false
    }
}

/// The system's randomness, `None` where it gives none. Every key and
/// nonce is made of it alone and refused without it: the clock, read twice
/// in one tick, is one nonce twice -- ChaCha20's keystream and Poly1305's
/// key used twice under one archive key. Ids, which are no secret, are
/// [`id_u64`]'s.
pub fn system_random(n: usize) -> Option<Vec<u8>> {
    #[cfg(any(test, feature = "test-seams"))]
    if REFUSED.with(|r| r.get()) {
        return None;
    }
    let mut buf = vec![0u8; n];
    #[cfg(any(test, feature = "test-seams"))]
    if let Some(given) = GIVEN.with(|g| g.get()) {
        for (b, g) in buf.iter_mut().zip(given.iter().cycle()) {
            *b = *g;
        }
        return Some(buf);
    }
    os::fill(&mut buf).then_some(buf)
}

#[cfg(any(test, feature = "test-seams"))]
thread_local! {
    /// Whether the system refuses its randomness, on a test's thread.
    static REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The bytes the system's randomness is, over and over, on a test's
    /// thread: a key made of it is one a test can look for ([`freed`]).
    static GIVEN: std::cell::Cell<Option<[u8; 32]>> = const { std::cell::Cell::new(None) };
}

/// `f` run with the system's randomness `bytes`, over and over, on this
/// thread: what a stand-in's seed or `fennec key`'s key is made of, known
/// to the test that looks for it in the blocks let go ([`freed::holding`]).
#[cfg(any(test, feature = "test-seams"))]
pub fn given_randomness<T>(bytes: [u8; 32], f: impl FnOnce() -> T) -> T {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            GIVEN.with(|g| g.set(None));
        }
    }
    GIVEN.with(|g| g.set(Some(bytes)));
    let _back = Back;
    f()
}

/// `f` run with the system refusing its randomness on this thread.
#[cfg(any(test, feature = "test-seams"))]
pub fn without_randomness<T>(f: impl FnOnce() -> T) -> T {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            REFUSED.with(|r| r.set(false));
        }
    }
    REFUSED.with(|r| r.set(true));
    let _back = Back;
    f()
}

/// 64 bits for an id -- a request's, a trace's, a hook set's version --
/// which must be unique and need not be secret: the system's randomness,
/// else the clock, the process id and the process's count of these through
/// SHA-256, so a server the system refuses still names its requests.
/// Never a key or a nonce: those are [`system_random`]'s alone.
pub fn id_u64() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static DRAWN: AtomicU64 = AtomicU64::new(0);
    if let Some(Ok(b)) = system_random(8).map(<[u8; 8]>::try_from) {
        return u64::from_le_bytes(b);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut h = Sha256::new();
    h.update(&now.to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    h.update(&DRAWN.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let d = h.finish();
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// A SCRAM nonce: a string in the base64 alphabet containing no `,` or `=`,
/// `None` where the system gives no randomness.
pub fn nonce(len: usize) -> Option<String> {
    Some(b64_encode(&system_random(len)?).replace('=', ""))
}

/// An RSA public key, for RS256 tokens an identity provider signs: the
/// modulus in 64-bit limbs, least significant first, and what Montgomery
/// multiplication by it needs, worked out once a key. Only verification,
/// which uses nothing secret, so nothing here needs to run in constant time.
/// In 32-bit limbs a 2048-bit verification took 166 us.
pub struct RsaKey {
    n: Vec<u64>,
    /// `-n^-1 mod 2^64`.
    n0: u64,
    /// `R^2 mod n`, `R = 2^(64 limbs)`.
    r2: Vec<u64>,
    e: u64,
    /// The modulus's length in bytes, a signature's.
    len: usize,
}

fn limbs(be: &[u8], k: usize) -> Vec<u64> {
    let mut out = vec![0u64; k];
    for (i, b) in be.iter().rev().enumerate() {
        out[i / 8] |= (*b as u64) << (8 * (i % 8));
    }
    out
}

/// `a >= b`, both `k` limbs.
fn geq(a: &[u64], b: &[u64]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

/// `a -= b`.
fn sub_in(a: &mut [u64], b: &[u64]) {
    let mut borrow = false;
    for (x, y) in a.iter_mut().zip(b) {
        let (d, o1) = x.overflowing_sub(*y);
        let (d, o2) = d.overflowing_sub(borrow as u64);
        *x = d;
        borrow = o1 || o2;
    }
}

impl RsaKey {
    /// A key from its modulus and exponent, big-endian as a JWK's `n` and
    /// `e` hold them: a modulus of 2048 to 8192 bits, an odd exponent from
    /// 3 of 64 bits at most. The bits are counted, the top byte's leading
    /// zeros taken off: in whole bytes, 256 at the least, a modulus of 2041
    /// bits was taken (v0.1.7 to v0.2.0), where RFC 7518 (3.3) asks 2048.
    /// A key is built as its JWKS file is read, never a request.
    pub fn new(n: &[u8], e: &[u8]) -> Option<RsaKey> {
        let n = &n[n.iter().position(|&b| b != 0)?..];
        let e = &e[e.iter().position(|&b| b != 0)?..];
        let bits = n.len() * 8 - n[0].leading_zeros() as usize;
        if !(2048..=8192).contains(&bits) || e.len() > 8 || n[n.len() - 1] & 1 == 0 {
            return None;
        }
        let e = e.iter().fold(0u64, |a, &b| a << 8 | b as u64);
        if e < 3 || e & 1 == 0 {
            return None;
        }
        let k = n.len().div_ceil(8);
        let nl = limbs(n, k);
        let mut inv = 1u64;
        for _ in 0..6 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(nl[0].wrapping_mul(inv)));
        }
        // 2^(128k) mod n by doubling 1 that many times.
        let mut r2 = vec![0u64; k];
        r2[0] = 1;
        for _ in 0..128 * k {
            let mut carry = 0;
            for x in r2.iter_mut() {
                let top = *x >> 63;
                *x = *x << 1 | carry;
                carry = top;
            }
            if carry != 0 || geq(&r2, &nl) {
                sub_in(&mut r2, &nl);
            }
        }
        Some(RsaKey {
            n: nl,
            n0: inv.wrapping_neg(),
            r2,
            e,
            len: n.len(),
        })
    }

    /// `a * b / R mod n`, into `out` (CIOS).
    fn mont(&self, a: &[u64], b: &[u64], t: &mut [u64], out: &mut [u64]) {
        let (n, k) = (&self.n, self.n.len());
        t.fill(0);
        for &bi in b {
            let mut c = 0u128;
            for j in 0..k {
                let x = t[j] as u128 + a[j] as u128 * bi as u128 + c;
                t[j] = x as u64;
                c = x >> 64;
            }
            let x = t[k] as u128 + c;
            t[k] = x as u64;
            t[k + 1] = (x >> 64) as u64;
            let m = t[0].wrapping_mul(self.n0) as u128;
            let mut c = (t[0] as u128 + m * n[0] as u128) >> 64;
            for j in 1..k {
                let x = t[j] as u128 + m * n[j] as u128 + c;
                t[j - 1] = x as u64;
                c = x >> 64;
            }
            let x = t[k] as u128 + c;
            t[k - 1] = x as u64;
            t[k] = t[k + 1] + (x >> 64) as u64;
        }
        out.copy_from_slice(&t[..k]);
        if t[k] != 0 || geq(out, n) {
            sub_in(out, n);
        }
    }

    /// Whether `sig` is this key's RSASSA-PKCS1-v1_5 signature of `msg`
    /// with SHA-256: RS256.
    pub fn verify_sha256(&self, msg: &[u8], sig: &[u8]) -> bool {
        let k = self.n.len();
        if sig.len() != self.len {
            return false;
        }
        let s = limbs(sig, k);
        if geq(&s, &self.n) {
            return false;
        }
        let (mut t, mut a, mut x, mut y) = (
            vec![0u64; k + 2],
            vec![0u64; k],
            vec![0u64; k],
            vec![0u64; k],
        );
        self.mont(&s, &self.r2, &mut t, &mut a);
        x.copy_from_slice(&a);
        for bit in (0..63 - self.e.leading_zeros()).rev() {
            self.mont(&x, &x, &mut t, &mut y);
            if self.e >> bit & 1 == 1 {
                self.mont(&y, &a, &mut t, &mut x);
            } else {
                std::mem::swap(&mut x, &mut y);
            }
        }
        let mut one = vec![0u64; k];
        one[0] = 1;
        self.mont(&x, &one, &mut t, &mut y);
        // EMSA-PKCS1-v1_5: 00 01 ff.. 00, SHA-256's DigestInfo, the hash --
        // made from the message and compared whole, as RFC 8017 verifies
        // (8.2.2), never parsed: a lenient parse of the padding is where an
        // e = 3 forgery gets in (Wycheproof's cases, tests/wycheproof.rs).
        const INFO: [u8; 19] = [
            0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
            0x01, 0x05, 0x00, 0x04, 0x20,
        ];
        let mut want = vec![0xffu8; self.len];
        want[0] = 0;
        want[1] = 1;
        let tail = INFO.len() + SHA256_LEN;
        want[self.len - tail - 1] = 0;
        want[self.len - tail..self.len - SHA256_LEN].copy_from_slice(&INFO);
        want[self.len - SHA256_LEN..].copy_from_slice(&sha256(msg));
        let got: Vec<u8> = (0..self.len)
            .rev()
            .map(|i| (y[i / 8] >> (8 * (i % 8))) as u8)
            .collect();
        ct_eq(&got, &want)
    }
}

// `BCryptGenRandom` on Windows (crypto/windows.rs). Below the code a Unix
// build compiles, so its lines -- a panic's location among them -- stay
// where they were (docs/design/windows.md, 7l).
#[cfg(windows)]
#[path = "crypto/windows.rs"]
mod os;

/// The lib tests' allocator: `System`'s, which, while a test looks for a
/// secret ([`freed::holding`]), searches each block of bytes handed back --
/// freed, or left behind by a `realloc` that moved what it held -- for the
/// secret's bytes before the system has the block again. It reads what a
/// holder leaves in every block it lets go, wherever in the code the block
/// was made -- a sidecar's text, a parsed body's, a text grown past its
/// room -- as `tests/wipe.rs`'s allocator does for the paths a crate's
/// user reaches, besides the one block a case names there.
///
/// Only a block of bytes is read (aligned to one: a `String`'s, a
/// `Vec<u8>`'s, where a secret's bytes are), and every one is made zeroed,
/// the room a `realloc` adds to one zeroed too, so that each byte read was
/// written: a byte never written is no value to read, nor a struct's
/// padding, which a block of another type holds.
// The lib tests' allocator: a `GlobalAlloc` over `System`'s that reads
// each block of bytes handed back.
#[allow(unsafe_code)]
#[cfg(any(test, feature = "test-seams"))]
pub mod freed {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};
    use std::sync::Mutex;

    /// The longest secret looked for.
    const MOST: usize = 64;
    static SOUGHT: [AtomicU8; MOST] = [const { AtomicU8::new(0) }; MOST];
    /// The length of the secret looked for, 0 while none is.
    static LEN: AtomicUsize = AtomicUsize::new(0);
    /// The blocks handed back holding it since the look began.
    static FOUND: AtomicUsize = AtomicUsize::new(0);
    /// One look at a time: the allocator is the process's.
    static ONE: Mutex<()> = Mutex::new(());

    /// The allocator itself: installed by fennec-http's lib tests below,
    /// and at the root of fennec-archive's (`test-seams`), whose seal
    /// tests look for a key's bytes in the blocks let go.
    pub struct Looking;

    /// Counts the block at `p` of `l` if it is one of bytes holding the
    /// secret looked for.
    ///
    /// # Safety
    ///
    /// `p` is a block of `l` this allocator made, not yet handed back.
    unsafe fn look(p: *const u8, l: Layout) {
        let n = LEN.load(SeqCst);
        if n == 0 || l.align() != 1 || l.size() < n {
            return;
        }
        let mut sought = [0u8; MOST];
        for (s, a) in sought.iter_mut().zip(&SOUGHT).take(n) {
            *s = a.load(SeqCst);
        }
        // SAFETY: `p` is a live block of `l.size()` bytes (the caller's),
        // each written: zeroed as it was made and as it grew (`alloc`,
        // `realloc`), whatever was written over that since.
        let block = unsafe { std::slice::from_raw_parts(p, l.size()) };
        if block.windows(n).any(|w| w == &sought[..n]) {
            FOUND.fetch_add(1, SeqCst);
        }
    }

    // SAFETY: every block is `System`'s, made, resized and freed with the
    // layout the caller gives, as `GlobalAlloc` asks; a block is read and
    // copied inside its size before it is freed.
    unsafe impl GlobalAlloc for Looking {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            // SAFETY: `l` is the caller's, of a nonzero size.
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
            // SAFETY: `p` is a block this allocator made with `l`, handed
            // back by the caller: read before `System` frees it.
            unsafe {
                look(p, l);
                System.dealloc(p, l)
            }
        }

        unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
            if l.align() == 1 && LEN.load(SeqCst) != 0 {
                // While a look is on, a block of bytes resized is made anew
                // and the old one handed back through `dealloc`: one a move
                // leaves behind is let go like any.
                // SAFETY: `size` is nonzero and within `isize` (the
                // caller's contract), and an alignment of 1 is a power of
                // two; `p` holds `l.size()` bytes and the new block `size`,
                // apart, and `p` is handed back once.
                unsafe {
                    let new = System.alloc_zeroed(Layout::from_size_align_unchecked(size, 1));
                    if !new.is_null() {
                        std::ptr::copy_nonoverlapping(p, new, l.size().min(size));
                        self.dealloc(p, l);
                    }
                    return new;
                }
            }
            // SAFETY: the caller's block, layout and size, as `realloc`
            // takes them; the room added is inside the block it answered.
            unsafe {
                let new = System.realloc(p, l, size);
                if l.align() == 1 && !new.is_null() && size > l.size() {
                    new.add(l.size()).write_bytes(0, size - l.size());
                }
                new
            }
        }
    }

    // A binary's: fennec-archive's lib tests install their own.
    #[cfg(test)]
    #[global_allocator]
    static LOOKING: Looking = Looking;

    /// The sources a look is made from. `openapi`'s tests read every source
    /// of this crate, on threads of their own, and let each go: a look for
    /// text one of these held found that block, once in some forty runs of
    /// the lib tests, and called it a secret left behind.
    const SOURCES: [&str; 3] = [
        include_str!("crypto.rs"),
        include_str!("hooks.rs"),
        include_str!("tenant_hooks.rs"),
    ];

    /// How many blocks of bytes handed back while `f` ran, on any thread,
    /// held `secret`: 0 where every holder wiped it as it let it go. What is
    /// sought stands in no source ([`SOURCES`]): a byte of it is an escape
    /// there.
    pub fn holding(secret: &[u8], f: impl FnOnce()) -> usize {
        assert!(
            (1..=MOST).contains(&secret.len()),
            "a secret of 1 to 64 bytes"
        );
        let stands = |s: &&str| {
            let mut at = s.as_bytes().windows(secret.len());
            at.any(|w| super::ct_eq(w, secret))
        };
        // The other runs of these looks hold it: a walk of the three files is
        // ten minutes of Miri.
        assert!(
            cfg!(miri) || !SOURCES.iter().any(stands),
            "a source file holds what this look seeks: write a byte of it as an escape"
        );
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                LEN.store(0, SeqCst);
            }
        }
        for (a, b) in SOUGHT.iter().zip(secret) {
            a.store(*b, SeqCst);
        }
        FOUND.store(0, SeqCst);
        LEN.store(secret.len(), SeqCst);
        let off = Off;
        f();
        drop(off);
        FOUND.load(SeqCst)
    }
}

/// What a function's wipes of the runs on its stack left in them, noted
/// in the function as the wipes ran: a run on the stack is no block an
/// allocator takes back ([`freed`]), and no test may read a frame once its
/// function returned. A note holds that the wipe is there and zeros the run
/// it names -- a wipe taken out leaves the key in its note -- not that no
/// other copy is left on the stack, which nothing holds
/// (docs/design/security.md#secrets-wiped-from-memory, *Not defended*).
#[cfg(any(test, feature = "test-seams"))]
pub mod left {
    use std::cell::RefCell;

    thread_local! {
        /// What each run noted held, while [`noted`] runs on this thread.
        static NOTED: RefCell<Option<Vec<Vec<u8>>>> = const { RefCell::new(None) };
    }

    /// Notes what each of `runs` holds, where a test looks on this thread.
    pub fn note<const N: usize>(runs: &[&[u8; N]]) {
        // `try_with`: a key made as the thread's locals are let go notes
        // nothing.
        let _ = NOTED.try_with(|n| {
            if let Some(noted) = n.borrow_mut().as_mut() {
                noted.extend(runs.iter().map(|r| r.to_vec()));
            }
        });
    }

    /// What the runs `f`'s wipes named held as each wipe was done, in the
    /// order they were.
    pub fn noted(f: impl FnOnce()) -> Vec<Vec<u8>> {
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                NOTED.with(|n| n.borrow_mut().take());
            }
        }
        NOTED.with(|n| *n.borrow_mut() = Some(Vec::new()));
        let off = Off;
        f();
        let noted = NOTED.with(|n| n.borrow_mut().take()).unwrap_or_default();
        drop(off);
        noted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hex as the RFCs print it, its spaces passed over; `-` is no bytes,
    /// as the vector files write an empty field.
    fn unhex(s: &str) -> Vec<u8> {
        if s == "-" {
            return Vec::new();
        }
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    const SUNSCREEN: &[u8] = b"Ladies and Gentlemen of the class of '99: If I could offer you \
        only one tip for the future, sunscreen would be it.";

    /// Keys of 2048, 2056, 3072 (e = 3) and 4096 bits, and messages each
    /// signed by node:crypto (`sign('sha256', msg, key)`).
    #[test]
    fn rsa_pkcs1_sha256_as_node_signs() {
        for line in include_str!("rsa_vectors.txt").lines() {
            let f: Vec<Vec<u8>> = line.split(' ').map(unhex).collect();
            let key = RsaKey::new(&f[0], &f[1]).unwrap();
            let (msg, sig) = (&f[2], &f[3]);
            assert!(key.verify_sha256(msg, sig), "{} bits", f[0].len() * 8);
            let mut other = msg.clone();
            other.push(0);
            assert!(!key.verify_sha256(&other, sig));
            for at in [0, sig.len() / 2, sig.len() - 1] {
                let mut bad = sig.clone();
                bad[at] ^= 1;
                assert!(!key.verify_sha256(msg, &bad));
            }
            assert!(!key.verify_sha256(msg, &sig[1..]));
            // The modulus itself is no signature, nor anything above it.
            assert!(!key.verify_sha256(msg, &f[0]));
        }
        assert!(RsaKey::new(&[0xff; 128], &[1, 0, 1]).is_none(), "1024 bits");
        assert!(RsaKey::new(&[0xff; 256], &[1]).is_none(), "e = 1");
        let mut even = vec![0xff; 256];
        even[255] = 0xfe;
        assert!(RsaKey::new(&even, &[1, 0, 1]).is_none(), "an even modulus");
    }

    /// RS256 at each end of the keys `RsaKey::new` takes, and one step past
    /// each: a modulus of 2048 bits at the least (e = 3) and of 8192 at
    /// the most (e = 2^64 - 59, the widest exponent), taken and verified;
    /// 2047 bits (e = 3: 256 bytes, as 2048 are, its top bit clear), 8200
    /// bits and an exponent of 65 bits (2^64 + 13, a 2048-bit modulus)
    /// refused, though each signature is good. Every key and signature of
    /// `rsa_bounds_vectors.txt` (`taken` or `refused`, then n, e, the
    /// message and its signature, in hex) is OpenSSL 3.6.3's, made by these
    /// commands:
    ///
    /// ```text
    /// printf 'fennecdb: RS256 at the ends of the keys it takes' > msg
    /// openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 \
    ///   -pkeyopt rsa_keygen_pubexp:3 -out low.pem                    # taken
    /// openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2047 \
    ///   -pkeyopt rsa_keygen_pubexp:3 -out under.pem                  # refused
    /// openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 \
    ///   -pkeyopt rsa_keygen_pubexp:18446744073709551629 -out wide.pem # refused
    /// openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:8192 \
    ///   -pkeyopt rsa_keygen_pubexp:18446744073709551557 -out high.pem # taken
    /// openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:8200 \
    ///   -pkeyopt rsa_keygen_pubexp:65537 -out over.pem               # refused
    /// openssl dgst -sha256 -sign <key>.pem -out <key>.sig msg
    /// openssl rsa -in <key>.pem -RSAPublicKey_out -outform DER  # n and e
    /// ```
    ///
    /// (8193 bits asked of OpenSSL gave 8192; 8200 is the first size it
    /// made past 1024 bytes.) Each bound has its reason, so none is
    /// narrowed: RFC 7518 (3.3) asks 2048 bits at the least, counted in
    /// bits (in whole bytes, 256 of them, v0.1.7 to v0.2.0 took 2041); a
    /// check's work grows with the square of the modulus, and whoever
    /// serves the JWKS document chooses it; an exponent is a `u64` here.
    #[test]
    fn rs256_at_each_end_of_the_keys_it_takes() {
        let mut taken = 0;
        let mut refused = 0;
        for line in include_str!("rsa_bounds_vectors.txt").lines() {
            let f: Vec<&str> = line.split(' ').collect();
            let (n, e, msg, sig) = (unhex(f[1]), unhex(f[2]), unhex(f[3]), unhex(f[4]));
            let bits = n.len() * 8 - n[0].leading_zeros() as usize;
            match f[0] {
                "taken" => {
                    let key = RsaKey::new(&n, &e).unwrap_or_else(|| panic!("{bits} bits"));
                    assert!(key.verify_sha256(&msg, &sig), "{bits} bits");
                    let mut bad = sig.clone();
                    bad[sig.len() / 2] ^= 1;
                    assert!(!key.verify_sha256(&msg, &bad));
                    taken += 1;
                }
                _ => {
                    assert!(
                        RsaKey::new(&n, &e).is_none(),
                        "{bits} bits, e of {} bytes",
                        e.len()
                    );
                    refused += 1;
                }
            }
        }
        assert_eq!((taken, refused), (2, 3));
    }

    /// RFC 8439, 2.4.2: ChaCha20 encryption.
    #[test]
    fn chacha20_rfc8439() {
        let key: [u8; 32] = (0u8..32).collect::<Vec<_>>().try_into().unwrap();
        let nonce: [u8; 12] = unhex("000000000000004a00000000").try_into().unwrap();
        let mut data = SUNSCREEN.to_vec();
        chacha20_xor(&key, 1, &nonce, &mut data);
        assert_eq!(
            data,
            unhex(
                "6e2e359a2568f98041ba0728dd0d6981e97e7aec1d4360c20a27afccfd9fae0b
                 f91b65c5524733ab8f593dabcd62b3571639d624e65152ab8f530c359f0861d8
                 07ca0dbf500d6a6156a38e088a22b65e52bc514d16ccf806818ce91ab7793736
                 5af90bbf74a35be6b40b8eedf2785e42874d"
            )
        );
    }

    /// RFC 8439, 2.5.2: Poly1305.
    #[test]
    fn poly1305_rfc8439() {
        let key: [u8; 32] =
            unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
                .try_into()
                .unwrap();
        assert_eq!(
            poly1305(&key, b"Cryptographic Forum Research Group").to_vec(),
            unhex("a8061dc1305136c6c22b8baf0c0127a9")
        );
    }

    /// RFC 8439, 2.8.2: the AEAD, and a tag that no longer matches.
    #[test]
    fn aead_rfc8439() {
        let key: [u8; 32] = (0x80u8..0xa0).collect::<Vec<_>>().try_into().unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let mut data = SUNSCREEN.to_vec();
        let tag = seal_in_place(&key, &nonce, &aad, &mut data);
        assert_eq!(
            data,
            unhex(
                "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6
                 3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36
                 92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc
                 3ff4def08e4b7a9de576d26586cec64b6116"
            )
        );
        assert_eq!(tag.to_vec(), unhex("1ae10b594f09e26a7e902ecbd0600691"));
        let mut back = data.clone();
        assert!(open_in_place(&key, &nonce, &aad, &mut back, &tag));
        assert_eq!(back, SUNSCREEN);
        // One bit of the text, of the associated data or of the tag.
        for (d, a, t) in [(0, 0, 0), (1, 0, 0), (0, 1, 0), (0, 0, 1)] {
            let (mut d2, mut a2, mut t2) = (data.clone(), aad.clone(), tag.to_vec());
            d2[5] ^= d;
            a2[3] ^= a;
            t2[15] ^= t;
            let ok = open_in_place(&key, &nonce, &a2, &mut d2, &t2);
            assert_eq!(ok, d + a + t == 0);
        }
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sha256_vectors() {
        // FIPS 180-4 / NIST examples
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 1,000,000 x 'a' -- exercises the multi-block path and the length field
        let mut h = Sha256::new();
        for _ in 0..1000 {
            h.update(&[b'a'; 1000]);
        }
        assert_eq!(
            hex(&h.finish()),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        // block boundaries
        for n in [55usize, 56, 63, 64, 65, 119, 120, 127, 128] {
            let data = vec![b'x'; n];
            let mut inc = Sha256::new();
            for c in data.chunks(7) {
                inc.update(c);
            }
            assert_eq!(inc.finish(), sha256(&data), "n={n}");
        }
    }

    /// RFC 4231, section 4: HMAC-SHA-256 in all seven test cases, the
    /// RFC's hex as it prints it -- keys shorter than the MAC (2) and
    /// longer than a block (6 and 7, hashed first), data past a block (3,
    /// 4, 7), and case 5's MAC cut to its first 128 bits. `HmacKey`, its
    /// padded blocks hashed once, gives each too, its message in two parts.
    #[test]
    fn hmac_rfc4231_all() {
        const AA131: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa \
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa \
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa \
             aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaa";
        // (key, data, HMAC-SHA-256)
        let cases: [(&str, &str, &str); 7] = [
            (
                "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b 0b0b0b0b",
                "4869205468657265",
                "b0344c61d8db38535ca8afceaf0bf12b 881dc200c9833da726e9376c2e32cff7",
            ),
            (
                "4a656665",
                "7768617420646f2079612077616e7420 666f72206e6f7468696e673f",
                "5bdcc146bf60754e6a042426089575c7 5a003f089d2739839dec58b964ec3843",
            ),
            (
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa aaaaaaaa",
                "dddddddddddddddddddddddddddddddd dddddddddddddddddddddddddddddddd \
                 dddddddddddddddddddddddddddddddd dddd",
                "773ea91e36800e46854db8ebd09181a7 2959098b3ef8c122d9635514ced565fe",
            ),
            (
                "0102030405060708090a0b0c0d0e0f10 111213141516171819",
                "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd \
                 cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd cdcd",
                "82558a389a443c0ea4cc819899f2083a 85f0faa3e578f8077a2e3ff46729665b",
            ),
            (
                "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c 0c0c0c0c",
                "546573742057697468205472756e6361 74696f6e",
                "a3b6167473100ee06e0c796c2955552b",
            ),
            (
                AA131,
                "54657374205573696e67204c61726765 72205468616e20426c6f636b2d53697a \
                 65204b6579202d2048617368204b6579 204669727374",
                "60e431591ee0b67f0d8a26aacbf5b77f 8e0bc6213728c5140546040f0ee37f54",
            ),
            (
                AA131,
                "54686973206973206120746573742075 73696e672061206c6172676572207468 \
                 616e20626c6f636b2d73697a65206b65 7920616e642061206c61726765722074 \
                 68616e20626c6f636b2d73697a652064 6174612e20546865206b6579206e6565 \
                 647320746f2062652068617368656420 6265666f7265206265696e6720757365 \
                 642062792074686520484d414320616c 676f726974686d2e",
                "9b09ffa71b942fcb27635fbcd5b0e944 bfdc63644f0713938a7f51535c3a35e2",
            ),
        ];
        for (n, (key, data, mac)) in cases.iter().enumerate() {
            let (key, data, want) = (unhex(key), unhex(data), unhex(mac));
            let got = hmac_sha256(&key, &data);
            assert_eq!(&got[..want.len()], &want[..], "test case {}", n + 1);
            let (a, b) = data.split_at(data.len() / 3);
            assert_eq!(HmacKey::new(&key).mac(&[a, b]), got, "test case {}", n + 1);
        }
    }

    /// RFC 7914, section 11: PBKDF2-HMAC-SHA-256 at c = 1 and c = 80 000.
    /// The RFC asks 64 bytes of each; the first 32 are its first block,
    /// which no length asked after it changes, and all `pbkdf2_sha256`
    /// makes (SCRAM's `SaltedPassword`).
    #[test]
    fn pbkdf2_sha256_vectors() {
        let cases: [(&[u8], &[u8], u32, &str); 2] = [
            (
                b"passwd",
                b"salt",
                1,
                "55ac046e56e3089fec1691c22544b605 f94185216dde0465e68b9d57c20dacbc \
                 49ca9cccf179b645991664b39d77ef31 7c71b845b1e30bd509112041d3a19783",
            ),
            (
                b"Password",
                b"NaCl",
                80000,
                "4ddcd8f60b98be21830cee5ef22701f9 641a4418d04c0414aeff08876b34ab56 \
                 a1d425a1225833549adb841b51c9b317 6a272bdebba1d078478f62b397f33c8d",
            ),
        ];
        for (p, s, c, dk) in cases {
            assert_eq!(pbkdf2_sha256(p, s, c)[..], unhex(dk)[..32], "c = {c}");
        }
    }

    /// Where a key meets the 64-byte block, which RFC 4231's and RFC 7914's
    /// keys and passwords never do: HMAC keys and PBKDF2 passwords of 0, 63,
    /// 64 and 65 bytes -- 64 is the padded block as it is, never hashed --
    /// and PBKDF2 salts of 60 to 63 bytes, whose INT(1) ends the inner
    /// hash's second block or crosses into its third. The vectors are
    /// Python's standard library's (`hmac_pbkdf2_vectors.txt`, the command
    /// in its header), read as lines, so each kind's count is asserted.
    #[test]
    fn hmac_and_pbkdf2_where_a_key_meets_the_block() {
        let (mut hmacs, mut pbkdf2s) = (0, 0);
        for line in include_str!("hmac_pbkdf2_vectors.txt").lines() {
            let f: Vec<&str> = line.split(' ').collect();
            match f[0] {
                "hmac" => {
                    let (key, msg) = (unhex(f[1]), unhex(f[2]));
                    let n = key.len();
                    assert_eq!(
                        hmac_sha256(&key, &msg)[..],
                        unhex(f[3])[..],
                        "a key of {n} bytes"
                    );
                    hmacs += 1;
                }
                "pbkdf2" => {
                    let (p, s, c) = (unhex(f[1]), unhex(f[2]), f[3].parse().unwrap());
                    let dk = pbkdf2_sha256(&p, &s, c);
                    let (np, ns) = (p.len(), s.len());
                    assert_eq!(
                        dk[..],
                        unhex(f[4])[..],
                        "a password of {np} bytes, a salt of {ns}"
                    );
                    pbkdf2s += 1;
                }
                _ => assert!(line.starts_with('#') || line.is_empty(), "{line}"),
            }
        }
        assert_eq!((hmacs, pbkdf2s), (4, 8));
    }

    /// RFC 8439's appendix A, a section's vectors (`rfc8439_vectors.txt`):
    /// each line's fields after its section and number.
    fn appendix(section: &str) -> Vec<Vec<&'static str>> {
        include_str!("rfc8439_vectors.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split(' ').collect::<Vec<_>>())
            .filter(|f| f[0] == section)
            .map(|f| f[2..].to_vec())
            .collect()
    }

    fn key32(hex: &str) -> [u8; 32] {
        unhex(hex).try_into().unwrap()
    }

    fn nonce12(hex: &str) -> [u8; 12] {
        unhex(hex).try_into().unwrap()
    }

    /// RFC 8439, appendix A.1, A.2 and A.4: the block function's five
    /// vectors as key streams -- the zero key at counters 0 and 1, a key's
    /// last bit, its second byte at counter 2, a nonce's last byte --
    /// encryption's three (counters 0, 1 and 42; 64 bytes, 375 and 127),
    /// and Poly1305's three one-time keys, a block at counter 0.
    #[test]
    fn chacha20_rfc8439_appendix_a() {
        let mut ran = 0;
        for f in appendix("A.1") {
            let (key, nonce, counter) = (key32(f[0]), nonce12(f[1]), f[2].parse().unwrap());
            assert_eq!(chacha20_block(&key, counter, &nonce)[..], unhex(f[3])[..]);
            let mut stream = [0u8; 64];
            chacha20_xor(&key, counter, &nonce, &mut stream);
            assert_eq!(stream[..], unhex(f[3])[..]);
            ran += 1;
        }
        for f in appendix("A.2") {
            let (key, nonce, counter) = (key32(f[0]), nonce12(f[1]), f[2].parse().unwrap());
            let (plain, cipher) = (unhex(f[3]), unhex(f[4]));
            let mut data = plain.clone();
            chacha20_xor(&key, counter, &nonce, &mut data);
            assert_eq!(data, cipher, "counter {counter}");
            chacha20_xor(&key, counter, &nonce, &mut data);
            assert_eq!(data, plain);
            ran += 1;
        }
        for f in appendix("A.4") {
            let block = chacha20_block(&key32(f[0]), 0, &nonce12(f[1]));
            assert_eq!(block[..32], unhex(f[2])[..]);
            ran += 1;
        }
        assert_eq!(ran, 5 + 3 + 3);
    }

    /// draft-irtf-cfrg-xchacha-03, 2.2.1: HChaCha20's vector -- the key
    /// 00..1f, the input 000000090000004a0000000031415927 -- and the
    /// subkey it gives, as the draft prints it. One bit of either input
    /// changed gives another.
    #[test]
    fn hchacha20_draft_irtf_cfrg_xchacha() {
        let key = key32("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        let input: [u8; 16] = unhex("000000090000004a0000000031415927")
            .try_into()
            .unwrap();
        let want = unhex("82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc");
        assert_eq!(hchacha20(&key, &input)[..], want[..]);
        let mut other = input;
        other[15] ^= 1;
        assert_ne!(hchacha20(&key, &other)[..], want[..]);
        let mut k = key;
        k[0] ^= 1;
        assert_ne!(hchacha20(&k, &input)[..], want[..]);
    }

    /// RFC 8439, appendix A.3: Poly1305's eleven vectors -- an r of zero
    /// and an s of zero, then #5 to #11, the cases 26-bit limbs get wrong:
    /// a partly reduced result not fully reduced, s overflowing 2^128, a
    /// limb of ones carrying, a result of exactly 2^130-5 and of 2^130-6,
    /// and a 5*H+L reduction of 131 bits midway and at the end.
    #[test]
    fn poly1305_rfc8439_appendix_a() {
        let mut ran = 0;
        for f in appendix("A.3") {
            let tag = poly1305(&key32(f[0]), &unhex(f[1]));
            assert_eq!(tag[..], unhex(f[2])[..], "vector {}", ran + 1);
            ran += 1;
        }
        assert_eq!(ran, 11);
    }

    /// The finalization's last carry, h0's into h1 once h4's overflow is
    /// folded back in as 5, which no vector of RFC 8439's appendix or of
    /// Wycheproof's file reaches: with it dropped, every one of them still
    /// passed. It is reached where the sum before s is added is
    /// j * 2^26 + i, i from 0 to 4, the limbs holding that plus p; such a
    /// sum comes of a key and a last block solved for each other (the
    /// block's value is v * r^-1 less the sum before it, mod p, kept where
    /// that is a block's value). Each tag, the key's s plus that sum, is a
    /// big-integer Poly1305's (RFC 8439, 2.5.1) and OpenSSL's (`openssl mac
    /// -macopt hexkey:<key> POLY1305`) alike.
    #[test]
    fn poly1305_last_carry() {
        // (key, message, tag)
        let cases: [(&str, &str, &str); 4] = [
            // The sum 2^26, of a block alone.
            (
                "5737404ef0eebea90651ee0f239c7d1f2adbc29e4a89f1c21d3da2e26bdc3a36",
                "317c2237c69888de9be932636982bfb1",
                "2adbc2a24a89f1c21d3da2e26bdc3a36",
            ),
            // 2 * 2^26 + 4, i at its most.
            (
                "b446d2290d5cd4902c495456a55e3d11ddd52e6c770d0cc8de09a6ced58802a4",
                "d789c6ed35532da4ac7c36dabf07fdc9",
                "e1d52e74770d0cc8de09a6ced58802a4",
            ),
            // 7 * 2^26 + 2, after two blocks.
            (
                "53469b3b7f02f507c953c944c97625dda87a111d909d137b345380e53ca837e5",
                "e5e405200823a033e8eacc268a7663eff78036a0a9306254bd4479863f21cbc9
                 76a14094efc7b88352ac1ba8465c1aff",
                "aa7a1139909d137b345380e53ca837e5",
            ),
            // 3 * 2^26 + 1, its last block 15 bytes.
            (
                "a9521ef07ce542c6208f4709376008a3d5f7749e1b097a44bef3f88df130acf1",
                "3e26ab07f7ce2d8f7f911ed88eb448dde85cc066af531d804ac9b2b4ff54b9",
                "d6f774aa1b097a44bef3f88df130acf1",
            ),
        ];
        for (key, msg, tag) in cases {
            let got = poly1305(&key32(key), &unhex(msg));
            assert_eq!(got[..], unhex(tag)[..], "{msg}");
        }
    }

    /// RFC 8439, appendix A.5: the AEAD opens its ciphertext into the
    /// Internet-Draft boilerplate, its one-time key on the way; sealing that
    /// text again gives the ciphertext and the tag; a tag one bit off opens
    /// nothing, the data left as it was.
    #[test]
    fn aead_rfc8439_appendix_a() {
        let mut ran = 0;
        for f in appendix("A.5") {
            let (key, nonce, aad) = (key32(f[0]), nonce12(f[1]), unhex(f[2]));
            let (otk, cipher, tag, plain) = (unhex(f[3]), unhex(f[4]), unhex(f[5]), unhex(f[6]));
            assert_eq!(chacha20_block(&key, 0, &nonce)[..32], otk[..]);
            let mut data = cipher.clone();
            assert!(open_in_place(&key, &nonce, &aad, &mut data, &tag));
            assert_eq!(data, plain);
            let mut sealed = plain.clone();
            assert_eq!(seal_in_place(&key, &nonce, &aad, &mut sealed)[..], tag[..]);
            assert_eq!(sealed, cipher);
            let mut bad = tag.clone();
            bad[15] ^= 0x80;
            let mut data = cipher.clone();
            assert!(!open_in_place(&key, &nonce, &aad, &mut data, &bad));
            assert_eq!(data, cipher);
            ran += 1;
        }
        assert_eq!(ran, 1);
    }

    /// `wipe` zeros the run it is given, every byte of it, at every
    /// offset and length -- the bytes before an aligned `u64`, the `u64`s,
    /// the bytes after -- and nothing beside it; and a run of `u32`s.
    #[test]
    fn wipe_zeros_the_run_it_is_given_and_nothing_beside() {
        for at in 0..9 {
            for len in 0..41 {
                let mut buf = [0xa5u8; 64];
                wipe(&mut buf[at..at + len]);
                for (i, b) in buf.iter().enumerate() {
                    let inside = (at..at + len).contains(&i);
                    assert_eq!(
                        *b,
                        if inside { 0 } else { 0xa5 },
                        "at {at} len {len} byte {i}"
                    );
                }
            }
        }
        let mut words = [u32::MAX; 9];
        wipe(&mut words[1..8]);
        assert_eq!(words, [u32::MAX, 0, 0, 0, 0, 0, 0, 0, u32::MAX]);
        let mut text = String::from("a token");
        text.truncate(3);
        wipe_text(&mut text);
        assert!(text.is_empty());
    }

    /// `HmacKey::new` wipes the key's block and the two padded blocks it
    /// made of it, and the digest a key longer than a block is hashed to
    /// first: each run noted as its wipe ran ([`left`]), where a wipe taken
    /// out leaves the key, or the key under a pad, in its note.
    #[test]
    fn an_hmac_keys_making_wipes_the_blocks_it_made() {
        let short = left::noted(|| drop(HmacKey::new(b"a key of a block or less")));
        assert_eq!(short.len(), 3, "the key's block and its two pads");
        let long = left::noted(|| drop(HmacKey::new(&[0x6b; BLOCK + 1])));
        assert_eq!(long.len(), 4, "the digest, the key's block, its pads");
        for (i, run) in short.iter().chain(&long).enumerate() {
            assert!(run.iter().all(|b| *b == 0), "run {i}: {run:02x?}");
        }
    }

    /// PBKDF2 wipes its last round's MAC, from which every later round
    /// follows, noted after the three runs the password's key wipes as it
    /// is made ([`left`]).
    #[test]
    fn pbkdf2_wipes_its_last_rounds_mac() {
        let noted = left::noted(|| {
            pbkdf2_sha256(b"pencil", b"a salt", 2);
        });
        assert_eq!(noted.len(), 4, "the key's three runs, then the MAC");
        assert!(noted.iter().flatten().all(|b| *b == 0), "{noted:02x?}");
    }

    /// A `Secret` shows nothing of itself, is equal to one of the same
    /// bytes alone, and reads as its text.
    #[test]
    fn a_secret_shows_nothing_and_reads_as_its_text() {
        let s = Secret::from("a token");
        assert_eq!(format!("{s:?}"), "Secret(..)");
        assert!(s == Secret::from("a token") && s == s.clone());
        assert!(s != Secret::from("a tokem") && s != Secret::from("a toke"));
        assert_eq!(s.as_str(), "a token");
        assert_eq!(&*s, "a token");
    }

    /// `ct_eq` answers as `==` does, whatever the lengths and wherever the
    /// bytes differ.
    #[test]
    fn ct_eq_matches_eq() {
        let pairs: [(&[u8], &[u8]); 7] = [
            (b"secret", b"secret"),
            (b"secret", b"secre"),
            (b"secret", b"secrez"),
            (b"secret", b"zecret"),
            (b"", b""),
            (b"", b"x"),
            (&[0x80; 64], &[0x80; 64]),
        ];
        for (a, b) in pairs {
            assert_eq!(ct_eq(a, b), a == b, "{a:?} {b:?}");
            assert_eq!(ct_eq(b, a), a == b);
        }
    }

    #[test]
    fn base64_roundtrip() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        for n in 0..40 {
            let data: Vec<u8> = (0..n).map(|i| (i * 7 + 3) as u8).collect();
            assert_eq!(b64_decode(&b64_encode(&data)).unwrap(), data);
        }
        assert!(b64_decode("!!!").is_none());
    }

    #[test]
    fn random_is_not_constant() {
        assert_ne!(system_random(16), system_random(16));
        assert_eq!(system_random(0), Some(Vec::new()));
        // Past getentropy's 256 bytes a call, and getrandom's short reads.
        let long = system_random(1000).unwrap();
        assert!(long[256..].iter().any(|&b| b != 0));
        let n = nonce(18).unwrap();
        assert!(!n.contains(',') && !n.contains('='));
        assert_ne!(id_u64(), id_u64());
    }

    /// Without the system's randomness a nonce is refused, never made of the
    /// clock; an id, which is no secret, still comes, and twice in one tick
    /// is two ids.
    #[test]
    fn no_randomness_refuses_nonces_and_names_ids() {
        without_randomness(|| {
            assert_eq!(system_random(12), None);
            assert_eq!(nonce(24), None);
            let ids: std::collections::HashSet<u64> = (0..1000).map(|_| id_u64()).collect();
            assert_eq!(ids.len(), 1000);
        });
        assert!(nonce(24).is_some());
    }

    /// Descriptors run out -- EMFILE, a busy server at its limit -- and the
    /// system's randomness is still read: getrandom and getentropy take none.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn randomness_needs_no_descriptor() {
        // Run again in a child of 64 descriptors at most, which it uses up:
        // this binary's other tests keep theirs.
        if std::env::var_os("FENNEC_NO_FDS_CHILD").is_none() {
            let me = std::env::current_exe().unwrap();
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "ulimit -Sn 64 && exec \"$0\" \"$@\""])
                .arg(me)
                .args(["--exact", "crypto::tests::randomness_needs_no_descriptor"])
                .args(["--nocapture", "--test-threads=1"])
                .env("FENNEC_NO_FDS_CHILD", "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(said.contains("descriptors gone, randomness read"), "{said}");
            return;
        }
        let mut held = Vec::new();
        while let Ok(f) = std::fs::File::open("/dev/null") {
            held.push(f);
            assert!(held.len() <= 64, "the limit of 64 descriptors was not met");
        }
        assert!(std::fs::File::open("/dev/urandom").is_err());
        let a = system_random(32).expect("the system's randomness without a descriptor");
        let b = system_random(32).unwrap();
        assert_ne!(a, b);
        assert!(nonce(24).is_some());
        drop(held);
        println!("descriptors gone, randomness read");
    }
}
