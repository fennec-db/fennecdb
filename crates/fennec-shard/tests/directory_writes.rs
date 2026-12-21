//! A router's directory change is whole: a placement and what goes beside
//! it -- its file's identity, its lineage, its quota, its hook set -- land
//! in one block or not at all, and an operation whose block the directory
//! refuses is put back (`Directory::place_with`, `remove_tenant`). Each
//! record synced on its own, a refusal or a crash between two left the
//! placement without the rest: a create placed a tenant whose file it had
//! taken back, a move flipped with its hook set unrecorded, a move across
//! regions answered 500 for a flip that had happened. The directory's own
//! unit tests hold each block; these hold what the router does with one
//! refused. Moves are held here, in `hooks.rs` and in `region_leases.rs`.

use crate::hooks::{call, node, query, register, router_with};
use fennec_core::prelude::{
    Database, Document, Error, Hook, Plugin, Registry, Result, Schema, WriteOp,
};
use fennec_shard::directory::Directory;
use fennec_shard::{Config, Router};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Refuses, as a failing disk would, every write a directory makes to
/// collection `coll` -- a row put, or one deleted -- while `on` holds; and
/// where `gone` is kept, every write to any collection once one to `coll`
/// was refused, as a database stops taking writes at a storage error
/// (`Database::failure`) and a router stopped there takes none.
pub(crate) struct Refuse {
    coll: &'static str,
    on: Arc<AtomicBool>,
    gone: Option<Arc<AtomicBool>>,
}

impl Refuse {
    fn refusing(&self, coll: &str) -> Result<()> {
        let refused = || Err(Error::Io("the directory's disk is gone".into()));
        if !self.on.load(Ordering::SeqCst) {
            return Ok(());
        }
        if coll == self.coll {
            if let Some(g) = &self.gone {
                g.store(true, Ordering::SeqCst);
            }
            return refused();
        }
        match self.gone.as_ref().is_some_and(|g| g.load(Ordering::SeqCst)) {
            true => refused(),
            false => Ok(()),
        }
    }
}

impl Hook for Refuse {
    fn name(&self) -> &str {
        "refuse"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(&self, schema: &Schema, _: WriteOp, _: &mut Document) -> Result<()> {
        self.refusing(&schema.name)
    }
    fn after_write(&self, coll: &str, op: WriteOp, _: &Document) -> Result<()> {
        match op {
            WriteOp::Delete => self.refusing(coll),
            _ => Ok(()),
        }
    }
}

impl Plugin for Refuse {
    fn name(&self) -> &str {
        "refuse"
    }
    fn init(&self, reg: &mut Registry) -> Result<()> {
        reg.register_hook(Arc::new(Refuse {
            coll: self.coll,
            on: Arc::clone(&self.on),
            gone: self.gone.clone(),
        }));
        Ok(())
    }
}

/// Has the directory `db` refuse every write to `coll` until the switch
/// it answers is turned off.
pub(crate) fn refuse(db: &Arc<RwLock<Database>>, coll: &'static str) -> Arc<AtomicBool> {
    refusing(db, coll, None)
}

/// [`refuse`], and every write after the first refused to `coll`: the
/// directory's disk gone at that write, which is where a router stopped
/// between two writes leaves its directory.
pub(crate) fn refuse_from(db: &Arc<RwLock<Database>>, coll: &'static str) -> Arc<AtomicBool> {
    refusing(db, coll, Some(Arc::new(AtomicBool::new(false))))
}

fn refusing(
    db: &Arc<RwLock<Database>>,
    coll: &'static str,
    gone: Option<Arc<AtomicBool>>,
) -> Arc<AtomicBool> {
    let on = Arc::new(AtomicBool::new(true));
    let plugin = Refuse {
        coll,
        on: Arc::clone(&on),
        gone,
    };
    db.write().unwrap().install_plugin(&plugin).unwrap();
    on
}

/// The rows of `coll` the directory `db` keeps of `tenant`.
pub(crate) fn rows(db: &Arc<RwLock<Database>>, coll: &str, tenant: &str) -> usize {
    let sql = format!("get {coll} where tenant = '{tenant}'");
    let stmt = fennec_ql::parse_one(&sql).unwrap();
    match db.read().unwrap().query(&stmt, &[]) {
        Ok(fennec_core::prelude::Response::Rows(rs)) => rs.rows.len(),
        other => panic!("{sql}: {other:?}"),
    }
}

/// A create records its file's identity and its lineage in its
/// placement's block: a lineage the directory refuses leaves the name
/// unplaced and the file taken back, and the create answers 500. Written
/// after the placement, the refusal took the file back and left the tenant
/// placed on a node that held none of it.
#[test]
fn a_create_whose_lineage_the_directory_refuses_places_nothing() {
    let n1 = node("unmade1", None);
    let (port, db) = router_with(false);
    register(port, "n1", &n1, "adm-unmade1", None);
    let refusing = refuse(&db, "lineages");
    let made = r#"{"node":"n1"}"#;
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    let (_, listed, _) = call(port, "GET", "/_shard/tenants", &[], "");
    assert_eq!(listed, "[]");
    assert!(n1.tenants.names().is_empty(), "{:?}", n1.tenants.names());
    assert_eq!(call(port, "GET", "/t/acme/", &[], "").0, 404);

    // The lineage was the block's to write: made again with the disk
    // back, the tenant is placed with it.
    refusing.store(false, Ordering::SeqCst);
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 201, "{body}");
    assert_eq!(rows(&db, "lineages", "acme"), 1);
    assert_eq!(rows(&db, "files", "acme"), 1);
}

/// A create records its quota in its placement's block: the directory's
/// disk gone at the quota leaves the name unplaced and the file taken
/// back. Written after the placement, the placement had landed, the
/// removal taking the tenant back met the disk gone too, and the tenant
/// stayed placed on a node that held no file of it, a create sent again
/// refused 409 -- as a router stopped between the two writes left it.
#[test]
fn a_create_whose_quota_the_directory_refuses_places_nothing() {
    let n1 = node("unquoted1", None);
    let (port, db) = router_with(false);
    register(port, "n1", &n1, "adm-unquoted1", None);
    let refusing = refuse_from(&db, "quotas");
    let made = r#"{"node":"n1","quota":{"rows":3}}"#;
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("the directory's disk is gone"), "{body}");
    let (_, listed, _) = call(port, "GET", "/_shard/tenants", &[], "");
    assert_eq!(listed, "[]");
    assert!(n1.tenants.names().is_empty(), "{:?}", n1.tenants.names());

    refusing.store(false, Ordering::SeqCst);
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 201, "{body}");
    assert_eq!(rows(&db, "quotas", "acme"), 1);
}

/// A router over directory `db` as it stands, on port 0.
fn router_over(db: &Arc<RwLock<Database>>) -> u16 {
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(10),
        ..Config::default()
    };
    let router = Router::new(Directory::load(Arc::clone(db)).unwrap(), cfg);
    let listener = router.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    port
}

/// A create clears, in its block, what its name kept of a tenant before
/// it: a quota, a hook set and a replica a router left under a name it
/// forgot, as one did while a removal was a statement at a time, are none
/// of the new tenant's. Kept, its standby and its replica were sent the
/// old quota, and its hooks were counted behind for good.
#[test]
fn a_create_clears_what_its_name_kept_of_a_tenant_before_it() {
    let n1 = node("remade1", None);
    // The rows in the file as the router opens it, an older router's.
    let db = Arc::clone(Directory::in_memory().db());
    {
        let mut g = db.write().unwrap();
        for sql in [
            "create collection if not exists hook_sets \
             (tenant text @hash, names text, version text, behind text)",
            r#"put quotas {tenant: 'acme', quota: '{"rows":3}'}"#,
            "put hook_sets {tenant: 'acme', names: 'stripe', version: '00000000000000a1', \
             behind: 'n2'}",
            "put replicas {tenant: 'acme', node: 'n2'}",
        ] {
            g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        }
    }
    let kept = ["quotas", "hook_sets", "replicas"];
    for coll in kept {
        assert_eq!(rows(&db, coll, "acme"), 1, "{coll}");
    }
    let port = router_over(&db);
    register(port, "n1", &n1, "adm-remade1", None);
    let made = r#"{"node":"n1"}"#;
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 201, "{body}");
    for coll in kept {
        assert_eq!(rows(&db, coll, "acme"), 0, "{coll} kept the name's row");
    }
}

/// A move whose router stopped after its flip -- the tenant placed on its
/// target, the source frozen on its node, its `DELETE` never sent --
/// leaves the source noted as left there, in the flip's block, under the
/// identity its freeze answered: a router started over the directory
/// counts it, and its repair has the node take it back. Noted only once
/// the `DELETE` failed, the stop left the frozen file on its node unnoted,
/// outside `fennec_router_files_left`, which no repair reached.
#[test]
fn a_move_stopped_after_its_flip_leaves_its_source_noted_and_taken_back() {
    let (n1, n2) = (node("stopped1", None), node("stopped2", None));
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(10),
        ..Config::default()
    };
    let dir = Directory::in_memory();
    let db = Arc::clone(dir.db());
    let before = Router::new(dir, cfg);
    let listener = before.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = Arc::clone(&before);
    std::thread::spawn(move || {
        let _ = serving.serve_on(listener);
    });
    register(port, "n1", &n1, "adm-stopped1", None);
    register(port, "n2", &n2, "adm-stopped2", None);
    let made = r#"{"node":"n1","schema":"create collection notes (title text)"}"#;
    let (status, body, _) = call(port, "PUT", "/_shard/tenants/acme", &[], made);
    assert_eq!(status, 201, "{body}");
    let (status, body) = query(port, "acme", r#"put notes {title: "before"}"#);
    assert_eq!(status, 200, "{body}");

    before.stop_moves_at("flipped");
    let moved = r#"{"to":"n2"}"#;
    let (status, body, _) = call(port, "POST", "/_shard/tenants/acme/move", &[], moved);
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("after `flipped`"), "{body}");
    let frozen = || n1.tenants.get("acme").is_ok_and(|t| t.is_frozen());
    assert!(frozen(), "the source is not frozen on n1");

    let after = router_over(&db);
    let files_left = || {
        let (_, scrape, _) = call(after, "GET", "/_metrics", &[], "");
        scrape
            .lines()
            .find_map(|l| l.strip_prefix("fennec_router_files_left "))
            .map(str::to_string)
            .unwrap_or_else(|| panic!("no fennec_router_files_left in {scrape}"))
    };
    assert_eq!(files_left(), "1");
    let (status, body, _) = call(after, "POST", "/_shard/replicas", &[], "");
    assert!(status == 200 || status == 502, "{body}");
    assert!(body.contains(r#""left":[]"#), "{body}");
    assert_eq!(files_left(), "0");
    // Taken back: a file of it on n1 now is a replica the repair gave it.
    let (_, shown, _) = call(after, "GET", "/_shard/tenants/acme", &[], "");
    assert!(shown.contains(r#""node":"n2""#), "{shown}");
    assert!(!frozen(), "n1 kept its frozen source: {shown}");
    let (status, body) = query(after, "acme", r#"put notes {title: "after"}"#);
    assert_eq!(status, 200, "{body}");
}
