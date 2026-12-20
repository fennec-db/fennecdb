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

use crate::hooks::{call, node, register, router_with};
use fennec_core::prelude::{
    Database, Document, Error, Hook, Plugin, Registry, Result, Schema, WriteOp,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// Refuses, as a failing disk would, every write a directory makes to
/// collection `.0` -- a row put, or one deleted -- while `.1` holds.
pub(crate) struct Refuse(&'static str, Arc<AtomicBool>);

impl Refuse {
    fn refusing(&self, coll: &str) -> Result<()> {
        match coll == self.0 && self.1.load(Ordering::SeqCst) {
            true => Err(Error::Io("the directory's disk is gone".into())),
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
        reg.register_hook(Arc::new(Refuse(self.0, Arc::clone(&self.1))));
        Ok(())
    }
}

/// Has the directory `db` refuse every write to `coll` until the switch
/// it answers is turned off.
pub(crate) fn refuse(db: &Arc<RwLock<Database>>, coll: &'static str) -> Arc<AtomicBool> {
    let on = Arc::new(AtomicBool::new(true));
    let plugin = Refuse(coll, Arc::clone(&on));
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
