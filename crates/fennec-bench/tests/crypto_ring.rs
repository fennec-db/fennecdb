//! fennecdb's cryptography, written by hand (`fennec_http::crypto`), held
//! to ring's -- an implementation of its own, the one fennec-tls's TLS runs
//! on -- over seeded random inputs, both ways: each side computes or
//! checks what the other made, and a value changed is refused by both.
//! SHA-256 (whole and in parts), HMAC-SHA-256, PBKDF2-HMAC-SHA-256 (one
//! block, as SCRAM takes it), HKDF (Expand's first block, as a sealed
//! file's key is made, and after Extract), ChaCha20-Poly1305's seal and
//! open, RS256's RSASSA-PKCS1-v1_5 SHA-256 verification from 2048 to 8192
//! bits and ES256's ECDSA P-256 SHA-256 verification of a fixed-size
//! signature. HChaCha20 stays on its draft's vector (crypto.rs's tests):
//! ring does not expose it. The RFC and Wycheproof vectors hold each
//! primitive to known answers; this holds it to another implementation at
//! inputs no list of vectors names -- every length around a block's, keys
//! longer than a block, a signature's bit flipped anywhere.
//!
//! Here, in the bench crate, which may name any crate
//! (`tools/deps_check.py`), and not in fennec-tls, which takes ring
//! already: fennec-tls's tests reaching fennec-http, which takes fennec-tls
//! behind its `tls` feature, would build fennec-tls twice for its own unit
//! tests wherever the workspace turns that feature on. No crate under the
//! zero-dependency rule takes ring by it: fennec-bench is no dependency of
//! any. CI's clippy job runs it beside `joins_sqlite`, which `make test`
//! leaves out with the rest of the bench crate.
//!
//! Each family draws its inputs from a SplitMix64 seeded with
//! `FENNEC_RING_SEED` (default [`SEED`]) and the family's own number, and
//! runs its count of cases times `FENNEC_RING_SCALE` (default 1): 14.6 s
//! of a core in a debug build on an M1, 6.3 s of the clock beside each
//! other, most of it RS256 and ES256 in fennecdb's unoptimized code.
//!
//!     cargo test -p fennec-bench --test crypto_ring
//!     FENNEC_RING_SCALE=50 FENNEC_RING_SEED=7 cargo test --release -p fennec-bench --test crypto_ring
//!
//! ring's randomness is its own: an ECDSA signature's nonce and the keys
//! it makes are the system's (its fixed-randomness helpers are deprecated
//! and hidden), so a failure names its case whole -- key, message and
//! signature in hexadecimal -- rather than leaning on the seed alone. RSA
//! signing is deterministic. ring makes no RSA key and signs with one of
//! 2048 to 4096 bits and an exponent from 65537 alone, so the keys are
//! OpenSSL's (`crypto_ring/rsa.mjs`): those ring signs with as the test
//! runs, and longer ones and small exponents whose signatures OpenSSL
//! made. Every exponent is one ring takes, 3 to 2^33 - 1; fennecdb takes
//! one of up to 64 bits, which ring refuses -- held apart below.

use fennec_http::crypto::{
    ct_eq, hmac_sha256, open_in_place, pbkdf2_sha256, seal_in_place, sha256, HmacKey, P256Key,
    RsaKey, Sha256,
};
use ring::signature::KeyPair;
use ring::{aead, digest, hkdf, hmac, pbkdf2, rand, signature};
use std::num::NonZeroU32;

/// The seed every family starts from, but for `FENNEC_RING_SEED`.
const SEED: u64 = 0x2026_1219_f3cc_0001;

fn seed(family: u64) -> Rng {
    let s = std::env::var("FENNEC_RING_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(SEED);
    Rng(s ^ family.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// `n` times `FENNEC_RING_SCALE`.
fn cases(n: usize) -> usize {
    let scale: usize = std::env::var("FENNEC_RING_SCALE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    n * scale.max(1)
}

/// SplitMix64: a seed's stream, the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }

    /// Bytes of a length [`Self::len`] draws.
    fn some(&mut self, most: usize) -> Vec<u8> {
        let n = self.len(most);
        self.bytes(n)
    }

    /// A length up to `most`: half the time one at a block's edge -- a
    /// SHA-256 block's 64 bytes, its padding's 55 and 56, Poly1305's 16 --
    /// and the other half any.
    fn len(&mut self, most: usize) -> usize {
        const EDGES: [usize; 16] = [
            0, 1, 15, 16, 17, 31, 32, 55, 56, 57, 63, 64, 65, 119, 128, 129,
        ];
        let n = match self.next() & 1 {
            0 => EDGES[self.below(EDGES.len())] + 64 * self.below(3),
            _ => self.below(most + 1),
        };
        n.min(most)
    }

    /// `bytes` with one bit flipped, at a place drawn.
    fn flipped(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        let at = self.below(out.len() * 8);
        out[at / 8] ^= 1 << (at % 8);
        out
    }

    /// `bytes` split into parts at places drawn, as a caller hands them in.
    fn parts<'a>(&mut self, bytes: &'a [u8]) -> Vec<&'a [u8]> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() && out.len() < 6 {
            let at = self.below(rest.len() + 1);
            let (a, b) = rest.split_at(at);
            out.push(a);
            rest = b;
        }
        out.push(rest);
        out
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[test]
fn sha256_as_ring_hashes_it() {
    let mut r = seed(1);
    let n = cases(20_000);
    for _ in 0..n {
        let len = match r.below(20) {
            0 => r.below(20_000),
            _ => r.len(300),
        };
        let data = r.bytes(len);
        let theirs = digest::digest(&digest::SHA256, &data);
        assert_eq!(sha256(&data)[..], *theirs.as_ref(), "{}", hex(&data));
        let mut h = Sha256::new();
        for p in r.parts(&data) {
            h.update(p);
        }
        assert_eq!(h.finish()[..], *theirs.as_ref(), "in parts: {}", hex(&data));
    }
}

#[test]
fn hmac_as_ring_signs_and_checks_it() {
    let mut r = seed(2);
    let n = cases(10_000);
    let mut refused = 0;
    for _ in 0..n {
        let key = r.some(200);
        let msg = r.some(300);
        let theirs = hmac::Key::new(hmac::HMAC_SHA256, &key);
        let tag = hmac::sign(&theirs, &msg);
        let case = || format!("key {} message {}", hex(&key), hex(&msg));
        let ours = hmac_sha256(&key, &msg);
        assert_eq!(ours[..], *tag.as_ref(), "{}", case());
        assert_eq!(
            HmacKey::new(&key).mac(&r.parts(&msg))[..],
            ours[..],
            "in parts: {}",
            case()
        );
        // Both ways: ring checks our tag, and each refuses it changed.
        assert!(hmac::verify(&theirs, &msg, &ours).is_ok(), "{}", case());
        let bad = r.flipped(&ours);
        let short = &ours[..r.below(32)];
        for t in [&bad[..], short] {
            assert!(hmac::verify(&theirs, &msg, t).is_err(), "{}", case());
            assert!(!ct_eq(&HmacKey::new(&key).mac(&[&msg]), t), "{}", case());
            refused += 1;
        }
    }
    assert_eq!(refused, 2 * n);
}

#[test]
fn pbkdf2_as_ring_derives_it() {
    let mut r = seed(3);
    let n = cases(600);
    for _ in 0..n {
        let password = r.some(80);
        let salt = r.some(40);
        let iters = match r.below(10) {
            0 => 1_000 + r.below(1_000),
            _ => 1 + r.below(64),
        } as u32;
        let case = || {
            format!(
                "password {} salt {} iterations {iters}",
                hex(&password),
                hex(&salt)
            )
        };
        let mut theirs = [0u8; 32];
        let it = NonZeroU32::new(iters).unwrap();
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            it,
            &salt,
            &password,
            &mut theirs,
        );
        let ours = pbkdf2_sha256(&password, &salt, iters);
        assert_eq!(ours, theirs, "{}", case());
        let alg = pbkdf2::PBKDF2_HMAC_SHA256;
        assert!(
            pbkdf2::verify(alg, it, &salt, &password, &ours).is_ok(),
            "{}",
            case()
        );
        let bad = r.flipped(&ours);
        assert!(
            pbkdf2::verify(alg, it, &salt, &password, &bad).is_err(),
            "{}",
            case()
        );
        assert!(!ct_eq(&ours, &bad));
    }
}

/// HKDF's output of `len` bytes, as ring's `expand` asks for it.
struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

#[test]
fn hkdf_as_ring_expands_it() {
    let mut r = seed(4);
    let n = cases(10_000);
    for _ in 0..n {
        // Expand's first block, as a sealed file's key is made
        // (`seal::FILE_KEYS`): T(1) = HMAC(PRK, info || 0x01).
        let prk = match r.below(4) {
            0 => r.some(100),
            _ => r.bytes(32),
        };
        let info = r.some(120);
        let case = || format!("prk {} info {}", hex(&prk), hex(&info));
        let ours = HmacKey::new(&prk).mac(&[&info, &[1]]);
        let mut theirs = [0u8; 32];
        let parts = r.parts(&info);
        hkdf::Prk::new_less_safe(hkdf::HKDF_SHA256, &prk)
            .expand(&parts, Len(32))
            .unwrap()
            .fill(&mut theirs)
            .unwrap();
        assert_eq!(ours, theirs, "{}", case());
        // After Extract: PRK = HMAC(salt, IKM).
        let salt = r.some(100);
        let ikm = r.some(100);
        let prk = hmac_sha256(&salt, &ikm);
        let ours = HmacKey::new(&prk).mac(&[&info, &[1]]);
        hkdf::Salt::new(hkdf::HKDF_SHA256, &salt)
            .extract(&ikm)
            .expand(&[&info[..]], Len(32))
            .unwrap()
            .fill(&mut theirs)
            .unwrap();
        assert_eq!(
            ours,
            theirs,
            "salt {} ikm {} info {}",
            hex(&salt),
            hex(&ikm),
            hex(&info)
        );
    }
}

#[test]
fn chacha20_poly1305_as_ring_seals_and_opens_it() {
    let mut r = seed(5);
    let n = cases(8_000);
    let mut refused = 0;
    for _ in 0..n {
        let key: [u8; 32] = r.bytes(32).try_into().unwrap();
        let nonce: [u8; 12] = r.bytes(12).try_into().unwrap();
        let aad = r.some(100);
        let len = match r.below(10) {
            0 => r.below(5_000),
            _ => r.len(300),
        };
        let plain = r.bytes(len);
        let case = || {
            format!(
                "key {} nonce {} aad {} plain {}",
                hex(&key),
                hex(&nonce),
                hex(&aad),
                hex(&plain)
            )
        };
        let theirs =
            aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &key).unwrap());
        let n12 = || aead::Nonce::assume_unique_for_key(nonce);
        let mut ct = plain.clone();
        let tag = seal_in_place(&key, &nonce, &aad, &mut ct);
        let mut their_ct = plain.clone();
        let their_tag = theirs
            .seal_in_place_separate_tag(n12(), aead::Aad::from(&aad), &mut their_ct)
            .unwrap();
        assert_eq!(
            (&ct, &tag[..]),
            (&their_ct, their_tag.as_ref()),
            "{}",
            case()
        );
        // Both ways: each opens what the other sealed.
        let mut sealed = [&ct[..], &tag].concat();
        let opened = theirs
            .open_in_place(n12(), aead::Aad::from(&aad), &mut sealed)
            .unwrap();
        assert_eq!(opened, &plain[..], "{}", case());
        let mut mine = their_ct.clone();
        assert!(
            open_in_place(&key, &nonce, &aad, &mut mine, their_tag.as_ref()),
            "{}",
            case()
        );
        assert_eq!(mine, plain, "{}", case());
        // Changed -- the tag, the ciphertext, the nonce, the aad or the key
        // -- each refuses it, and ours leaves the bytes as they were.
        let which = r.below(5);
        let (mut k2, mut n2, mut a2, mut c2, mut t2) =
            (key, nonce, aad.clone(), ct.clone(), tag.to_vec());
        match which {
            0 => t2 = r.flipped(&tag),
            1 if !ct.is_empty() => c2 = r.flipped(&ct),
            2 => n2 = r.flipped(&nonce).try_into().unwrap(),
            3 if !aad.is_empty() => a2 = r.flipped(&aad),
            _ => k2 = r.flipped(&key).try_into().unwrap(),
        }
        let before = c2.clone();
        assert!(
            !open_in_place(&k2, &n2, &a2, &mut c2, &t2),
            "{which}: {}",
            case()
        );
        assert_eq!(c2, before, "{}", case());
        let k2 =
            aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &k2).unwrap());
        let mut sealed = [&before[..], &t2].concat();
        assert!(
            k2.open_in_place(
                aead::Nonce::assume_unique_for_key(n2),
                aead::Aad::from(&a2),
                &mut sealed
            )
            .is_err(),
            "{which}: {}",
            case()
        );
        refused += 1;
    }
    assert_eq!(refused, n);
}

/// `a + b`, big-endian and as long as `a`, or `None` past that length.
fn plus(a: &[u8], b: &[u8]) -> Option<Vec<u8>> {
    let mut out = a.to_vec();
    let mut carry = 0u16;
    for i in 0..a.len().max(b.len()) {
        let j = b.len() as isize - 1 - i as isize;
        let y = if j >= 0 { b[j as usize] as u16 } else { 0 };
        if i >= a.len() {
            if y + carry != 0 {
                return None;
            }
            continue;
        }
        let at = a.len() - 1 - i;
        let d = a[at] as u16 + y + carry;
        out[at] = d as u8;
        carry = d >> 8;
    }
    (carry == 0).then_some(out)
}

/// `a - b`, big-endian and as long as `a`, `a >= b`.
fn minus(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = a.to_vec();
    let mut borrow = 0i16;
    for i in 0..a.len() {
        let j = b.len() as isize - 1 - i as isize;
        let y = if j >= 0 { b[j as usize] as i16 } else { 0 };
        let at = a.len() - 1 - i;
        let mut d = a[at] as i16 - y - borrow;
        borrow = 0;
        if d < 0 {
            d += 256;
            borrow = 1;
        }
        out[at] = d as u8;
    }
    assert_eq!(borrow, 0);
    out
}

/// A key's `n` and `e` and a signature of `msg` it verifies.
struct Signed {
    bits: usize,
    n: Vec<u8>,
    e: Vec<u8>,
    msg: Vec<u8>,
    sig: Vec<u8>,
}

/// Whether each side takes `sig` of `msg` under `(n, e)`, `key` being
/// fennecdb's of them: one refused at its making takes nothing, as a JWKS
/// file's key it refuses is none.
fn rsa_both(key: Option<&RsaKey>, n: &[u8], e: &[u8], msg: &[u8], sig: &[u8]) -> (bool, bool) {
    let ours = key.is_some_and(|k| k.verify_sha256(msg, sig));
    let theirs = signature::RsaPublicKeyComponents { n, e }
        .verify(&signature::RSA_PKCS1_2048_8192_SHA256, msg, sig)
        .is_ok();
    (ours, theirs)
}

#[test]
fn rs256_as_ring_verifies_it() {
    let mut r = seed(6);
    let rng = rand::SystemRandom::new();
    let text = include_str!("crypto_ring/rsa.txt");
    let mut good: Vec<Signed> = Vec::new();
    let mut lines = text.lines().peekable();
    let per_key = cases(16);
    let mut keys = 0;
    while let Some(line) = lines.next() {
        let w: Vec<&str> = line.split(' ').collect();
        let bits: usize = w[1].parse().unwrap();
        match w[0] {
            "pkcs8" => {
                let kp = signature::RsaKeyPair::from_pkcs8(&unhex(w[3])).unwrap();
                let pk = signature::RsaPublicKeyComponents::<Vec<u8>>::from(kp.public());
                for _ in 0..per_key {
                    let msg = r.some(200);
                    let mut sig = vec![0; kp.public().modulus_len()];
                    kp.sign(&signature::RSA_PKCS1_SHA256, &rng, &msg, &mut sig)
                        .unwrap();
                    good.push(Signed {
                        bits,
                        n: pk.n.clone(),
                        e: pk.e.clone(),
                        msg,
                        sig,
                    });
                }
            }
            _ => {
                let n = unhex(w[3]);
                let e: u64 = w[2].parse().unwrap();
                let e = e.to_be_bytes();
                let e = e[e.iter().position(|&b| b != 0).unwrap()..].to_vec();
                while let Some(s) = lines.next_if(|l| l.starts_with("sig ")) {
                    let s: Vec<&str> = s.split(' ').collect();
                    let (msg, sig) = (unhex(s[1]), unhex(s[2]));
                    good.push(Signed {
                        bits,
                        n: n.clone(),
                        e: e.clone(),
                        msg,
                        sig,
                    });
                }
            }
        }
        keys += 1;
    }
    assert_eq!(keys, 14);
    let (mut checked, mut past_n) = (0, 0);
    for (i, s) in good.iter().enumerate() {
        let case = |what: &str, sig: &[u8]| {
            format!(
                "{} bits, {what}: n {} e {} message {} signature {}",
                s.bits,
                hex(&s.n),
                hex(&s.e),
                hex(&s.msg),
                hex(sig)
            )
        };
        // Made once a key, as a JWKS file's are: its `R^2 mod n` is 16 384
        // doublings at 8192 bits.
        let key = RsaKey::new(&s.n, &s.e);
        let both = |msg: &[u8], sig: &[u8]| rsa_both(key.as_ref(), &s.n, &s.e, msg, sig);
        assert_eq!(
            both(&s.msg, &s.sig),
            (true, true),
            "{}",
            case("signed", &s.sig)
        );
        let other = (good.iter().cycle().skip(i + 1).take(good.len()))
            .find(|o| o.n != s.n && o.sig.len() == s.sig.len());
        let mut changed: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
            ("a bit of the signature", s.msg.clone(), r.flipped(&s.sig)),
            (
                "a bit of the message",
                r.flipped(&[&s.msg[..], b"!"].concat()),
                s.sig.clone(),
            ),
            ("n - s", s.msg.clone(), minus(&s.n, &s.sig)),
            (
                "its last byte cut",
                s.msg.clone(),
                s.sig[..s.sig.len() - 1].to_vec(),
            ),
            ("its first byte cut", s.msg.clone(), s.sig[1..].to_vec()),
            (
                "a zero before it",
                s.msg.clone(),
                [&[0][..], &s.sig].concat(),
            ),
            ("0", s.msg.clone(), vec![0; s.sig.len()]),
            ("1", s.msg.clone(), minus(&s.n, &minus(&s.n, &[1]))),
            ("n - 1", s.msg.clone(), minus(&s.n, &[1])),
            ("n", s.msg.clone(), s.n.clone()),
            ("random bytes", s.msg.clone(), r.bytes(s.sig.len())),
        ];
        if let Some(o) = other {
            changed.push(("another key's signature", s.msg.clone(), o.sig.clone()));
        }
        // `s + n`, where it fits the modulus's length: the same signature
        // modulo n, which RSASSA-PKCS1-v1_5 refuses as at least n (RFC 8017
        // section 5.2.2), ring as fennecdb.
        if let Some(sig) = plus(&s.sig, &s.n) {
            changed.push(("s + n", s.msg.clone(), sig));
            past_n += 1;
        }
        for (what, msg, sig) in changed {
            let (ours, theirs) = both(&msg, &sig);
            assert_eq!(ours, theirs, "{}", case(what, &sig));
            assert!(!ours, "{}", case(what, &sig));
            checked += 1;
        }
    }
    assert_eq!(good.len(), 5 * per_key + 45);
    assert!(checked >= 11 * good.len());
    // OpenSSL's signatures alone, the same at every seed, give 16 whose
    // `s + n` fits.
    assert!(past_n >= 16, "{past_n} signatures plus n fitting");

    // An exponent past ring's 33 bits: fennecdb takes one of up to 64
    // (RFC 7518 bounds it not), ring refuses the key -- the one place the
    // two answer apart, by design, so no signature is compared there.
    let s = &good[0];
    for e in [(1u64 << 33) + 1, u64::MAX] {
        let e = e.to_be_bytes();
        assert!(RsaKey::new(&s.n, &e).is_some());
        let theirs = signature::RsaPublicKeyComponents {
            n: &s.n[..],
            e: &e[..],
        }
        .verify(&signature::RSA_PKCS1_2048_8192_SHA256, &s.msg, &s.sig);
        assert!(theirs.is_err());
    }
    assert!(
        RsaKey::new(&s.n, &[1; 9]).is_none(),
        "65 bits and more: refused"
    );
}

/// P-256's order, big-endian.
const P256_N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

/// A signature changed: how, and the key, the message and the signature.
type Changed = (&'static str, Vec<u8>, Vec<u8>, Vec<u8>);

/// Whether each side takes `sig` of `msg` under the uncompressed point
/// `public` (`04 || x || y`): fennecdb's key refused at its making takes
/// nothing.
fn es_both(public: &[u8], msg: &[u8], sig: &[u8]) -> (bool, bool) {
    let ours = (public.len() == 65)
        .then(|| P256Key::new(&public[1..33], &public[33..]))
        .flatten()
        .is_some_and(|k| k.verify_sha256(msg, sig));
    let theirs = signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, public)
        .verify(msg, sig)
        .is_ok();
    (ours, theirs)
}

#[test]
fn es256_as_ring_verifies_it() {
    let mut r = seed(7);
    let rng = rand::SystemRandom::new();
    let alg = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
    let pairs: Vec<signature::EcdsaKeyPair> = (0..cases(16))
        .map(|_| {
            let pkcs8 = signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
            signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap()
        })
        .collect();
    let (mut taken, mut refused) = (0, 0);
    for i in 0..cases(256) {
        let kp = &pairs[i % pairs.len()];
        let public = kp.public_key().as_ref().to_vec();
        let msg = r.some(200);
        let sig = kp.sign(&rng, &msg).unwrap().as_ref().to_vec();
        let case = |what: &str, p: &[u8], s: &[u8]| {
            format!(
                "{what}: key {} message {} signature {}",
                hex(p),
                hex(&msg),
                hex(s)
            )
        };
        assert_eq!(
            es_both(&public, &msg, &sig),
            (true, true),
            "{}",
            case("signed", &public, &sig)
        );
        // `(r, n - s)` verifies as `(r, s)` does on both sides: JWS asks
        // for no low S (security.md's open question 4).
        let high = [&sig[..32], &minus(&P256_N, &sig[32..])].concat();
        assert_eq!(
            es_both(&public, &msg, &high),
            (true, true),
            "{}",
            case("n - s", &public, &high)
        );
        taken += 2;
        let other = &pairs[(i + 1) % pairs.len()];
        let changed: Vec<Changed> = vec![
            (
                "a bit of r",
                public.clone(),
                msg.clone(),
                [&r.flipped(&sig[..32])[..], &sig[32..]].concat(),
            ),
            (
                "a bit of s",
                public.clone(),
                msg.clone(),
                [&sig[..32], &r.flipped(&sig[32..])[..]].concat(),
            ),
            (
                "a bit of the message",
                public.clone(),
                r.flipped(&[&msg[..], b"!"].concat()),
                sig.clone(),
            ),
            (
                "n - r",
                public.clone(),
                msg.clone(),
                [&minus(&P256_N, &sig[..32])[..], &sig[32..]].concat(),
            ),
            (
                "r = 0",
                public.clone(),
                msg.clone(),
                [&[0; 32][..], &sig[32..]].concat(),
            ),
            (
                "s = 0",
                public.clone(),
                msg.clone(),
                [&sig[..32], &[0; 32][..]].concat(),
            ),
            (
                "r = n",
                public.clone(),
                msg.clone(),
                [&P256_N[..], &sig[32..]].concat(),
            ),
            (
                "s = n",
                public.clone(),
                msg.clone(),
                [&sig[..32], &P256_N[..]].concat(),
            ),
            ("63 bytes", public.clone(), msg.clone(), sig[..63].to_vec()),
            (
                "65 bytes",
                public.clone(),
                msg.clone(),
                [&sig[..], &[0]].concat(),
            ),
            ("random bytes", public.clone(), msg.clone(), r.bytes(64)),
            (
                "another key",
                other.public_key().as_ref().to_vec(),
                msg.clone(),
                sig.clone(),
            ),
            (
                "a bit of the key",
                [&public[..1], &r.flipped(&public[1..])[..]].concat(),
                msg.clone(),
                sig.clone(),
            ),
        ];
        for (what, p, m, s) in changed {
            let (ours, theirs) = es_both(&p, &m, &s);
            assert_eq!(ours, theirs, "{}", case(what, &p, &s));
            assert!(!ours, "{}", case(what, &p, &s));
            refused += 1;
        }
    }
    assert_eq!((taken, refused), (2 * cases(256), 13 * cases(256)));
}
