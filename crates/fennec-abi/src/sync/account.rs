//! Whose a replica is: the account of the first token it holds, kept in
//! `_sync_account` beside its cursors and its queue, and a token of another
//! refused -- at the start, before anything is written or sent, and handed
//! over, where it is taken no more than one never given. A replica kept
//! through a sign-out for its unsent writes' sake would otherwise send them
//! under the next account's token, and show that account the rows the first
//! one's rules let it hold (docs/design/native-and-sync.md#one-account).
//!
//! A token is read as the server tells its kinds apart: a JWT where it has
//! three parts and the middle one is a JSON object, its account its `iss`
//! and `sub` read unverified -- the server verifies, this only tells two
//! accounts apart, and a token refreshed is the same account's whatever its
//! `exp` -- and any other the server's own token (`--token`), which the
//! server holds to one authority whatever its text (`Who::Full`, and one
//! caller's `Idempotency-Key`s): a digest of it would refuse a replica its
//! own server's token once rotated.

use fennec_core::json;
use fennec_core::prelude::Value;

/// The account of every token that is no JWT: the server's own.
pub const SERVER: &str = "server";

/// The refusal of a token of another account than the replica's, in the
/// words both runners use (`web/fennec.js`'s `FOREIGN`).
pub const FOREIGN: &str = "a token of another account than the replica's is refused: a replica is \
     one account's, and sends its writes and opens its streams under no other's; close it and \
     open that account's own replica (another file or persist key)";

/// The account `token` names, `None` for no token at all: a JWT's `iss`
/// and `sub` as a digest (`jwt:` and 16 hex digits), any other token
/// [`SERVER`].
pub fn of(token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let Some(claims) = claims(token) else {
        return Some(SERVER.to_string());
    };
    let named = |name: &str| {
        crate::sync::shape::member(&claims, name)
            .map(json::to_string)
            .unwrap_or_else(|| "null".into())
    };
    let text = format!("[{},{}]", named("iss"), named("sub"));
    Some(format!("jwt:{:016x}", fnv(text.as_bytes())))
}

/// A JWT's claims: its middle part, a JSON object; `None` for any token
/// that is not three parts with one there.
fn claims(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let (_, body, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let bytes = base64url(body)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    match json::parse_json(text) {
        Ok(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

/// RFC 4648's base64url, with or without its padding; `None` for any
/// other byte, or a length no encoding has.
fn base64url(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 2);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        // Never past 6 + 6 bits held: a byte is let out at each 8.
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// FNV-1a over 64 bits, as `web/fennec.js`'s `digestOf`: an account's
/// digest tells two apart, and is no secret -- the claims are the page's
/// and the app's to read.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `{}`, the claims, and `sig`, each base64url as a JWT has them.
    fn jwt(claims: &str) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let enc = |b: &[u8]| {
            let mut s = String::new();
            for c in b.chunks(3) {
                let n = c.iter().fold(0u32, |n, &x| n << 8 | u32::from(x)) << (8 * (3 - c.len()));
                for i in 0..=c.len() {
                    s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                }
            }
            s
        };
        format!("{}.{}.{}", enc(b"{}"), enc(claims.as_bytes()), enc(b"sig"))
    }

    #[test]
    fn a_jwt_is_its_issuer_and_subject_whatever_else_it_claims() {
        let alice = of(&jwt(r#"{"sub":"alice","exp":1}"#)).unwrap();
        assert!(alice.starts_with("jwt:") && alice.len() == 20, "{alice}");
        assert_eq!(
            of(&jwt(r#"{"exp":2,"sub":"alice","role":"x"}"#)),
            Some(alice.clone())
        );
        assert_ne!(of(&jwt(r#"{"sub":"bob","exp":1}"#)), Some(alice.clone()));
        assert_ne!(
            of(&jwt(r#"{"iss":"https://a.test/","sub":"alice"}"#)),
            Some(alice.clone())
        );
        // A subject that is a number is another than its digits as text.
        assert_ne!(of(&jwt(r#"{"sub":42}"#)), of(&jwt(r#"{"sub":"42"}"#)));
        // The scenario file's tokens, which the page reads the same.
        assert_eq!(
            of("e30.eyJzdWIiOiJhbGljZSIsImV4cCI6MX0.c2ln"),
            Some(alice.clone())
        );
        assert_eq!(of("e30.eyJzdWIiOiJhbGljZSIsImV4cCI6Mn0.c2ln"), Some(alice));
    }

    #[test]
    fn any_other_token_is_the_servers_own_and_none_names_none() {
        assert_eq!(of(""), None);
        for t in [
            "t0",
            "root",
            "a.b",
            "a.b.c.d",
            "e30.e30",
            // Three parts whose middle is no JSON object: a list, a text,
            // bytes no base64url has, a length none has, no UTF-8.
            "e30.W10.c2ln",
            "e30.ImEi.c2ln",
            "e30.e3*9.c2ln",
            "e30.e.c2ln",
            "e30./w.c2ln",
            "..",
        ] {
            assert_eq!(of(t).as_deref(), Some(SERVER), "{t}");
        }
    }

    #[test]
    fn base64url_reads_every_length_padded_or_not() {
        assert_eq!(base64url("").unwrap(), b"");
        assert_eq!(base64url("YQ").unwrap(), b"a");
        assert_eq!(base64url("YQ==").unwrap(), b"a");
        assert_eq!(base64url("YWI").unwrap(), b"ab");
        assert_eq!(base64url("YWJj").unwrap(), b"abc");
        assert_eq!(base64url("-_-_").unwrap(), [0xfb, 0xff, 0xbf]);
        assert_eq!(base64url("Y"), None);
        assert_eq!(base64url("YW+j"), None);
    }

    /// FNV-1a's published values (draft-eastlake-fnv), and the page's.
    #[test]
    fn fnv_is_fnv_1a() {
        assert_eq!(fnv(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
