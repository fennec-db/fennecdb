//! What a database holds, summed (`fennec_core::engine::Digest`): a
//! file's server's at `GET /_digest` under its token, a node's tenant's at
//! `GET /_admin/tenants/<t>/digest` under the admin's ([`crate::admin`]),
//! a replica's its own at its own change.
//!
//! ```text
//! {"version": 1, "lineage": "<8 hex>" | null, "seq": <change>,
//!  "collections": {"<name>": {"rows": <n>, "digest": "<16 hex>"}, ...}}
//! ```
//!
//! Two copies at one change of one lineage holding the same rows answer
//! the same collections alike; a router compares a move's two copies so
//! before its flip (`fennec-shard`'s `Router::compared`). `version` names
//! how a row is hashed: a later one hashing otherwise moves it, and
//! answers of two versions are not compared. Asked of a pin -- the id
//! indexes copied under the read lock, every document read with no lock
//! held -- so a writer waits for the pin alone, never the walk; not in
//! `/_admin/stats`, which is scraped often: the walk reads every document.
//!
//! A replica comparing itself with its primary asks it at
//! `/_replication/digest` with the replication token ([`kept_answer`]): the
//! change named before the walk, the last one made kept by history, change
//! and compacts, and one walk at a time.

use crate::http::{history_of, push_history, push_number, Fork, Method, Request, Response};
use fennec_core::engine::Pinned;
use fennec_core::prelude::Database;
use std::fmt::Write;
use std::io::Write as _;
use std::sync::{Arc, Mutex, RwLock};

/// How a row is hashed, which a router reads before it compares two
/// answers: moved by any change of what `Database::digest` sums.
pub const VERSION: u32 = 1;

/// `GET /_digest` on a file's server, `None` for any other path; `allowed`
/// the caller's verdict on the request's token, asked only of this path.
pub(crate) fn served(
    req: &Request,
    db: &RwLock<Database>,
    allowed: impl FnOnce() -> bool,
) -> Option<Response> {
    if req.segments() == ["_digest"] {
        return Some(match (allowed(), req.method) {
            (false, _) => Response::error(401, "invalid or missing token")
                .header("WWW-Authenticate", "Bearer"),
            (true, Method::Get) => match json(db) {
                Ok(body) => Response::json(200, body),
                Err((status, why)) => Response::error(status, &why),
            },
            (true, _) => Response::error(405, "GET"),
        });
    }
    None
}

/// The digest of `db` as JSON: pinned under the read lock, walked with no
/// lock held. A document that does not read is the error's status and
/// words (`api::status_of`). Public, hidden, for a simulation, which
/// answers its copy's comparison (`compare::once`) with it.
#[doc(hidden)]
pub fn json(db: &RwLock<Database>) -> Result<String, (u16, String)> {
    let (pin, lineage) = {
        let db = db.read().unwrap_or_else(|e| e.into_inner());
        (
            db.pin_digest(),
            crate::replication::lineage_of(db.history()),
        )
    };
    walked(&pin, lineage)
}

/// Where a digest is made: the history, the change and the compacts since
/// the open. A compact moves no change, and one that dropped a row is what
/// a replica's comparison is there to find: kept by history and change
/// alone, a quiet primary answered what it held before it, every ask.
type Where = (u64, u64, u64);

/// A digest made, by where it was made.
type Made = (Where, Arc<str>);

/// `GET /_replication/digest`: [`Kept::json`] of `db` to a replica, the
/// connection taken over -- the head, naming the change (`Fennec-Seq`) and
/// its history, sent before the walk, the body after it, ended by the
/// connection's end. Named after the walk, the change was one a replica
/// whose lag was shorter than the walk stood past already: a million rows
/// taking 10 writes a second, compared once in 14 asks.
pub(crate) fn kept_answer(out: &mut &crate::conn::Conn, db: &RwLock<Database>, kept: &Kept) {
    let made = kept.json(db, |seq, fork| {
        // Asked of nginx as a stream asks it: it held the head back until
        // the walk's end, and eleven comparisons of fourteen were passed
        // over behind it, under writes.
        let mut head = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\n\
             Connection: close\r\nX-Accel-Buffering: no\r\nFennec-Seq: ",
        );
        push_number(&mut head, seq);
        head.push_str("\r\n");
        if let Some(f) = fork {
            head.push_str("Fennec-History: ");
            push_history(&mut head, f);
            head.push_str("\r\n");
        }
        crate::request_id::with(|id| {
            if !id.is_empty() {
                head.push_str(crate::request_id::HEADER);
                head.push_str(": ");
                head.push_str(id);
                head.push_str("\r\n");
            }
        });
        crate::audit::push_verified(&mut head);
        head.push_str("\r\n");
        out.write_all(head.as_bytes())
            .and_then(|()| out.flush())
            .is_ok()
    });
    let body = match made {
        None => return,
        Some(Ok(body)) => body.to_string(),
        // The head said 200 already: the body says what failed.
        Some(Err((_, why))) => {
            let mut b = String::from("{\"error\":");
            fennec_core::json::escape_into(&mut b, &why);
            b.push('}');
            b
        }
    };
    let _ = out.write_all(body.as_bytes()).and_then(|()| out.flush());
}

/// The last digest a replica's ask made of one database, by [`Where`] it
/// was made, and the lock one walk holds: replicas asking at one change
/// cost their primary one walk, and asking at many, one at a time, never
/// one each at once. A quiet primary's replicas all ask at the change it
/// stands at; a busy one's each at another, which a walk alone answers.
#[derive(Default)]
pub(crate) struct Kept {
    last: Mutex<Option<Made>>,
    walking: Mutex<()>,
    /// The walks made, for a test to count.
    #[cfg(test)]
    pub(crate) walks: std::sync::atomic::AtomicUsize,
    /// What a test runs during a walk, its lock held.
    #[cfg(test)]
    pub(crate) during: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// The asks that found nothing kept as they came.
    #[cfg(test)]
    pub(crate) looked: std::sync::atomic::AtomicUsize,
}

impl Kept {
    /// [`json`] of `db`, the one kept where it stands where it was made;
    /// `named` told the change it is of, and its history, before any walk,
    /// none made where it answers that no one is listening (`false`).
    pub(crate) fn json(
        &self,
        db: &RwLock<Database>,
        named: impl FnOnce(u64, Option<Fork>) -> bool,
    ) -> Option<Result<Arc<str>, (u16, String)>> {
        let read = || db.read().unwrap_or_else(|e| e.into_inner());
        let at = |g: &Database| {
            let w = (g.history().current(), g.change_seq(), g.compactions());
            (w, history_of(g))
        };
        let (mut now, mut fork) = at(&read());
        let mut kept = self.kept_at(now);
        let _walk = match kept {
            Some(_) => None,
            None => {
                #[cfg(test)]
                self.looked
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(self.walking.lock().unwrap_or_else(|e| e.into_inner()))
            }
        };
        let mut walk = None;
        if kept.is_none() {
            // Looked at again under the walk's lock: one made while this
            // one waited for it is where the database stands still.
            let g = read();
            (now, fork) = at(&g);
            kept = self.kept_at(now);
            if kept.is_none() {
                walk = Some((g.pin_digest(), crate::replication::lineage_of(g.history())));
            }
        }
        // Named with no lock but the walk's held, before the walk, which
        // reads every document: the replica waits for its copy to stand
        // there from now on, its follower landing on.
        if !named(now.1, fork) {
            return None;
        }
        let Some((pin, lineage)) = walk else {
            return kept.map(Ok);
        };
        #[cfg(test)]
        {
            self.walks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(during) = &*self.during.lock().unwrap() {
                during();
            }
        }
        let body: Arc<str> = match walked(&pin, lineage) {
            Ok(body) => body.into(),
            Err(e) => return Some(Err(e)),
        };
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, Arc::clone(&body)));
        Some(Ok(body))
    }

    fn kept_at(&self, at: Where) -> Option<Arc<str>> {
        match &*self.last.lock().unwrap_or_else(|e| e.into_inner()) {
            Some((was, body)) if *was == at => Some(Arc::clone(body)),
            _ => None,
        }
    }
}

/// `pin`'s digest, of `lineage`, as JSON.
fn walked(pin: &Pinned, lineage: Option<u32>) -> Result<String, (u16, String)> {
    let collections = pin
        .digest()
        .map_err(|e| (crate::api::status_of(&e), e.to_string()))?;
    let mut out = format!("{{\"version\":{VERSION},\"lineage\":");
    match lineage {
        Some(l) => {
            let _ = write!(out, "\"{}\"", crate::replication::lineage_text(l));
        }
        None => out.push_str("null"),
    }
    let _ = write!(out, ",\"seq\":{},\"collections\":{{", pin.change_seq());
    for (i, (name, d)) in collections.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        fennec_core::json::escape_into(&mut out, name);
        let _ = write!(
            out,
            ":{{\"rows\":{},\"digest\":\"{:016x}\"}}",
            d.rows, d.sum
        );
    }
    out.push_str("}}");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn run(db: &RwLock<Database>, q: &str) {
        db.write()
            .unwrap()
            .execute(&fennec_ql::parse_one(q).unwrap())
            .unwrap();
    }

    fn rows() -> Arc<RwLock<Database>> {
        let db = Arc::new(RwLock::new(Database::new()));
        for q in [
            "create collection c (x int)",
            "put c {x: 1}",
            "put c {x: 2}",
        ] {
            run(&db, q);
        }
        db
    }

    /// Replicas asking at once at a quiet change: one walks, its lock held
    /// until every other has asked and found nothing kept, and each of them
    /// takes what it made -- one walk, never one each. Asked at the next
    /// change, a walk again.
    #[test]
    fn replicas_asking_at_a_quiet_change_cost_one_walk() {
        const ASKING: usize = 8;
        let db = rows();
        let kept = Arc::new(Kept::default());
        let waits = Arc::downgrade(&kept);
        *kept.during.lock().unwrap() = Some(Box::new(move || {
            let Some(k) = waits.upgrade() else { return };
            while k.looked.load(Ordering::SeqCst) < ASKING {
                std::thread::yield_now();
            }
        }));
        let asks: Vec<_> = (0..ASKING)
            .map(|_| {
                let (db, kept) = (Arc::clone(&db), Arc::clone(&kept));
                std::thread::spawn(move || kept.json(&db, |_, _| true).unwrap().unwrap())
            })
            .collect();
        let bodies: Vec<Arc<str>> = asks.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(kept.walks.load(Ordering::SeqCst), 1);
        assert!(bodies.iter().all(|b| **b == *bodies[0]));
        assert_eq!(*bodies[0], json(&db).unwrap());

        *kept.during.lock().unwrap() = None;
        run(&db, "put c {x: 3}");
        let next = kept.json(&db, |_, _| true).unwrap().unwrap();
        assert_eq!(kept.walks.load(Ordering::SeqCst), 2);
        assert_ne!(next, bodies[0]);
    }

    /// The change is named before the walk, which may take seconds: a
    /// replica told it after stood past it whenever its lag was shorter
    /// than the walk. Named so, the kept one too; and no one listening, no
    /// walk.
    #[test]
    fn the_change_is_named_before_the_walk() {
        let db = rows();
        let at = db.read().unwrap().change_seq();
        let kept = Arc::new(Kept::default());
        let named = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&named);
        *kept.during.lock().unwrap() = Some(Box::new(move || {
            assert_eq!(seen.load(Ordering::SeqCst), at, "walked before naming");
        }));
        let body = kept
            .json(&db, |seq, _| {
                named.store(seq, Ordering::SeqCst);
                true
            })
            .unwrap()
            .unwrap();
        assert_eq!(kept.walks.load(Ordering::SeqCst), 1);
        assert!(body.contains(&format!("\"seq\":{at},")), "{body}");
        let mut again = 0;
        let kept_one = kept.json(&db, |seq, _| {
            again = seq;
            true
        });
        assert_eq!((again, kept.walks.load(Ordering::SeqCst)), (at, 1));
        assert_eq!(kept_one.unwrap().unwrap(), body);

        run(&db, "put c {x: 3}");
        assert!(kept.json(&db, |_, _| false).is_none());
        assert_eq!(kept.walks.load(Ordering::SeqCst), 1, "walked for no one");
    }

    /// A compact moves no change: the digest kept from before it is not
    /// the answer after it, which a compact that dropped a row would make
    /// another. Walked again.
    #[test]
    fn a_compact_is_walked_again_at_the_same_change() {
        let db = rows();
        run(&db, "del c where x = 1");
        let kept = Kept::default();
        let before = kept.json(&db, |_, _| true).unwrap().unwrap();
        let at = db.read().unwrap().change_seq();
        run(&db, "compact");
        assert_eq!(
            db.read().unwrap().change_seq(),
            at,
            "a compact moved the change"
        );
        let after = kept.json(&db, |_, _| true).unwrap().unwrap();
        assert_eq!(
            kept.walks.load(Ordering::SeqCst),
            2,
            "the kept digest answered"
        );
        assert_eq!(after, before);
    }
}
