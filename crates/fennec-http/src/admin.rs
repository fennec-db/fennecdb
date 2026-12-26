//! Node administration under `/_admin/`: the surface a router drives.
//!
//! ```text
//! GET    /_admin/stats                 {tenants, disk, memory, open,
//!                                      no_token}: flat
//! GET    /_admin/open                  the open tenants: name, memory, frozen
//! GET    /_admin/tenants               names on disk
//! GET    /_admin/sizes                 {"<tenant>": bytes on disk, ...}
//! PUT    /_admin/tenants/<t>           create an empty tenant       201 / 409
//!                                      {created, lineage, instance}
//! POST   /_admin/tenants/<t>/schema    a description, applied as /_schema/apply
//!                                      applies it: what a router's create with
//!                                      a schema sends, once the tenant is placed
//! DELETE /_admin/tenants/<t>           close and remove             204
//! POST   /_admin/tenants/<t>/reclaim   {instances}: remove the file only where
//!                                      it carries one of them: 200 {gone}, or
//!                                      409 {error, instance} where it carries
//!                                      another (null: none)
//! POST   /_admin/tenants/<t>/query     {query, params}: a read, answered as
//!                                      /query answers it, any write refused
//!                                      (403): a router's query across tenants
//! POST   /_admin/tenants/<t>/freeze    refuse writes, wait for the ones in
//!                                      flight: {frozen, instance}; the
//!                                      move `Fennec-Instance` names, 409
//!                                      once a thaw named it, and kept
//!                                      beside its file until one does: a
//!                                      restart ends one naming none. Sent
//!                                      {"hold": true}, another's freeze is
//!                                      left as it is
//! POST   /_admin/tenants/<t>/thaw      {frozen}: true, another move's
//!                                      freeze left, where it names one
//! GET    /_admin/tenants/<t>/digest    {version, lineage, seq, collections:
//!                                      {<c>: {rows, digest}}}: what the
//!                                      tenant holds, summed ([`crate::digest`])
//! GET    /_admin/tenants/<t>/file      the whole image (octet-stream)
//! PUT    /_admin/tenants/<t>/file      install an image as a new tenant
//!                                      {imported, lineage, instance}
//! POST   /_admin/tenants/<t>/promote   a replica node takes this tenant's writes
//! POST   /_admin/tenants/<t>/follow    {from}: follow the node at `from`, or
//!                                      without it this node's upstream:
//!                                      {following, instance}
//!
//! A file's `instance` is its identity on this node ([`crate::instance`]),
//! minted as a create or an install makes it and as a follow or a
//! promotion changes it -- `Fennec-Instance`, where a router sends one, is
//! taken for a file its `PUT` makes, and kept by a follow only on the file
//! carrying it as the follow begins -- and a reclaim
//! takes back only the file still carrying one it names.
//! PUT    /_admin/tenants/<t>/quota     {bytes, rows, streams, requests, writes,
//!                                      write_bytes}: what is set for the tenant
//!                                      over the node's quota, kept beside its
//!                                      file (0 none, left out or null the
//!                                      node's); the whole set, replaced
//! GET    /_admin/tenants/<t>/quota     {tenant, open, set, quota, usage}
//! GET    /_admin/quotas                every tenant's, an array; none opened
//! GET    /_admin/tenants/<t>/hooks     {tenant, version, hooks: [{name, scheme,
//!                                      secrets, keep_ms, tolerance_ms, key,
//!                                      max_body, set}]}: never a secret
//! PUT    /_admin/tenants/<t>/hooks/<h> {scheme, secrets, keep, tolerance, key,
//!                                      max_body}: hook `h`'s secrets, kept
//!                                      beside the tenant's file, refused
//!                                      (400) as a hooks file's line is:
//!                                      {tenant, hook, version}
//! DELETE /_admin/tenants/<t>/hooks/<h> {tenant, hook, version}: 404 where
//!                                      the tenant holds no secret for it
//! GET    /_admin/tenants/<t>/hook-secrets  {version, hooks: {<h>: {scheme,
//!                                      secrets, ..., set}}}: the set whole,
//!                                      the one answer holding a secret, for a
//!                                      router copying it onto a copy
//! PUT    /_admin/tenants/<t>/hook-secrets  the same, installed whole, its
//!                                      version kept: {tenant, version}
//! POST   /_admin/lease                 {ms, epoch, primaries?, authority?,
//!                                      term?, history?, grant?, acked?}: the
//!                                      router's lease, on a node started to
//!                                      take one, run from when this node
//!                                      answered the grant `acked` names; its
//!                                      answer the lease, `took`, whether it
//!                                      took the grant's list, and `ran`,
//!                                      whether it ran the lease (412: send the
//!                                      primaries; 409 with held_by: a lease
//!                                      from a newer term holds it)
//! GET    /_admin/lease                 {epoch, primaries, left_ms, authority,
//!                                      term, history, grant}
//! ```
//!
//! A separate token from the data one: a client that may read and write a
//! tenant must not be able to delete it, or take another tenant's image.
//! Without `--admin-token` the whole prefix answers 404 -- off, not open.

use crate::http::{Method, Request, Response};
use crate::instance;
use crate::tenants::{Kept, Refused, Tenants};
use crate::{crypto::ct_eq, Config};
use fennec_core::prelude::Value;
use std::io::{BufWriter, Write};

/// Whether `req` carries the admin `token`, compared in constant time.
pub(crate) fn carries(req: &Request, token: &str) -> bool {
    let given = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    ct_eq(given.as_bytes(), token.as_bytes())
}

/// The answer to a request under `/_admin/` without the admin token:
/// counted as a guess at a token, which no good JWT starts again.
pub(crate) fn refused() -> Response {
    crate::audit::refused_as(crate::audit::Kind::Token);
    Response::error(401, "invalid or missing admin token").header("WWW-Authenticate", "Bearer")
}

/// Whether `req` is an image's import, `PUT /_admin/tenants/<t>/file`, as
/// [`handle`] routes it, read off its path with nothing allocated: the one
/// request a node reads past `max_body`, asked of its head before its body
/// is read (`body_ceiling`).
pub(crate) fn is_import(req: &Request) -> bool {
    let mut segs = req.path.split('/').filter(|s| !s.is_empty());
    req.method == Method::Put
        && segs.next() == Some("_admin")
        && segs.next() == Some("tenants")
        && segs.next().is_some()
        && segs.next() == Some("file")
        && segs.next().is_none()
}

/// Whether `req` is a tenant's image going out, `GET
/// /_admin/tenants/<t>/file`, which [`export`] answers before [`handle`]:
/// read off its path with nothing allocated, as [`is_import`].
pub(crate) fn is_export(req: &Request) -> bool {
    let mut segs = req.path.split('/').filter(|s| !s.is_empty());
    req.method == Method::Get
        && segs.next() == Some("_admin")
        && segs.next() == Some("tenants")
        && segs.next().is_some()
        && segs.next() == Some("file")
        && segs.next().is_none()
}

/// The admin token asked of a request under `/_admin/`: `None` where it
/// carries it, the refusal otherwise. A write under a precondition is
/// refused too, as off every row: no route here answers a tag, and a tenant
/// deleted under an `If-Match` was gone whatever it named.
fn admitted(cfg: &Config, req: &Request) -> Option<Response> {
    let Some(token) = &cfg.admin_token else {
        return Some(Response::error(
            404,
            "the admin endpoints are off (--admin-token)",
        ));
    };
    if !carries(req, token) {
        return Some(refused());
    }
    crate::audit::verified();
    if req.method != Method::Get && crate::conditional::asked(req) {
        return Some(crate::conditional::off_row(
            "If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE \
             /<name>/<id>, never /_admin",
        ));
    }
    None
}

/// `GET /_admin/tenants/<t>/file`, a move's image: pinned under the
/// tenant's read lock ([`Tenants::export_pinned`]) and written out as it is
/// read, after a head saying its length; every refusal as [`handle`]
/// answers it. Answered as a body, the image was a second copy of the
/// tenant in the node's memory, and a tenant larger than what was left of
/// it killed the node and every tenant on it
/// (docs/design/replication.md#an-image-sent-as-it-is-read). The answer's
/// status, and whether the connection may go on.
pub(crate) fn export(
    out: &mut &crate::conn::Conn,
    tenants: &Tenants,
    cfg: &Config,
    req: &Request,
    keep_alive: bool,
) -> (u16, bool) {
    let mut answer = |resp: Response| {
        let status = resp.status;
        let sent = crate::cors(resp, cfg).write(out, keep_alive, false);
        (status, sent.is_ok())
    };
    if let Some(no) = admitted(cfg, req) {
        return answer(no);
    }
    let segs = req.segments();
    let image = match tenants.export_pinned(segs.get(2).copied().unwrap_or("")) {
        Ok(image) => image,
        Err(r) => return answer(r.response()),
    };
    let mut head = String::with_capacity(256);
    head.push_str("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: ");
    crate::http::push_number(&mut head, image.len());
    head.push_str("\r\nConnection: ");
    head.push_str(if keep_alive { "keep-alive" } else { "close" });
    head.push_str("\r\n");
    if let Some(origin) = cfg.cors.as_deref() {
        crate::cors::push_into(&mut head, origin);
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
    // A store's records go out a document at a time: through a buffer, as
    // a replica's stream sends them -- the same one, a writer of the same
    // type, whose code the binary holds once -- held to an image's pace
    // (`replication::Pace`), as the tenant's freeze and its pin are held
    // until the router took it.
    let sending = crate::replication::Sending {
        conn: out,
        image: Some(crate::replication::Pace::new()),
    };
    let mut w = BufWriter::with_capacity(crate::replication::MESSAGE, sending);
    let sent = (w.write_all(head.as_bytes()))
        .and_then(|_| image.write_to(&mut w))
        .and_then(|_| w.flush());
    (200, sent.is_ok())
}

/// `PUT /_admin/tenants/<t>/file`, an image installed as a new tenant, its
/// `len` bytes of body read off `body` as they come into a file beside the
/// tenant's (`Tenants::import_from`), every refusal as [`handle`] answers
/// it. Read whole as the request's body -- to `max_import`, 1 GiB -- and
/// replayed in memory, a move's image was the tenant twice in the target
/// node's memory, and a tenant larger than what was left of it killed the
/// node (docs/design/replication.md#an-image-taken-as-it-arrives). The
/// answer's status, whether it went out, and whether the body was read
/// whole: refused before its end, the connection ends with the answer.
pub(crate) fn import(
    out: &mut &crate::conn::Conn,
    body: &mut impl std::io::Read,
    tenants: &Tenants,
    cfg: &Config,
    req: &Request,
    len: usize,
    keep_alive: bool,
) -> (u16, bool, bool) {
    let mut rest = std::io::Read::take(body, len as u64);
    let resp = match admitted(cfg, req) {
        Some(no) => no,
        None => {
            let segs = req.segments();
            let t = segs.get(2).copied().unwrap_or("");
            installed(tenants, t, req, &mut rest, len as u64).unwrap_or_else(Refused::response)
        }
    };
    let whole = rest.limit() == 0;
    let status = resp.status;
    let sent = crate::cors(resp, cfg).write(out, keep_alive && whole, false);
    (status, sent.is_ok(), whole)
}

/// An image of `len` bytes off `body` installed as tenant `t`
/// ([`Tenants::import_from`]), and the answer saying so.
fn installed(
    tenants: &Tenants,
    t: &str,
    req: &Request,
    body: &mut dyn std::io::Read,
    len: u64,
) -> Result<Response, Refused> {
    in_its_body(req)
        .and_then(|_| proposed(req))
        .and_then(|id| tenants.import_from(t, body, len, id))
        .and_then(|id| tenants.get(t).map(|tenant| (tenant, id)))
        .map(|(tenant, id)| {
            Response::json(
                201,
                format!(
                    "{{\"imported\":\"{t}\",\"lineage\":{},\"instance\":{}}}",
                    lineage_json(&tenant),
                    instance::json(id)
                ),
            )
        })
}

pub fn handle(tenants: &Tenants, cfg: &Config, req: &Request) -> Response {
    if let Some(no) = admitted(cfg, req) {
        return no;
    }

    let segs = req.segments();
    let result = match (req.method, &segs[1..]) {
        // What a change that reads neither was sent in its body or in its
        // query string was passed over, and the change made: a schema or a
        // quota with a create is a router's, and the tenant ran on without
        // either; a thaw naming its move in a body ended whichever move's
        // freeze held the tenant.
        (Method::Put, ["tenants", t]) if !bare(req) => Err(Refused(
            400,
            format!(
                "`PUT /_admin/tenants/{t}` takes no query string and no body: the schema goes to \
                 POST /_admin/tenants/{t}/schema, the quota to PUT /_admin/tenants/{t}/quota"
            ),
        )),
        (Method::Delete, ["tenants", t]) if !bare(req) => Err(Refused(
            400,
            format!(
                "`DELETE /_admin/tenants/{t}` takes no query string and no body: \
                 POST /_admin/tenants/{t}/reclaim deletes the file of the instances it names"
            ),
        )),
        (Method::Post, ["tenants", t, "thaw"]) if !bare(req) => Err(Refused(
            400,
            format!(
                "`POST /_admin/tenants/{t}/thaw` takes no query string and no body: the move \
                 whose freeze it ends is the one `{}` names",
                instance::HEADER
            ),
        )),
        (Method::Delete, ["tenants", t, "hooks", h]) if !bare(req) => Err(Refused(
            400,
            format!(
                "`DELETE /_admin/tenants/{t}/hooks/{h}` takes no query string and no body: it \
                 takes the hook away with every secret of it"
            ),
        )),
        // The rest are told in their bodies, one added later among them.
        // `query` reads, and passes over what it does not know, as
        // `/query` does; `schema` is refused in its own words, below.
        (m, path)
            if m != Method::Get
                && !req.query.is_empty()
                && !matches!(path, ["tenants", _, "query" | "schema"]) =>
        {
            in_its_body(req).map(|_| Response::empty(204))
        }
        (Method::Get, ["stats"]) => Ok(stats(tenants, cfg)),
        (Method::Get, ["open"]) => Ok(open(tenants)),
        (Method::Get, ["tenants"]) => Ok(names(tenants)),
        (Method::Get, ["sizes"]) => Ok(sizes(tenants)),
        (Method::Get, ["quotas"]) => Ok(Response::json(200, tenants.quota_reports())),
        // A tenant's quota is the router's to set, as its placement is: the
        // node keeps what it is sent, and a move or a failover sends it on.
        (Method::Put, ["tenants", t, "quota"]) => {
            crate::quota::Set::parse(&String::from_utf8_lossy(&req.body))
                .map_err(|e| Refused(400, e))
                .and_then(|set| tenants.set_quota(t, set))
                .and_then(|_| tenants.quota_report(t))
                .map(|report| Response::json(200, report))
        }
        (Method::Get, ["tenants", t, "quota"]) => tenants
            .quota_report(t)
            .map(|report| Response::json(200, report)),
        // A tenant's webhook secrets, the router's to set as its quota is
        // (`crate::tenant_hooks`): never in a log line, a span or an answer
        // but `hook-secrets`', whose read is an audit event of its own.
        (Method::Get, ["tenants", t, "hooks"]) => tenants
            .with_hooks(t, false, &mut |s, _| Ok(s.listing(t)))
            .map(|listing| Response::json(200, listing)),
        (Method::Put, ["tenants", t, "hooks", h]) => tenants
            .with_hooks(t, true, &mut |s, open| {
                s.put_hook(t, h, &req.body, open)
                    .map(|v| hooked(t, Some(h), Some(v)))
            })
            .map(|body| Response::json(200, body)),
        (Method::Delete, ["tenants", t, "hooks", h]) => tenants
            .with_hooks(t, true, &mut |s, open| {
                s.drop_hook(t, h, open).map(|v| hooked(t, Some(h), v))
            })
            .map(|body| Response::json(200, body)),
        (Method::Get, ["tenants", t, "hook-secrets"]) => tenants
            .with_hooks(t, false, &mut |s, _| Ok(s.export(t)))
            .map(|set| {
                crate::audit::event("hook_secrets", &[("tenant", crate::audit::Field::Text(t))]);
                Response::json(200, set).header("Cache-Control", "no-store")
            }),
        (Method::Put, ["tenants", t, "hook-secrets"]) => tenants
            .with_hooks(t, true, &mut |s, open| {
                s.install(t, &req.body, open).map(|v| hooked(t, None, v))
            })
            .map(|body| Response::json(200, body)),
        // The lineage the tenant's history is of, which a router binds its
        // read replicas to.
        (Method::Put, ["tenants", t]) => {
            proposed(req)
                .and_then(|id| tenants.create_as(t, id))
                .map(|(tenant, id)| {
                    Response::json(
                        201,
                        format!(
                            "{{\"created\":\"{t}\",\"lineage\":{},\"instance\":{}}}",
                            lineage_json(&tenant),
                            instance::json(id)
                        ),
                    )
                })
        }
        (Method::Delete, ["tenants", t]) => tenants.delete(t).map(|_| Response::empty(204)),
        // A router taking back a file it left, the node the judge: 200 only
        // where it is gone -- taken, or not there -- which a node from
        // before identities never answers here (404); 503 while an install
        // of the name is under way, which may put the file there yet.
        (Method::Post, ["tenants", t, "reclaim"]) => superseded(tenants, req)
            .and_then(|_| members(&req.body))
            .and_then(|m| instance::list_in(m).map_err(|e| Refused(400, e)))
            .and_then(|named| match tenants.reclaim(t, &named) {
                Ok(took) => Ok(Response::json(
                    200,
                    format!("{{\"gone\":\"{t}\",\"taken\":{took}}}"),
                )),
                Err(kept) => judged(t, kept),
            }),
        // `?mode=plan` applied the schema, as `/_schema/apply`'s did.
        (Method::Post, ["tenants", t, "schema"]) if !req.query.is_empty() => Err(Refused(
            400,
            format!(
                "`/_admin/tenants/{t}/schema` takes no query string: what it applies is its body"
            ),
        )),
        // The node's admin token, which the router holds, rather than its
        // data token, which reaches every tenant: an app creating tenants
        // needs the router's token alone.
        // Asked of the lease again as it is answered, as a tenant's write is,
        // and refused as one is while a move holds the tenant frozen: asked
        // of the lease alone, it landed on the move's source after its
        // export, lost at the flip.
        (Method::Post, ["tenants", t, "schema"]) => tenants.get(t).map(|tenant| {
            let _held = tenant.enter();
            match crate::refusal(&tenant) {
                Some(why) => Response::retry_after(503, &why, 1),
                None => {
                    let body = String::from_utf8_lossy(&req.body);
                    let applied = crate::apply_schema(&tenant.db, cfg, &body);
                    // The policy's lines naming a statement the tenant still
                    // does not hold, once the schema landed: a tenant its
                    // open made says none as it opens (`Tenants::open_as`).
                    if applied.status == 200 && cfg.access.is_some() {
                        let db = crate::held::read(&tenant.db);
                        crate::calls::log_unheld(cfg.access.as_deref(), &db, Some(t));
                    }
                    crate::answered_under_lease(&tenant, req, applied)
                }
            }
        }),
        // A read of one tenant for a router's query across tenants
        // (`fennec-shard`'s `POST /_shard/query`), with the admin token it
        // holds: the data token reaches every tenant and writes, and the
        // router holds it nowhere. A token that takes a tenant's whole
        // image (`GET .../file`) learns nothing more by reading it, and the
        // read refuses every statement that writes.
        // No `admin` line: the router's `POST /_shard/query` is the line
        // (`audit::admin_read`), and this arm's method is in its pattern.
        (Method::Post, ["tenants", t, "query"]) => {
            crate::audit::admin_read();
            tenants
                .get(t)
                .map(|tenant| crate::admin_query(&tenant, cfg, req))
        }
        // Each its move's, where the router names it (`Fennec-Instance`):
        // `"frozen": true` from a thaw is another move's freeze, left. A
        // superseded router's freeze is refused: kept past this process, it
        // would hold the tenant for a move that router's directory alone has.
        (Method::Post, ["tenants", t, "freeze"]) => superseded(tenants, req)
            .and_then(|_| Ok((proposed(req)?, holds(&req.body)?)))
            .and_then(|(of, hold)| match hold {
                true => tenants.hold_as(t, of),
                false => tenants.freeze_as(t, of),
            })
            .map(|id| {
                Response::json(
                    200,
                    format!("{{\"frozen\":true,\"instance\":{}}}", instance::json(id)),
                )
            }),
        (Method::Post, ["tenants", t, "thaw"]) => proposed(req)
            .and_then(|of| tenants.thaw_as(t, of))
            .map(|frozen| Response::json(200, format!("{{\"frozen\":{frozen}}}"))),
        // `GET tenants/<t>/file` is answered by `export`, its image written
        // out as it is read.
        // A router recording the lineage of a tenant made before it kept
        // any, to bind its read replicas to, or asking the primary it
        // places a tenant on which lineage it is of. `ready`: whether the
        // file holds its primary's history -- a copy that has not taken its
        // first image is of a lineage of its own, a new file's, and says
        // nothing of the tenant it copies. `instance`: which file it is, for
        // a router about to have another node take back a copy of it, whose
        // own record of the file may be an older one. Asked once the tenant
        // is let go: its slot's holder may be waiting for that.
        (Method::Get, ["tenants", t, "lineage"]) => tenants
            .get(t)
            .map(|tenant| (lineage_json(&tenant), tenant.ready()))
            .map(|(lineage, ready)| {
                let id = instance::json(tenants.instance(t));
                Response::json(
                    200,
                    format!("{{\"lineage\":{lineage},\"ready\":{ready},\"instance\":{id}}}"),
                )
            }),
        // What the tenant holds, summed (`crate::digest`): a router asks a
        // move's source and target before its flip.
        (Method::Get, ["tenants", t, "digest"]) => tenants
            .get(t)
            .and_then(|tenant| crate::digest::json(&tenant.db).map_err(|(s, w)| Refused(s, w)))
            .map(|body| Response::json(200, body)),
        // A body with a length, on a tenant node, is read as it comes by
        // `import`; a chunked one is read whole first, to `max_import`.
        (Method::Put, ["tenants", t, "file"]) => {
            let len = req.body.len() as u64;
            installed(tenants, t, req, &mut &req.body[..], len)
        }
        // The failover, tenant by tenant: what a replica's file needs to
        // take writes. It goes through the admin token the router already
        // holds rather than the replication one, which the router does not.
        // A body says what the router knows of the tenant, which the copy is
        // held to, or forces it ([`expected`]).
        (Method::Post, ["tenants", t, "promote"]) => superseded(tenants, req)
            .and_then(|_| expected(&req.body))
            .and_then(|want| tenants.promote_heard(t, &want))
            .map(|(seq, id, heard)| {
                // Its lineage, which the router records: another file of
                // the tenant, promoted by force, is of one of its own.
                let lineage = tenants.get(t).map_or("null".into(), |t| lineage_json(&t));
                // The identity the promotion gave it, which the router
                // records ([`Tenants::promote_as`]).
                let instance = instance::json(tenants.instance(t));
                // What the copy knew of its primary: a failover promotes it
                // where it stands, and what it was not sent -- a write its
                // primary answered among it -- is lost. The router logs it
                // and counts a copy promoted not connected.
                let heard = heard.json();
                Response::json(
                    200,
                    format!(
                        "{{\"promoted\":\"{t}\",\"seq\":{seq},\"history\":\"{id:016x}\",\
                         \"lineage\":{lineage},\"instance\":{instance}{heard}}}"
                    ),
                )
            }),
        // The other way: a node rejoining as the standby has its tenants
        // follow, as the router asks when it records the pair -- or one
        // tenant follows the node its primary is on, where the router
        // placed its replica.
        (Method::Post, ["tenants", t, "follow"]) => {
            match superseded(tenants, req)
                .and_then(|_| from(&req.body))
                .and_then(|f| proposed(req).map(|id| (f, id)))
            {
                Ok(((from, lineage, named, reader), id)) => {
                    let named = named.as_deref();
                    match tenants.follow_as(t, from.as_deref(), lineage, id, named, reader) {
                        Ok(id) => Ok(Response::json(
                            200,
                            format!(
                                "{{\"following\":\"{t}\",\"instance\":{}}}",
                                instance::json(id)
                            ),
                        )),
                        Err(kept) => judged(t, kept),
                    }
                }
                Err(e) => Err(e),
            }
        }
        (Method::Post, ["lease"]) => lease(tenants, &req.body),
        (Method::Get, ["lease"]) => match tenants.lease() {
            Some(l) => Ok(Response::json(200, l.describe())),
            None => Err(no_lease()),
        },
        _ => Err(Refused(404, "no such admin endpoint".into())),
    };
    result.unwrap_or_else(Refused::response)
}

/// A tenant's schema as `fennec_abi::read` reads it from FennecQL `create
/// collection` text, checked: what a router sends a node once it has placed
/// the tenant, refused before anything is placed when it does not read. Its
/// `create statement`s read with the grammar the router was built with --
/// the one place a router reads FennecQL, a tenant's creation, never a
/// request -- each after the collections it names; the node checks each
/// against the schema as it applies it. A router from before named
/// statements refuses such a schema as one that does not read (400), with
/// nothing placed: routers upgrade before a schema declares one
/// (RELEASING.md).
pub fn schema_description(fennecql: &str) -> Result<String, String> {
    let mut d = String::from(r#"{"format":1,"fennecql":"#);
    fennec_core::json::escape_into(&mut d, fennecql);
    d.push('}');
    fennec_abi::read(&d).map_err(|e| format!("the schema does not read: {e}"))?;
    Ok(d)
}

/// Whether `req` says nothing past its path and its headers: no query
/// string, and no body but the `{}` or the `null` some HTTP libraries send
/// with every request. Asked by a call that reads neither before it does
/// anything: a condition written there, a `dry_run` or the file meant, was
/// passed over and the file deleted, or the replica promoted, whichever it
/// was.
pub(crate) fn bare(req: &Request) -> bool {
    let text = String::from_utf8_lossy(&req.body);
    req.query.is_empty()
        && (says_nothing(&text)
            || fennec_core::json::parse_object(&text).is_ok_and(|members| members.is_empty()))
}

/// Whether a body is empty, or the `null` a library sends for none.
fn says_nothing(body: &str) -> bool {
    matches!(body.trim(), "" | "null")
}

/// Refuses a query string on a change that is told in its body: a
/// promotion's `?lineage=` and its `?dry_run=1`, a freeze's `?hold=true`,
/// was passed over, and the change made without it.
fn in_its_body(req: &Request) -> Result<(), Refused> {
    match req.query.first() {
        None => Ok(()),
        Some((name, _)) => Err(Refused(
            400,
            format!(
                "`{} {}` takes no query string, not `{name}`: what it is told goes in its body",
                req.method.name(),
                req.path
            ),
        )),
    }
}

/// The identity a router proposes for the file its call makes or changes
/// (`Fennec-Instance`), which it notes where the answer does not reach it;
/// a freeze's and a thaw's, its move's image's, which names the move.
fn proposed(req: &Request) -> Result<Option<u64>, Refused> {
    match req.header(instance::HEADER) {
        None => Ok(None),
        Some(v) => instance::parse(v)
            .map(Some)
            .ok_or_else(|| Refused(400, format!("{} is 16 hex digits", instance::HEADER))),
    }
}

/// The members of the body a router sends with a freeze, a follow, a
/// promotion or a reclaim: none of an empty one, as a router from before a
/// member says nothing. Each says what the call is held to, so one of another
/// kind is refused: dropped, a `lineage` that was a number promoted a copy of
/// another tenant. One that is `null` is none given, whichever it is, as a
/// router sends for a lineage it does not know. A member this node does not
/// know is passed over: a router is upgraded before its nodes, and a move or
/// a failover must not stop half way at one that reads less than it is sent.
/// But a `dry_run`, whatever its value: passed over, the call does the very
/// thing it asks not to do, a file deleted among them, and a router that
/// learns one must not have an older node carry it out.
fn members(body: &[u8]) -> Result<Vec<(String, Value)>, Refused> {
    let text = String::from_utf8_lossy(body);
    if says_nothing(&text) {
        return Ok(Vec::new());
    }
    let mut members = fennec_core::json::parse_object(&text)
        .map_err(|e| Refused(400, format!("the body is not a JSON object: {e}")))?;
    if members.iter().any(|(k, _)| k == "dry_run") {
        return Err(Refused(
            400,
            "a node takes no `dry_run`, and nothing was done: it makes the change it is sent"
                .into(),
        ));
    }
    members.retain(|(_, v)| !v.is_null());
    Ok(members)
}

/// Whether a freeze's body asks it to leave another's freeze as it is
/// (`"hold": true`, [`Tenants::hold_as`]).
fn holds(body: &[u8]) -> Result<bool, Refused> {
    let mut hold = false;
    for (k, v) in members(body)? {
        match (k.as_str(), v) {
            ("hold", Value::Bool(b)) => hold = b,
            ("hold", _) => return Err(Refused(400, "`hold` is true or false".into())),
            _ => {}
        }
    }
    Ok(hold)
}

/// A reclaim's or a follow's refusal: the node's judgment that the file is
/// not the one named, answered 409 with what it carries (`null`, none) --
/// which a router tells from any other refusal by that field -- or the
/// refusal it was.
fn judged(t: &str, kept: Kept) -> Result<Response, Refused> {
    match kept {
        Kept::Refused(r) => Err(r),
        // The name passed `check_name`: nothing in it to escape.
        Kept::Other(had) => Ok(Response::json(
            409,
            format!(
                "{{\"error\":\"tenant `{t}`'s file is not the one named: it carries \
                 {}\",\"instance\":{}}}",
                had.map_or("no identity".into(), instance::text),
                instance::json(had)
            ),
        )),
    }
}

/// A hook's `PUT` or `DELETE` answered, or a set's installed whole: the
/// tenant, the hook and the set's version after it, `null` where no hook
/// is left.
fn hooked(t: &str, h: Option<&str>, v: Option<u64>) -> String {
    let mut out = String::from("{\"tenant\":");
    fennec_core::json::escape_into(&mut out, t);
    if let Some(h) = h {
        out.push_str(",\"hook\":");
        fennec_core::json::escape_into(&mut out, h);
    }
    out.push_str(",\"version\":");
    match v {
        Some(v) => out.push_str(&format!("\"{v:016x}\"")),
        None => out.push_str("null"),
    }
    out.push('}');
    out
}

/// A follow's body: the node to follow, the lineage its tenant must be of
/// (`"lineage": "<8 hex>"`), a router's read replica told which tenant it
/// copies, the identities the file must carry (`"instances"`), a router's
/// word on a file it placed and finds there, and `"reader": true`, a read
/// replica's copy, which no hook's answer at its primary waits for.
type FollowBody = (Option<String>, Option<u32>, Option<Vec<u64>>, bool);

fn from(body: &[u8]) -> Result<FollowBody, Refused> {
    let (mut from, mut lineage, mut named, mut reader) = (None, None, None, false);
    for (k, v) in members(body)? {
        match (k.as_str(), v) {
            ("from", Value::Text(url)) => from = Some(url),
            ("lineage", v) => lineage = Some(lineage_in(v)?),
            ("instances", v) => named = Some(instance::ids_of(v).map_err(|e| Refused(400, e))?),
            ("reader", Value::Bool(b)) => reader = b,
            ("from", _) => return Err(Refused(400, "`from` is a URL, a text".into())),
            ("reader", _) => return Err(Refused(400, "`reader` is true or false".into())),
            _ => {}
        }
    }
    Ok((from, lineage, named, reader))
}

/// A body's `"lineage": "<8 hex>"`.
fn lineage_in(v: Value) -> Result<u32, Refused> {
    let said = match v {
        Value::Text(l) => crate::replication::parse_lineage(&l),
        _ => None,
    };
    said.ok_or_else(|| Refused(400, "`lineage` is 8 hex digits".into()))
}

/// A promotion's body: the lineage the tenant is of (`"lineage": "<8
/// hex>"`), the history its primary forked at its last failover
/// (`"history": "<16 hex>"`), and `"force": true` for an operator promoting
/// it whatever it holds.
fn expected(body: &[u8]) -> Result<crate::tenants::Expected, Refused> {
    let mut want = crate::tenants::Expected::default();
    for (k, v) in members(body)? {
        match (k.as_str(), v) {
            ("lineage", v) => want.lineage = Some(lineage_in(v)?),
            ("history", Value::Text(h)) if h.len() == 16 => {
                want.history = Some(
                    u64::from_str_radix(&h, 16)
                        .map_err(|_| Refused(400, "`history` is 16 hex digits".into()))?,
                )
            }
            ("history", _) => return Err(Refused(400, "`history` is 16 hex digits".into())),
            ("force", Value::Bool(f)) => want.force = f,
            ("force", _) => return Err(Refused(400, "`force` is true or false".into())),
            _ => {}
        }
    }
    Ok(want)
}

/// A tenant's lineage as JSON: 8 hex digits, or `null` for one that never
/// had a history of its own.
fn lineage_json(tenant: &crate::tenants::Tenant) -> String {
    let db = tenant.db.read().unwrap_or_else(|e| e.into_inner());
    match crate::replication::lineage_of(db.history()) {
        Some(l) => format!("\"{}\"", crate::replication::lineage_text(l)),
        None => "null".into(),
    }
}

/// A promotion, a follow, a reclaim or a freeze from a router a newer term
/// superseded, on a node it leases: refused, so that a router promoted over
/// one that is not gone keeps the old one from forking, re-pointing or
/// holding the copies it leases now -- the old one's lease round fails over
/// a node it no longer reaches, promoting a replica the new one keeps
/// following its primary. A call naming no holder -- an operator's, a
/// router's from before terms -- is let through.
fn superseded(tenants: &Tenants, req: &Request) -> Result<(), Refused> {
    let Some(lease) = tenants.lease() else {
        return Ok(());
    };
    let holder = req
        .header(crate::lease::HOLDER_HEADER)
        .and_then(crate::lease::Holder::parse);
    lease.admits(holder.as_ref()).map_err(|e| Refused(409, e))
}

fn no_lease() -> Refused {
    Refused(
        409,
        "this node takes no lease: start it with --lease for its router to fail it over \
         on its own"
            .into(),
    )
}

/// A grant of the router's lease. Without the list it names by `epoch`,
/// when the node does not hold that one -- after a restart -- the answer is
/// 412 and the router sends it again with the list.
fn lease(tenants: &Tenants, body: &[u8]) -> Result<Response, Refused> {
    let lease = tenants.lease().ok_or_else(no_lease)?;
    let text = String::from_utf8_lossy(body);
    let fields = fennec_core::json::parse_object(&text)
        .map_err(|e| Refused(400, format!("the body is not a JSON object: {e}")))?;
    let (mut ms, mut epoch, mut primaries) = (None, None, None);
    // Who grants it: a router from before terms names nobody, and is the
    // global directory at term 0. Its number and the grant it acknowledges:
    // a router from before numbers sends neither.
    let mut holder = crate::lease::Holder::default();
    let (mut grant, mut acked) = (None, None);
    let hex = |field: &str, h: &str| {
        u64::from_str_radix(h, 16).map_err(|_| Refused(400, format!("`{field}` is 16 hex digits")))
    };
    for (k, v) in fields {
        match (k.as_str(), v) {
            ("ms", Value::Int(n)) if n > 0 => ms = Some(n as u64),
            ("epoch", Value::Text(e)) => epoch = Some(e),
            ("authority", Value::Text(a)) => holder.authority = a,
            ("term", Value::Int(n)) if n >= 0 => holder.term = n as u64,
            ("history", Value::Text(h)) => holder.history = hex("history", &h)?,
            ("grant", Value::Text(g)) => grant = Some(hex("grant", &g)?),
            ("acked", Value::Text(a)) => acked = Some(hex("acked", &a)?),
            ("primaries", Value::List(list)) => {
                let names = list.into_iter().map(|v| match v {
                    Value::Text(name) => Ok(name),
                    _ => Err(Refused(400, "`primaries` holds tenant names".into())),
                });
                primaries = Some(names.collect::<Result<Vec<_>, _>>()?);
            }
            _ => {}
        }
    }
    let (Some(ms), Some(epoch)) = (ms, epoch) else {
        return Err(Refused(
            400,
            "a lease needs {\"ms\": >0, \"epoch\": \"...\"}".into(),
        ));
    };
    // An acknowledgement without a number of its own is no grant a router
    // sends, and taken unnumbered it would run a lease from now.
    if grant.is_none() && acked.is_some() {
        return Err(Refused(
            400,
            "`acked` comes with the grant's own `grant`".into(),
        ));
    }
    let numbered = grant.map(|grant| crate::lease::Numbered { grant, acked });
    match lease.grant_from(&holder, ms, &epoch, primaries, numbered) {
        // Whether it took the grant -- its list the one held now -- and ran
        // the lease from its acknowledgement, beside the lease: a router
        // reads a grant answered and not taken, from a router before it or
        // a holder before it whose lease still runs, as one to acknowledge
        // at once with its list, and counts the node by its own lease only
        // once one ran it; a node from before says neither, and takes every
        // grant.
        Ok(took) => {
            let lease = lease.describe();
            let rest = lease.strip_prefix('{').unwrap_or(&lease);
            let (list, ran) = (took.list, took.lease);
            Ok(Response::json(
                200,
                format!("{{\"took\":{list},\"ran\":{ran},{rest}"),
            ))
        }
        Err(crate::lease::Refusal::NeedList(held)) => Ok(Response::json(
            412,
            format!(
                "{{\"error\":\"send the primaries: this node holds {}\"}}",
                held.map_or("none".into(), |e| format!("epoch {e}"))
            ),
        )),
        // 409, which a router from before terms reads as a node taking no
        // lease: it then never fails the node over, as it must not.
        Err(crate::lease::Refusal::Superseded(held)) => Ok(Response::json(
            409,
            crate::lease::Lease::superseded_body(&held),
        )),
    }
}

/// Flat on purpose: it is what a router reads, and a flat object is what
/// `json::parse_object` accepts -- the per-tenant list is `/_admin/open`.
/// `GET /_admin/stats`: the node's tenants, disk, memory and open tenants,
/// and `no_token`, whether it asks no data token -- neither `--http-token`
/// nor JSON Web Tokens -- which a router listening past loopback reads as
/// a node is added and before it forwards to one (fennec-shard's
/// `Router::open_node`): it forwards nothing to such a node, its clients
/// being the network's.
fn stats(tenants: &Tenants, cfg: &Config) -> Response {
    let s = tenants.stats();
    let memory: usize = s.open.iter().map(|(_, m, _)| m).sum();
    let no_token = cfg.token.is_none() && cfg.access.is_none();
    Response::json(
        200,
        format!(
            "{{\"tenants\":{},\"disk\":{},\"memory\":{},\"open\":{},\"no_token\":{no_token}}}",
            s.tenants,
            s.disk,
            memory,
            s.open.len()
        ),
    )
}

fn open(tenants: &Tenants) -> Response {
    let s = tenants.stats();
    let mut out = String::from("[");
    for (i, (name, mem, frozen)) in s.open.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{name}\",\"memory\":{mem},\"frozen\":{frozen}}}"
        ));
    }
    out.push(']');
    Response::json(200, out)
}

/// `{"<tenant>": bytes, ...}`: each tenant's file and sync log, which a
/// router joins into its list of tenants for the studio. Read from the file
/// system's sizes, so no tenant is opened for it.
fn sizes(tenants: &Tenants) -> Response {
    let mut out = String::from("{");
    for (i, n) in tenants.names().iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        fennec_core::json::escape_into(&mut out, n);
        out.push(':');
        out.push_str(&tenants.disk(n).to_string());
    }
    out.push('}');
    Response::json(200, out)
}

fn names(tenants: &Tenants) -> Response {
    let list: Vec<String> = tenants.names().iter().map(|n| format!("\"{n}\"")).collect();
    Response::json(200, format!("[{}]", list.join(",")))
}

#[cfg(test)]
mod tests {
    /// A tenant's schema declaring a named statement reads at the router,
    /// with the grammar: after the collection it names, it is the
    /// description a node is sent; before it, or a text the grammar does
    /// not read, it is refused before anything is placed.
    #[test]
    fn a_tenants_schema_declaring_a_statement_reads_with_the_grammar() {
        let schema = "create collection a (x int)";
        let statement = "create statement s($x int) as get a select x where x = $x";
        let d = super::schema_description(&format!("{schema}; {statement}")).unwrap();
        assert!(d.contains("create statement s"), "{d}");
        let e = super::schema_description(&format!("{statement}; {schema}")).unwrap_err();
        assert!(e.starts_with("the schema does not read: "), "{e}");
        let e = super::schema_description(&format!("{schema}; create statement s( as get a"))
            .unwrap_err();
        assert!(e.starts_with("the schema does not read: "), "{e}");
        // A statement bound to a collection's writes reads after the
        // collections it names, the one it binds and the one it writes.
        let bound = "create statement b after insert or set a where new.x > 1 \
                     as insert c {x: new.x}";
        let made = "create collection c (x int)";
        let d = super::schema_description(&format!("{schema}; {made}; {bound}")).unwrap();
        assert!(
            d.contains("create statement b after insert or set a"),
            "{d}"
        );
        let e = super::schema_description(&format!("{schema}; {bound}; {made}")).unwrap_err();
        assert!(e.starts_with("the schema does not read: "), "{e}");
        let e =
            super::schema_description(&format!("{schema}; {made}; {}", &bound[..40])).unwrap_err();
        assert!(e.starts_with("the schema does not read: "), "{e}");
    }
}
