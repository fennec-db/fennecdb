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
//! `/_replication/digest` with the replication token ([`Kept`]): the last
//! one made kept by history and change, and one walk at a time.

use crate::http::{Method, Request, Response};
use fennec_core::engine::Pinned;
use fennec_core::prelude::Database;
use std::fmt::Write;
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
/// words (`api::status_of`).
pub(crate) fn json(db: &RwLock<Database>) -> Result<String, (u16, String)> {
    let (pin, lineage) = {
        let db = db.read().unwrap_or_else(|e| e.into_inner());
        (
            db.pin_digest(),
            crate::replication::lineage_of(db.history()),
        )
    };
    walked(&pin, lineage)
}

/// A digest made, by the history and the change it was made at.
type Made = ((u64, u64), Arc<str>);

/// The last digest a replica's ask made of one database, by its history
/// and change, and the lock one walk holds: replicas asking at one change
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
    /// [`json`] of `db`, the one kept where it stands where it was made.
    pub(crate) fn json(&self, db: &RwLock<Database>) -> Result<Arc<str>, (u16, String)> {
        let at = |g: &Database| (g.history().current(), g.change_seq());
        let now = at(&db.read().unwrap_or_else(|e| e.into_inner()));
        if let Some(body) = self.kept_at(now) {
            return Ok(body);
        }
        #[cfg(test)]
        self.looked
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _walk = self.walking.lock().unwrap_or_else(|e| e.into_inner());
        // Looked at again under the walk's lock: one made while this one
        // waited for it is where the database stands still.
        let (pin, lineage, now) = {
            let g = db.read().unwrap_or_else(|e| e.into_inner());
            let now = at(&g);
            if let Some(body) = self.kept_at(now) {
                return Ok(body);
            }
            (
                g.pin_digest(),
                crate::replication::lineage_of(g.history()),
                now,
            )
        };
        #[cfg(test)]
        {
            self.walks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(during) = &*self.during.lock().unwrap() {
                during();
            }
        }
        let body: Arc<str> = walked(&pin, lineage)?.into();
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, Arc::clone(&body)));
        Ok(body)
    }

    fn kept_at(&self, at: (u64, u64)) -> Option<Arc<str>> {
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
    use std::sync::atomic::Ordering;

    /// Replicas asking at once at a quiet change: one walks, its lock held
    /// until every other has asked and found nothing kept, and each of them
    /// takes what it made -- one walk, never one each. Asked at the next
    /// change, a walk again.
    #[test]
    fn replicas_asking_at_a_quiet_change_cost_one_walk() {
        const ASKING: usize = 8;
        let mut db = Database::new();
        for q in [
            "create collection c (x int)",
            "put c {x: 1}",
            "put c {x: 2}",
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        let db = Arc::new(RwLock::new(db));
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
                std::thread::spawn(move || kept.json(&db).unwrap())
            })
            .collect();
        let bodies: Vec<Arc<str>> = asks.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(kept.walks.load(Ordering::SeqCst), 1);
        assert!(bodies.iter().all(|b| **b == *bodies[0]));
        assert_eq!(*bodies[0], json(&db).unwrap());

        *kept.during.lock().unwrap() = None;
        db.write()
            .unwrap()
            .execute(&fennec_ql::parse_one("put c {x: 3}").unwrap())
            .unwrap();
        let next = kept.json(&db).unwrap();
        assert_eq!(kept.walks.load(Ordering::SeqCst), 2);
        assert_ne!(next, bodies[0]);
    }
}
