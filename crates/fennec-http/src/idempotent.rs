//! `Idempotency-Key`: a write sent again is answered as it was the first
//! time, and not made again. A `put` with no id makes a row each time it
//! runs, so a client that retries a request whose answer it never got --
//! a timeout, a dropped connection -- wrote the row twice.
//!
//! The key and the answer are kept in the same block as the write
//! (`_idempotency`), under the write lock: the write and its key land
//! together or not at all, so a crash between the two cannot leave a
//! write whose retry makes it again, and a second request with the key
//! waits for the lock and finds it -- answered once the block holding it is
//! as durable, and as sent, as the first try's answer waited for it to be
//! ([`replay`]). A key is its caller's, for a scoped token -- the issuer,
//! the subject and every claim deciding what the token may do
//! (`Scope::authority`), kept as 16 bytes of their digest ahead of the key
//! ([`key`]) -- so no caller is handed an answer another could read and it
//! cannot; the request it came with is kept as a hash,
//! and the key sent with another request is refused (422), as the IETF
//! draft has it. Kept for `idempotency_ttl`: the collection's `at` is
//! `@ttl`, so a key past its time is out of every read at once and the
//! sweeper deletes it ([`crate::sweep`]), where a purge of its own once ran
//! on the write path at most once a minute. The change stream leaves these
//! writes out.

use crate::access::Who;
use crate::http::{Request, Response};
use fennec_core::prelude::*;
use std::sync::RwLock;

/// The collection the keys are kept in, one of the server's own.
pub const KEYS: &str = fennec_core::declared::IDEMPOTENCY;

/// An answer longer than this is kept as its status and a note saying so:
/// a write's answer is a count, and a batch's reads can be long.
const KEPT_BODY: usize = 64 << 10;

/// The refusal of a key kept for another request: what a request is, and
/// what makes a retry another one in practice, a body built again with the
/// clock read again.
const OF_ANOTHER: &str =
    "this Idempotency-Key came with another request: a key is for one method, \
     path and body, to the byte, and a retry with a new time in its body is another request";

/// The refusal of a key sent with a scoped token that has no subject.
const NO_SUBJECT: &str = "an Idempotency-Key needs a token with a subject (`sub`)";

/// The refusal of a key sent with a scoped token whose `sub` is no text
/// ([`crate::access::Scope::sub_not_text`]).
const SUB_NOT_TEXT: &str = "an Idempotency-Key needs a token with a subject, and the token's \
     `sub` claim must be a string (RFC 7519): a numeric id goes in as its digits, \"42\"";

/// A key, its caller's for a scoped token, and a hash of the request.
pub struct Key {
    /// `Value::Bytes`: [`SERVER`] and the key, or [`CALLER`], the caller's
    /// digest and the key. Held as the value the statements take, so a
    /// lookup is handed it and copies nothing.
    name: Value,
    request: i64,
    /// Whether the last look for the key ([`answered`]) found no row: read
    /// by [`keep`] under the write lock that looked, every path asking
    /// [`replay`] under the lock it then keeps the key in, and believed
    /// only where the expiry it looked under is the one kept ([`ensure`]).
    absent: std::cell::Cell<bool>,
}

/// The first byte of a key the server's own token sent.
const SERVER: u8 = 0xff;

/// The first byte of a key a scoped token sent: its caller's
/// [`crate::access::AUTHORITY_LEN`] bytes follow, then the key.
const CALLER: u8 = 0xfe;

/// Whether the request is a write a replica queued, by the key it made for it:
/// `fennec-` and an id, as the page's and the native library's have since
/// 0.2.0, and no other client of ours. What its lists hold to spare is not
/// asked, at `/batch` (`api::miscounted`) or at `/query` (`api::alone`): a
/// native replica sends a text's `set` and `del` each with the text's whole
/// list, beside an `insert` of a list made of its documents
/// (`fennec_abi::sync`), so nothing in the batch may name what one is handed --
/// `insert notes {body: $1}; set lists {touched: $3} where id = $2` -- and one
/// statement with the list its app made, which 0.2.0's and 1.0.0-rc.1's own
/// library took whatever it held past the text's places. Refused, the write was
/// put back on the device and lost. Today's counts a text's list as it is
/// written (`fennec_abi::prepare`).
#[cold]
pub fn a_replicas(req: &Request) -> bool {
    let key = req.header("idempotency-key");
    key.is_some_and(|k| k.starts_with("fennec-"))
}

/// The request's key, if it has one: `None` without, a refusal for one
/// that cannot be kept.
pub fn key(req: &Request, who: &Who) -> std::result::Result<Option<Key>, Response> {
    let Some(given) = req.header("idempotency-key") else {
        return Ok(None);
    };
    // One key, as one `Authorization`: a proxy adding its own beside the
    // client's had the first kept, and the client's retry under its own
    // alone was the write made twice. Asked where there is one, so a write
    // with none pays nothing.
    let sent = |(k, _): &&(String, String)| k.eq_ignore_ascii_case("idempotency-key");
    if req.headers.iter().filter(sent).nth(1).is_some() {
        return Err(Response::error(400, "two Idempotency-Key fields"));
    }
    if given.is_empty() || given.len() > 255 {
        return Err(Response::error(400, "an Idempotency-Key is 1 to 255 bytes"));
    }
    // A key was kept as its owner, `U+001F` and the key, where one holding
    // that character, beside a subject holding it too, named another
    // subject's key -- `sub` "a\u{1f}b" with key "c" was `sub` "a" with key
    // "b\u{1f}c". A caller is of one width now, so none can; the refusal
    // stays as the docs give it.
    if given.chars().any(char::is_control) {
        return Err(Response::error(
            400,
            "an Idempotency-Key holds no control character",
        ));
    }
    // Keys are their caller's: two callers' keys never meet. A caller is
    // everything of its token that decides what it may do -- its issuer,
    // its subject, its tenants, its roles and every claim a rule reads
    // (`Scope::authority`) -- so another issuer's user of the same `sub`,
    // or the same subject's token of another team or role, keeps keys of
    // its own: found by `sub` alone, each was replayed an answer whose
    // `returning` rows were those the first token could read. A scoped
    // token with no subject has no one to keep them for -- nor one whose
    // `sub` is a number, which names none: told so, an app minting its
    // numeric ids as `"sub": 42` knows what to change.
    //
    // The caller goes in as the 16 bytes of its digest, not as text: its
    // 32 hex digits, where a subject's 5 letters had been, took a scoped
    // keyed `set`'s `_idempotency` row past the 64 bytes its record is
    // begun in, and each copy of the key into a larger block, 2 532
    // instructions a request more (`make replay-bench MODE=scoped-keyed`,
    // `sub` "bench"); in 17 bytes it is 11 more than "bench" and its
    // separator, and fewer than a subject of an identity provider's
    // length (`auth0|` and 24 hex digits) had taken. Its first
    // byte says whose a key is, and is never the first of a text, so the
    // server's keys and a caller's never meet, a caller's being of one
    // width; nor does the hash index read one as a text first
    // (`codec::key_bytes_tag`).
    let mut name = Vec::with_capacity(1 + crate::access::AUTHORITY_LEN + given.len());
    match who {
        Who::Full => name.push(SERVER),
        Who::Scoped(scope) => match scope.subject() {
            Some(_) => {
                name.push(CALLER);
                name.extend_from_slice(scope.authority());
            }
            None => {
                let why = match scope.sub_not_text() {
                    true => SUB_NOT_TEXT,
                    false => NO_SUBJECT,
                };
                return Err(Response::error(400, why));
            }
        },
    }
    name.extend_from_slice(given.as_bytes());
    Ok(Some(Key {
        name: Value::Bytes(name),
        absent: std::cell::Cell::new(false),
        request: fnv(&[
            req.method.name().as_bytes(),
            req.target.as_bytes(),
            &req.body,
        ]) as i64,
    }))
}

fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for p in parts {
        for &b in *p {
            h = (h ^ b as u64).wrapping_mul(0x100000001b3);
        }
        h = (h ^ 0xff).wrapping_mul(0x100000001b3);
    }
    h
}

/// The time a key is stamped and judged at: its database's clock
/// (`Database::now_ms`, `set_clock`'s time, else the system's), the one
/// its `@ttl` read cuts the rows by. Read from the system's while that read
/// went by the database's, on a database whose clock was moved alone --
/// `test-clock`'s jump, a simulation's -- a key was past its time for its
/// resend's look where the clock was set ahead, and the write ran again (a
/// `@unique` key's 409 for a write the server held); and its age was the
/// system's, so a key whose database's clock moved on past its time was
/// still replayed. A release's two clocks are one.
fn now_ms(db: &Database) -> i64 {
    db.now_ms().unwrap_or(0)
}

/// The statements the keys take, parsed once: parsed for each keyed
/// write, with the collection made if missing every time, they were most
/// of what a key cost.
fn stmt(which: usize) -> &'static Statement {
    const SQL: [&str; 3] = [
        "get _idempotency select request, status, body, at where key = $1",
        "del _idempotency where key = $1",
        "put _idempotency {key: $1, request: $2, status: $3, body: $4, at: $5}",
    ];
    static PARSED: std::sync::OnceLock<Vec<Statement>> = std::sync::OnceLock::new();
    &PARSED.get_or_init(|| {
        SQL.iter()
            .map(|s| fennec_ql::parse_one(s).expect("the key statements parse"))
            .collect()
    })[which]
}

const GET: usize = 0;
const DEL: usize = 1;
const PUT: usize = 2;

/// The keys' collection as `ttl_ms` keeps them, made, or made to keep them
/// so: a server started again with another `--idempotency-ttl` moves the
/// expiry (`alter field at @ttl`), and a collection from before the expiry
/// -- `at int @sorted`, whose keys a purge let go of -- or from before a
/// key was bytes ([`key`]) -- `key text`, whose keys no request names now
/// -- is made again, the keys it held a day's retries at most. True where
/// it moved the expiry of the collection there: a longer one brings back
/// rows past the old one the sweeper has not reached, which a look made
/// before the move did not see ([`keep`]).
fn ensure(db: &mut Database, ttl_ms: i64) -> fennec_core::error::Result<bool> {
    let at = db.collection(KEYS).ok().map(|c| {
        let bytes = c
            .schema
            .field("key")
            .is_some_and(|f| f.ty == DataType::Bytes);
        c.schema
            .field("at")
            .filter(|_| bytes)
            .map(|f| (f.ty == DataType::Timestamp, f.index.ttl()))
    });
    if let Some(Some((true, Some(t)))) = at {
        if t == ttl_ms.max(1) as u64 {
            return Ok(false);
        }
    }
    // Written only where the collection is made or moved: written at each
    // keyed write, it was a `format!` a write.
    let ttl = fennec_core::schema::ttl_text(ttl_ms.max(1) as u64);
    let (sql, moved) = match at {
        Some(Some((true, Some(_)))) => (
            format!("alter collection {KEYS} alter field at @ttl({ttl})"),
            true,
        ),
        made => {
            if made.is_some() {
                db.execute(&Statement::DropCollection {
                    name: KEYS.into(),
                    if_exists: true,
                })?;
            }
            let create = format!(
                "create collection {KEYS} (key bytes @hash, request int, status int, \
                 body text, at timestamp @ttl({ttl}))"
            );
            (create, false)
        }
    };
    db.execute(&fennec_ql::parse_one(&sql)?)?;
    Ok(moved)
}

/// A key's kept answer, as a request sent with the key again is handed it
/// ([`replay`]), and what it waits for first.
pub struct Replay {
    sent: Response,
    durable: Option<fennec_core::engine::Durability>,
    /// The sink's error as the durability was asked for, `sent` its 500:
    /// reported to the engine once the lock is let go
    /// ([`Database::fail`]), as a durability's failure is.
    failed: Option<fennec_core::error::Error>,
}

impl Replay {
    /// `sent`, waiting for nothing.
    fn now(sent: Response) -> Replay {
        Replay {
            sent,
            durable: None,
            failed: None,
        }
    }

    /// Whether the key came with another request, which is all it says.
    pub fn of_another(&self) -> bool {
        self.sent.status == 422
    }

    /// The answer, once what it waits for ran -- with no lock held, as a
    /// write's durability runs ([`crate::await_durable`]). A failed fsync
    /// is the answer, as it is the first try's: a 500, never the success.
    pub fn answer(self, db: &RwLock<Database>) -> Response {
        if let Some(e) = &self.failed {
            crate::storage_failed(db, e);
            return self.sent;
        }
        match crate::await_durable(db, self.durable) {
            Ok(()) => self.sent,
            Err(e) => crate::error_response(&e),
        }
    }
}

/// The answer kept for `key`, as it was sent, found under a lock the
/// caller lets go of before [`Replay::answer`]: a request with the key
/// still running holds the write lock until its block has landed.
///
/// The block's fsync, and on a primary its wait for the streams to send
/// it, run after its write lock, while the key is read from the moment
/// the block lands: answered then, a replay -- the client's retry, the
/// router's of a cut connection -- handed back a success that a power
/// loss, or a failover to a standby the block never reached, took back,
/// and the client sent it no more. So, `durable` (`--sync always`), it
/// waits as that write's answer does: for the database's durability
/// ([`Database::durability`]), everything appended -- the key's block
/// among it -- on disk and sent to every stream keeping up, `SENT_WAIT` at
/// most. An fsync that covered it already makes that one run none, and
/// one under way is waited out at the disk. Under `--sync <ms>` a first
/// try's answer waits for no fsync, and a replay for none.
///
/// After a storage error ([`Database::failure`]) a replay is the refusal
/// every write meets, a 500, under either `--sync`: the write it answers
/// may be among what the disk lost -- a failed fsync, or under `--sync
/// <ms>` a failed write of the buffer it was in -- and whether it is, no
/// one here knows. Answered the kept success, its client held as made a
/// write the next open may not have. The 422 of a key sent with another
/// request says nothing of the write and waits for nothing.
pub fn replay(db: &Database, key: &Key, ttl_ms: i64, durable: bool) -> Option<Replay> {
    let sent = answered(db, key, ttl_ms)?;
    if sent.status == 422 {
        return Some(Replay::now(sent));
    }
    if let Err(e) = db.refuse_if_failed() {
        return Some(Replay::now(crate::error_response(&e)));
    }
    if !durable {
        return Some(Replay::now(sent));
    }
    Some(match db.durability() {
        Ok(durable) => Replay {
            sent,
            durable,
            failed: None,
        },
        Err(e) => Replay {
            sent: crate::error_response(&e),
            durable: None,
            failed: Some(e),
        },
    })
}

/// The answer kept for `key`, as it was sent.
fn answered(db: &Database, key: &Key, ttl_ms: i64) -> Option<Response> {
    key.absent.set(false);
    db.collection(KEYS).ok()?;
    let fennec_core::query::Response::Rows(rs) =
        db.query(stmt(GET), std::slice::from_ref(&key.name)).ok()?
    else {
        return None;
    };
    key.absent.set(rs.rows.is_empty());
    let row = rs.rows.first()?;
    let [Value::Int(request), Value::Int(status), Value::Text(body), Value::Timestamp(at)] =
        row.values.as_slice()
    else {
        return None;
    };
    // Past its time: as if never sent. A read leaves out a key past the
    // collection's expiry already; this is for a `--idempotency-ttl`
    // shortened since, until the next keyed write moves it.
    if now_ms(db) - at >= ttl_ms {
        return None;
    }
    if *request != key.request {
        return Some(Response::error(422, OF_ANOTHER));
    }
    let mut sent =
        Response::json(*status as u16, body.clone()).header("Idempotent-Replayed", "true");
    // Where the database stands now, which holds the write: a client that
    // reads on a replica after the replayed answer waits for it there, as
    // after the first. Sent without, every SDK read a replay's `Fennec-Seq`
    // as none.
    if *status < 300 {
        sent.seq = Some(db.change_seq());
        sent.history = crate::http::history_of(db);
    }
    Some(sent)
}

/// Keeps `resp` as `key`'s answer, in the block the write is in, for
/// `ttl_ms`.
pub fn keep(
    db: &mut Database,
    key: &Key,
    resp: &Response,
    ttl_ms: i64,
) -> fennec_core::error::Result<()> {
    let fresh = db.collection(KEYS).is_err();
    let moved = ensure(db, ttl_ms)?;
    let body = match resp.body.len() <= KEPT_BODY {
        true => String::from_utf8_lossy(&resp.body).into_owned(),
        false => format!(
            "{{\"idempotent\":\"the first answer was {} bytes, more than is kept\"}}",
            resp.body.len()
        ),
    };
    let row = [
        key.name.clone(),
        Value::Int(key.request),
        Value::Int(resp.status as i64),
        Value::Text(body),
        Value::Timestamp(now_ms(db)),
    ];
    // A key sent again after its time is a new request: the row of the
    // first, if a read still finds it, is written over; one past the
    // expiry is the sweeper's. One the look under this lock found no row
    // for has none to write over: its `del`, run at every keyed write,
    // was a lookup and a statement a write for nothing -- the work that
    // pays for a caller's 16 bytes in the key ([`key`]). Unless the
    // expiry moved since that look: a server started again with a longer
    // `--idempotency-ttl` brings back, at its first keyed write, the rows
    // past the old one the sweeper has not reached, and without the `del`
    // a key brought back so was two live rows, the older answering the
    // retries -- its answer, or a 422 for the write that landed.
    if !fresh && (moved || !key.absent.get()) {
        db.execute_with(stmt(DEL), &row[..1])?;
    }
    db.execute_with(stmt(PUT), &row)?;
    Ok(())
}
