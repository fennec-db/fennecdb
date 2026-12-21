//! A directory's writes refused as a failing disk refuses them, and its
//! rows counted: shared by `all`'s files and `region_leases`, which runs
//! apart.

use fennec_core::prelude::{
    Database, Document, Error, Hook, Plugin, Registry, Result, Schema, WriteOp,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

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
