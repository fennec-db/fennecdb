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

use crate::http::{Method, Request, Response};
use fennec_core::prelude::Database;
use std::fmt::Write;
use std::sync::RwLock;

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
