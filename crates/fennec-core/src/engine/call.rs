//! A named statement called, listed and checked at its definition
//! (`docs/design/named-statements.md`, *Calls* and *Definitions*).
//!
//! A call is never read-only by its statement (`Statement::is_read_only`):
//! whether it writes is its definition's, which a `drop` and a `create` may
//! change between a question asked before a lock and the lock. So a call is
//! asked again under the lock it runs under ([`Database::call_reads`]). One
//! whose body writes runs under the write lock, inside the block the caller
//! opened: its statements land as one record with whatever else that block
//! holds, or none does. One whose body only reads runs through the read
//! executor ([`Database::read_call`]) over `&Database`, which cannot write
//! by its type -- under the read lock beside the other readers, or pinned
//! ([`Database::pin`]) -- and refuses a body that writes: a replica, a
//! read-only server and a marked read answer it, and it takes no write
//! lock, opens no block and moves no counter. Either way it is judged in
//! one order -- the statement there, the caller's claims, the arguments,
//! `check`, whether it is broken -- each answered before the next is
//! asked, and run with the definition the table holds under that lock: a
//! replacement lands under the write lock, so a call runs one version
//! whole. Who may call it, and with which claims, is the server's
//! (`fennec_http::access`); the engine knows nothing of tokens and runs the
//! text with the claims it is handed.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

use super::kinds::{Declared, RUN};
use super::Compares;
use super::{Database, NoRow};
use crate::error::{Error, Result};
use crate::named::{Args, Call, Definition, MAX_CLAIM_VALUES};
use crate::query::{
    eval, CmpOp, EvalCtx, Expr, Response, ResultSet, Row, RowAccess, Select, Sort, Statement,
};
use crate::schema::{IndexKind, Schema};
use crate::value::{DataType, DocId, Value};

/// What a call is judged to run: the definition the table holds, and the
/// values its body is handed by place -- the arguments in the signature's
/// order, then the claims in theirs, as the parser numbered them.
pub struct Callee {
    pub def: Arc<Definition>,
    pub values: Vec<Value>,
    /// What `slot()` reads where a scheduled statement is called by hand
    /// -- the server's token's, the only caller one has -- the latest slot
    /// of its schedule at or before the call's `now()`; `None` for every
    /// other statement. Such a call marks no slot.
    pub slot: Option<i64>,
    pub(super) asks: Asks,
}

/// What of a definition each run of it is asked ([`Database::callee_kinds`]),
/// known once, as its text is read. A condition it holds beside its body
/// reads no collection, so nearly always its types answer for every run
/// (`condition_asks`); its body reads fields, which a schema change may give
/// another type, and what it compares is asked once until one does
/// ([`Database::body_settled`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Asks {
    pub(super) check: bool,
    /// Its hook's condition.
    pub(super) hook: bool,
    pub(super) body: Compares,
}

impl Asks {
    /// Of a text this build has not read, of which nothing runs.
    pub(super) const UNREAD: Asks = Asks {
        check: true,
        hook: true,
        body: Compares::NOTHING,
    };

    pub(super) fn of(def: &Definition) -> Asks {
        let asks = |e: Option<&Expr>| {
            e.is_some_and(|e| super::kinds::condition_asks(e, &|i| declared(def, i)))
        };
        Asks {
            check: asks(def.check.as_ref()),
            hook: asks(def.hook.as_ref().and_then(|h| h.condition.as_ref())),
            body: Compares::kept(&def.body),
        }
    }
}

/// A call that reads, answered ([`Database::read_call_json`]): its last
/// statement's rows written out as JSON, this many, or its answer.
pub enum CallRead {
    Json(usize),
    Answer(Response),
}

impl Database {
    /// `--call-max-rows`: the rows a call's statements may examine, counted
    /// where a scan, an index or an ordered walk hands them over; past it
    /// the call is refused and its block put back, never answered from the
    /// rows it reached ([`crate::named::CALL_MAX_ROWS`] unless told).
    pub fn set_call_max_rows(&mut self, n: usize) {
        self.call_max_rows = n.max(1);
    }

    /// The call judged, in the order a caller is answered: the statement
    /// (404), the claims it declares (403), the arguments (400), `check`
    /// (400) and whether it can run (409). Nothing of the body runs. The
    /// server asks it under the lock it runs the call under, before it holds
    /// the body to what the token may do (`append-only`), so that refusal
    /// comes after these, as a call's answers are ordered.
    pub fn callee(&self, call: &Call, params: &[Value]) -> Result<Callee> {
        let s = self
            .statements
            .get(&call.name)
            .ok_or_else(|| missing(&call.name))?;
        // A bound statement's values are a row's: the writes it binds run
        // it, never a call, which would run its body with none.
        if let Some((c, events)) = &s.after {
            return Err(Error::Query(format!(
                "statement `{}` is bound after `{}` on `{c}`: the writes it binds run it, and \
                 no call does",
                call.name,
                crate::named::Binding::events_named(*events)
            )));
        }
        // A hook's statement reads its values from an event: called, the
        // server's token's alone, with one as its argument, judged as a
        // delivery is and keeping no key (`hooked_callee`). A token held
        // to a policy meets the 404 a missing one is.
        if s.hook.is_some() {
            return self.hooked_callee(s, call, params);
        }
        // A scheduled statement is the clock's, and the server's token's
        // to run by hand -- a token held to a policy meets the 404 a
        // missing one is (`fennec_http::access`) -- its `slot()` the slot
        // that has come, the call's time truncated to the schedule: the
        // run by hand repeats it under its label and marks nothing, the
        // mark being the clock's.
        let slot = match s.schedule.is_some() {
            true => Some(self.slot_at(&call.name, self.now()?).ok_or_else(|| {
                Error::Query(format!(
                    "statement `{}`'s schedule reads a zone this build's table lacks: no slot \
                     to run it for",
                    call.name
                ))
            })?),
            false => None,
        };
        // Judged by the tree it runs, or, where its text reads as another
        // statement here, by that one's signature: the mark below comes
        // after the claims, the arguments and `check`, as the design orders
        // a call's refusals. A text this build reads as nothing at all --
        // or a process that installed no reader -- holds no claim to judge,
        // and is refused at once.
        let Some(def) = s.tree.as_ref().or(s.misread.as_ref()) else {
            return Err(broken(&call.name, s.broken.as_deref()));
        };
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        let claims = claims(def, call.claims.as_ref(), &ctx)?;
        let mut values = arguments(def, &call.args, &ctx)?;
        values.extend(claims);
        if let Some(check) = &def.check {
            let ctx = EvalCtx {
                params: &values,
                ..ctx
            };
            if eval(check, &mut NoRow, &ctx)? != Value::Bool(true) {
                return Err(Error::Query(format!(
                    "statement `{}`: its `check` does not hold for these arguments",
                    def.name
                )));
            }
        }
        if let Some(why) = &s.broken {
            return Err(broken(&call.name, Some(why)));
        }
        // Only the tree it was defined as runs: a misread one is marked.
        let Some(def) = &s.tree else {
            return Err(broken(&call.name, None));
        };
        Ok(Callee {
            def: Arc::clone(def),
            values,
            slot,
            asks: s.asks,
        })
    }

    /// `call <name> ...`: judged ([`Self::callee`]), then each statement of
    /// the body run with the call's values in the block open, its rows
    /// counted against `--call-max-rows`. The answer is the last
    /// statement's, as PostgreSQL's SQL functions answer theirs: an answer
    /// of every statement would make each guard's rows part of the API.
    pub(super) fn call(&mut self, call: &Call, params: &[Value]) -> Result<Response> {
        let callee = self.callee(call, params)?;
        // A body of reads in a block -- a `/batch`'s line -- reads as it
        // would alone, the block's writes before it among what it reads.
        if !callee.def.writes() {
            return self.read_call(&callee);
        }
        self.run_callee(&callee)
    }

    /// A writing body judged ([`Self::callee`]), run in the block open --
    /// a call's, or a scheduled run's ([`Self::run_slot`]): the one write
    /// loop both run, a scheduled body's out of line where it reads a slot.
    pub(super) fn run_callee(&mut self, callee: &Callee) -> Result<Response> {
        self.callee_kinds(callee)?;
        match callee.slot {
            None => self.run_body(&callee.def.body, &callee.values, None),
            Some(slot) => self.run_slotted(&callee.def.body, &callee.values, slot),
        }
    }

    /// Each statement of `body` run with `values`, its rows counted against
    /// `--call-max-rows`; the answer is the last statement's. `slot`, a
    /// scheduled body's, is handed to each statement's filter
    /// (`due::slot_handed`). Asked once, outside the loops: a call's loop
    /// is the one it was before schedules, no branch a statement, and the
    /// two share one `bounded` (a second was 0.8 KB of the server).
    pub(super) fn run_body(
        &mut self,
        body: &[Statement],
        values: &[Value],
        slot: Option<&Value>,
    ) -> Result<Response> {
        self.bounded(|db| {
            let mut last = Ok(Response::Affected(0));
            match slot {
                None => {
                    for s in body {
                        last = db.run_one(s, values);
                        if last.is_err() {
                            break;
                        }
                    }
                }
                Some(at) => {
                    for s in body {
                        last = db.run_one(&super::due::slot_handed(s, at), values);
                        if last.is_err() {
                            break;
                        }
                    }
                }
            }
            last
        })
    }

    /// Whether the statement `call` names only reads, as the table stands
    /// under the lock this is asked under: `Some(true)` where it reads and
    /// can run, `Some(false)` where its body writes, and `None` where no
    /// statement of that name can run here -- none is there, it is broken,
    /// or its text reads here as another statement -- which the call's
    /// judgment then answers ([`Self::callee`]) wherever it is asked. A
    /// replacement keeps whether a statement writes (its contract), so only
    /// a `drop` and a `create` change the answer, each under the write
    /// lock: asked under a read lock, it holds for as long as that lock.
    pub fn call_reads(&self, call: &Call) -> Option<bool> {
        let s = self.statements.get(&call.name)?;
        if s.broken.is_some() {
            return None;
        }
        s.tree.as_ref().map(|d| !d.writes())
    }

    /// The body of the statement `call` names, for a caller to ask what
    /// it writes -- `--max-memory` holds a call as it holds the writes its
    /// body makes (`fennec_http::over_ceiling`) -- or `None` where no
    /// statement of that name can run here, as [`Self::call_reads`]
    /// answers. Asked under a lock, it holds for as long as that lock.
    pub fn call_body(&self, call: &Call) -> Option<&[Statement]> {
        let s = self.statements.get(&call.name)?;
        if s.broken.is_some() {
            return None;
        }
        s.tree.as_ref().map(|d| &d.body[..])
    }

    /// The read executor: a call judged ([`Self::callee`]) whose body only
    /// reads, each statement of it run as [`Self::query`] runs one, with the
    /// call's values and its rows counted against `--call-max-rows`; the
    /// answer is the last statement's. Over `&Database`, it cannot write: a
    /// body that writes is refused ([`Error::ReadOnly`]), never run here,
    /// for its caller to run it under the write lock or, where writes are
    /// not taken, to refuse it. It opens no block, asks no lease and moves
    /// no counter.
    pub fn read_call(&self, callee: &Callee) -> Result<Response> {
        if callee.def.writes() {
            return Err(Error::ReadOnly(format!(
                "statement `{}` writes, and only a statement that reads runs here",
                callee.def.name
            )));
        }
        self.callee_kinds(callee)?;
        let _bound = Bound::new(self);
        let mut last = Ok(Response::Affected(0));
        for s in &callee.def.body {
            last = self.query(s, &callee.values);
            if last.is_err() {
                break;
            }
        }
        last
    }

    /// [`Self::read_call`], its last statement written straight onto `out`
    /// as JSON where [`Self::query_json`] writes it -- a plain `get` -- and
    /// answered as `read_call` answers it otherwise, `out` as it was. The
    /// statements before it are its guards, read as `query` reads them. A
    /// call's answer is its last statement's, and that one decoded into
    /// values to be written out again cost a call by id a third more than
    /// the `get` it runs, sent alone.
    pub fn read_call_json(&self, callee: &Callee, out: &mut String) -> Result<CallRead> {
        self.read_call_json_within(callee, out, usize::MAX)
    }

    /// [`Self::read_call_json`], its JSON held to `most` bytes of `out` as
    /// [`Self::query_json_within`] holds it.
    pub fn read_call_json_within(
        &self,
        callee: &Callee,
        out: &mut String,
        most: usize,
    ) -> Result<CallRead> {
        let Some((last, guards)) = callee.def.body.split_last() else {
            return self.read_call(callee).map(CallRead::Answer);
        };
        if callee.def.writes() {
            return self.read_call(callee).map(CallRead::Answer);
        }
        self.callee_kinds(callee)?;
        let _bound = Bound::new(self);
        for s in guards {
            self.query(s, &callee.values)?;
        }
        Ok(
            match self.query_json_within(last, &callee.values, out, most)? {
                Some(n) => CallRead::Json(n),
                None => CallRead::Answer(self.query(last, &callee.values)?),
            },
        )
    }

    /// `f` -- a call's body run under the write lock -- with this thread's
    /// rows bounded by `--call-max-rows` ([`ARMED`] set), given back as it
    /// returns and as
    /// a panic unwinds out of it alike -- a request's budget among them,
    /// its rows left as they were before the call: given back only on a return, a hook's panic left the
    /// bound set, and every later statement of the database, a plain `get`
    /// among them, was refused as a call past its rows until it was opened
    /// again -- a connection's panic must unwind alone. [`Bound`]'s work,
    /// for a body that takes the database whole.
    pub(super) fn bounded<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = hold_call(self.call_max_rows);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        end_call(before);
        r.unwrap_or_else(|p| std::panic::resume_unwind(p))
    }

    /// What of a call a json field needs read as written
    /// ([`Database::exactly`]): an argument or a claim of a type keeping a
    /// list of numbers as written -- `json`, `geo`, a list of them -- given
    /// in the text, or the parameter holding them, which is then read as
    /// written whole.
    pub(super) fn call_exactly(&self, c: &Call, out: &mut super::Exactly) {
        let Some(def) = self.statements.get(&c.name).and_then(|s| s.tree.as_deref()) else {
            return;
        };
        // A list parameter as well: `$ids [int]`, read the quick way, was a
        // vector's `f32`s made `[int]`, 16777217 the 16777216 of another
        // row in `id in $ids`. A list of numbers takes a vector of whole
        // `f32`s as the integers written (`Some(true)`, `given_list`).
        let kept = |t: &DataType| match t {
            t if t.holds_numbers() => Some(true),
            t if t.keeps_numbers() || matches!(t, DataType::List(_)) => Some(false),
            _ => None,
        };
        let params: Vec<(&str, Option<bool>)> =
            def.params.iter().map(|p| (&*p.name, kept(&p.ty))).collect();
        let claims: Vec<(&str, Option<bool>)> = def
            .claims
            .iter()
            .map(|c| (c.claim(), kept(&c.ty)))
            .collect();
        exact_args(&c.args, &params, out);
        if let Some(a) = &c.claims {
            exact_args(a, &claims, out);
        }
    }

    /// `statements`: each named statement the database holds, by name.
    pub(super) fn list_statements(&self) -> Response {
        let now = self.clock_for_schedules();
        let rows = (self.statements.iter())
            .map(|s| row(s, false, self.schedule_shown(s, now), self.armed_of(s)))
            .collect();
        Response::Rows(ResultSet {
            columns: columns(false),
            rows,
            ..ResultSet::default()
        })
    }

    /// `describe statement <name>`: its row, its text and what it depends
    /// on beside it. The server's token alone is answered it: a scoped
    /// token is told the statements it may call by `/_whoami`.
    pub(super) fn describe_statement(&self, name: &str) -> Result<Response> {
        let s = self.statements.get(name).ok_or_else(|| missing(name))?;
        let shown = self.schedule_shown(s, self.clock_for_schedules());
        Ok(Response::Rows(ResultSet {
            columns: columns(true),
            rows: vec![row(s, true, shown, self.armed_of(s))],
            ..ResultSet::default()
        }))
    }

    /// Whether the server holds a secret for webhook consumer `s`'s hook
    /// (`armed`, [`Self::hook_armed`]); `None` for a statement taking no
    /// hook.
    pub fn armed_of(&self, s: &super::Stored) -> Option<bool> {
        s.hook.as_deref().map(|h| self.hook_armed(h))
    }

    /// The time a listing computes its schedules' next slots at: read only
    /// where the table holds a schedule, so a listing of statements no
    /// clock runs reads no clock.
    pub fn clock_for_schedules(&self) -> Option<i64> {
        match self.holds_schedules() {
            true => self.now().ok(),
            false => None,
        }
    }

    /// What `callee` compares held to its kinds ([`Database::kinds_held`])
    /// before a call, an event or a run of the clock's runs anything of it: its
    /// `check`, which held, by the types it declares and where it comes to a
    /// comparison, and its body, by the values handed, each where a run may be
    /// refused for it ([`Asks`]). A definition stored before was asked neither,
    /// and a text names a time or none by what it holds.
    ///
    /// Not in [`Self::callee`], whose refusals a scoped token is told as they
    /// are: these name the statement's own literals and fields.
    pub(super) fn callee_kinds(&self, callee: &Callee) -> Result<()> {
        let Callee {
            def, values, asks, ..
        } = callee;
        if let (true, Some(check)) = (asks.check, &def.check) {
            let ctx = EvalCtx {
                params: values,
                registry: &self.registry,
                clock: self.clock,
            };
            condition_kinds(def, "check", check, Some(&mut NoRow), &ctx)?;
        }
        // As a definition of it is asked, by the types its arguments are of:
        // none whose value a run hands it can be refused for.
        let by_types = || {
            let met = self.body_kinds(def, &[], Some(&|i| declared(def, i)));
            met.is_ok_and(|met| met & RUN == 0)
        };
        match !asks.body.any() || self.body_settled(asks.body, by_types) {
            true => Ok(()),
            false => self.body_kinds(def, values, None).map(drop),
        }
    }

    /// Each statement of `def`'s body held to the kinds of the fields it
    /// compares ([`Database::kinds_held`]), `values` its arguments, its claims
    /// and what a binding reads of a row -- none as it is defined, by the type
    /// of each (`declared`). What they met together ([`RUN`]).
    fn body_kinds(
        &self,
        def: &Definition,
        values: &[Value],
        declared: Option<Declared>,
    ) -> Result<u8> {
        let mut met = 0;
        for (i, st) in def.body.iter().enumerate() {
            // The writes a binding is bound to ask it nothing more.
            let (named, once) = (|i| argument(def, i), def.after.is_some());
            met |= (self.kinds_named(st, values, &named, declared, once))
                .map_err(|e| in_body(def, i, e))?;
        }
        Ok(met)
    }

    /// `def`'s comparisons, its conditions' and its body's, held to their kinds
    /// as it is defined, by the type of each parameter, claim and place of a
    /// row it reads.
    fn definition_kinds(&self, def: &Definition) -> Result<()> {
        let ctx = EvalCtx {
            params: &[],
            registry: &self.registry,
            clock: self.clock,
        };
        if let Some(e) = &def.check {
            condition_kinds(def, "check", e, None, &ctx)?;
        }
        if let Some(e) = def.hook.as_ref().and_then(|h| h.condition.as_ref()) {
            condition_kinds(def, "where", e, None, &ctx)?;
        }
        let Some(b) = &def.after else {
            return self
                .body_kinds(def, &[], Some(&|i| declared(def, i)))
                .map(drop);
        };
        self.binding_held(b)
            .map_err(|e| beside_body(def, "where", e))?;
        // The places of a row it reads stand where parameters do.
        let schema = self.collections.get(&b.collection).map(|c| &*c.schema);
        let place = |i: usize| match &*b.places.get(i)?.field {
            "id" => Some(&DataType::Int),
            f => schema?.field(f).map(|f| &f.ty),
        };
        self.body_kinds(def, &[], Some(&place)).map(drop)
    }

    /// Each statement stored that a definition of it would now be refused
    /// for what it compares, or for a name or a function there is none of, in
    /// the refusal's words: stored before it was asked. One a call, the clock
    /// or a hook runs is refused as it runs; one bound to writes goes on as it
    /// did, and is asked here alone, for whoever opens the database to say.
    pub fn miskinded(&self) -> Vec<String> {
        (self.statements.iter())
            .filter(|s| s.broken.is_none())
            .filter_map(|s| s.tree.as_deref())
            .filter_map(|def| self.definition_kinds(def).err())
            .map(|e| match e {
                Error::Query(why) => why,
                e => e.to_string(),
            })
            .collect()
    }

    /// What a definition's body is held to against the schema, beside its
    /// dependencies ([`Definition::depends`]): each field a statement of it
    /// writes or filters on, and each column a join of it names, held by its
    /// collection, and compared with its own kind alone, and -- where the body
    /// writes, so that every call runs under the write lock -- each statement's
    /// rows narrowed by an index or an ordered walk, unless the definition says
    /// `scans`: a body that walks a collection would walk it at every call every
    /// granted token makes, every other writer waiting. `--call-max-rows` bounds
    /// what one call may cost; this keeps the cost out of the definitions that
    /// never meant it.
    pub(super) fn body_checked(&self, def: &Definition) -> Result<()> {
        let schema_of = |c: &str| self.collections.get(c).map(|c| &*c.schema);
        self.definition_kinds(def)?;
        let handed = match &def.after {
            Some(b) => b.places.len(),
            None => def.params.len() + def.claims.len(),
        };
        let holes = vec![Value::Null; handed];
        for (i, st) in def.body.iter().enumerate() {
            let at = |why: String| in_body(def, i, Error::Query(why));
            if let Statement::Select(Select { flat: Some(f), .. }) = st {
                let names = f.names.as_deref().map_or(Ok(()), |n| self.join_names(n));
                names.map_err(|e| in_body(def, i, e))?;
            }
            let Some((c, filter, pick)) = shape(st) else {
                if let Statement::Put { collection: c, .. } = st {
                    if let Some(name) = schema_of(c).and_then(|s| unheld(s, st)) {
                        return Err(at(format!("`{c}` holds no field `{name}`")));
                    }
                }
                continue;
            };
            // `slot()` is a constant of a run, handed to the plan as a value
            // (`run_slotted`): a hole here, as a parameter is.
            let folded;
            let filter = match (&def.schedule, filter) {
                (Some(_), Some(f)) => {
                    let mut f = f.clone();
                    super::due::slot_folded(&mut f, &Value::Null);
                    folded = f;
                    Some(&folded)
                }
                (_, f) => f,
            };
            let Some(schema) = schema_of(c) else {
                continue;
            };
            if let Some(name) = unheld(schema, st) {
                return Err(at(format!("`{c}` holds no field `{name}`")));
            }
            if def.writes() && !def.scans && !narrowed(schema, st, filter, pick, &holes) {
                return Err(at(format!(
                    "no index narrows the rows it reads of `{c}`, so every call would walk the \
                     collection under the write lock: index what it filters on, or say `scans`"
                )));
            }
        }
        Ok(())
    }

    /// What the statements running on this thread may still examine -- a
    /// call's, a request's ([`examined_at_most`]) -- `usize::MAX` outside
    /// both.
    #[inline]
    pub(super) fn call_room(&self) -> usize {
        match ARMED.load(Relaxed) {
            false => usize::MAX,
            true => LEFT.get(),
        }
    }

    /// `n` rows a statement examined, charged to the budget of this
    /// thread, if one holds it: a call's (`--call-max-rows`) or a
    /// request's (`--request-max-rows`).
    #[inline]
    pub(super) fn examine(&self, n: usize) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        super::room::holds_more()?;
        if !ARMED.load(Relaxed) {
            return Ok(());
        }
        charged(n)
    }

    /// What each row a budget holds costs past its own charge where a pass
    /// walks `c`'s rows by id, in rows: the id index's array has a slot for
    /// every id between two rows, and the walk looks at each
    /// (`docs/design/quotas.md#ids-far-apart`). None where no budget holds.
    pub(super) fn apart(&self, c: &super::Collection) -> usize {
        match self.call_room() {
            usize::MAX => 0,
            _ => c.store.id_slots() / c.store.len().max(1) / SLOTS,
        }
    }

    /// The rows each row of a pass is charged besides its own for what it is
    /// asked, in the units of [`super::weigh`]: worked out once a pass,
    /// before it runs, and none where no budget holds.
    #[inline]
    pub(super) fn weight(&self, units: impl FnOnce() -> usize) -> usize {
        match self.call_room() {
            usize::MAX => 0,
            _ => super::weigh::past(units()),
        }
    }

    /// `rows` rows charged what each is asked besides ([`Self::weight`]).
    #[inline]
    pub(super) fn weighed(&self, rows: usize, units: impl FnOnce() -> usize) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        super::room::holds_more()?;
        match self.weight(units) {
            0 => Ok(()),
            each => self.examine(rows.saturating_mul(each)),
        }
    }

    /// A walk of `ix`'s graph over a beam `ef` wide, or the `want` rows
    /// asked for, charged before it is taken
    /// (`docs/design/quotas.md#a-near-by-its-beam`).
    pub(super) fn walks(
        &self,
        ix: &super::VectorIndex,
        ef: Option<usize>,
        want: usize,
    ) -> Result<()> {
        let beam = ef.unwrap_or(ix.spec.ef_search).max(want);
        self.examine(super::weigh::walk(ix, beam))
    }

    /// The parameters `stmt` reads more than once, charged each time past
    /// the first before anything is planned
    /// (`docs/design/quotas.md#a-parameter-read-again`).
    #[inline]
    pub(super) fn repeats(&self, stmt: &Statement, params: &[Value]) -> Result<()> {
        match self.call_room() {
            usize::MAX => Ok(()),
            _ => self.examine(super::weigh::repeated(stmt, params)),
        }
    }

    /// `examine`, for a query that says what it reads as it reads it, where
    /// a budget holds this thread's statements; nothing where none does, and
    /// the query counts nothing.
    pub(super) fn budgeted<'a>(
        &self,
        examine: &'a impl Fn(usize) -> Result<()>,
    ) -> crate::text::Charge<'a> {
        (self.call_room() != usize::MAX).then_some(examine)
    }

    /// The budget holding this thread's statements, if one does, told what a
    /// ranked query does besides reading rows
    /// (`docs/design/quotas.md#a-wide-query`).
    pub(super) fn worked(&self) -> crate::text::Work<'static> {
        (self.call_room() != usize::MAX).then_some(&Worked)
    }

    /// Whether a facet over a set of `rows` tests an index's `entries`, of
    /// `values` distinct values, against it, rather than read the set's own
    /// rows: only where that is the less work. Over a million rows of
    /// twelve fields, a row's read took 96 ns, an entry's test 0.85 and a
    /// value read back off its key 52 to 97: a set of 1 000 rows walked
    /// every entry, 0.86 ms, for what its rows tell in 0.1.
    pub(super) fn entries_pay(&self, rows: u64, entries: usize, values: usize) -> bool {
        rows.saturating_sub(values as u64) >= entries as u64 / ENTRIES_A_ROW
    }

    /// What testing an index's `entries`, of `values` distinct ones, against
    /// a set of `rows` is charged: the rows read in the time it takes, a
    /// value each beside them, and never more than the set. Charged each
    /// entry, four facets over 10 000 rows of 90 000 were refused at the
    /// bound a call has unless told; charged the set, eight over 20 000 of
    /// 100 000 were, for what takes 0.8 ms.
    pub(super) fn entries_cost(&self, rows: u64, entries: usize, values: usize) -> usize {
        (entries / ENTRIES_A_ROW as usize + values).min(rows as usize)
    }
}

/// What a budget leaves uncharged, all its statements together, of what its
/// ranked queries do besides reading rows: their text and the rows asked how
/// a word is spelled, and the dictionary walked for the words `fuzzy` reads.
#[derive(Clone, Copy)]
struct Spare {
    rows: u32,
    walks: u32,
}

/// A query of some 25 words, of an index holding their prefixes too, read
/// twice, by its ranking and `highlight()`: 0.4 ms, and 30 over a
/// dictionary of a million words. Left out of each statement instead, a
/// `/batch` of two hundred ran 4.2 s within 5 000 rows.
const SPARE: Spare = Spare {
    rows: 4_096,
    walks: 64,
};

/// This thread's budget, told of that work: what is past [`SPARE`] comes out
/// of its rows.
struct Worked;

impl crate::text::charge::Budget for Worked {
    fn work(&self, rows: usize) -> Result<()> {
        let mut spare = SPARED.get();
        let past = off(&mut spare.rows, rows);
        SPARED.set(spare);
        charged(past)
    }

    fn walks(&self, n: usize, rows: usize) -> Result<()> {
        let mut spare = SPARED.get();
        let past = off(&mut spare.walks, n);
        SPARED.set(spare);
        charged(past.saturating_mul(rows))
    }
}

/// `n` taken off `spare`: how many are past it.
fn off(spare: &mut u32, n: usize) -> usize {
    let free = n.min(*spare as usize);
    *spare -= free as u32;
    n - free
}

/// The empty slots of the id index's array a walk of a collection's ids
/// passes in the time a row is scanned: 0.35 ns each where the array is in
/// memory, ten times that where it is not.
const SLOTS: usize = 128;

/// The values of an `in` list a row's is compared with in the time a row is
/// read, 2.3 to 5.3 ns each: a unit of a row's weight.
const VALUES: usize = super::weigh::ROW;

/// Whether a budget holds this thread's statements.
pub(crate) fn is_held() -> bool {
    ARMED.load(Relaxed) && LEFT.get() != usize::MAX
}

/// The units ([`super::weigh`]) of what a row's own values take that its
/// charge covers, each pass over the rows for itself: a kilobyte of its
/// texts read, folded and searched once.
const OWN: usize = 320;

/// The units under which what a row's paths take is not told: half its own,
/// a few paths a few members in, asked of each row in one comparison.
pub(super) const FEW: usize = OWN / 2;

/// `n` values of a list compared with a row's one at a time, charged past
/// the row's own charge, which covers the first [`VALUES`] of one list, and
/// what every list of the row leaves so past [`OWN`].
#[inline]
pub(crate) fn compared(row: DocId, n: usize) -> Result<()> {
    let rows = (n / VALUES).saturating_sub(1);
    if rows > 0 {
        asked(rows)?;
    }
    match n - rows * VALUES {
        0..8 => Ok(()),
        n => told(row, n),
    }
}

/// `n` rows charged by a test as it is asked of one: refused, the budget is
/// spent whole, for a test whose refusal is taken for a row it does not
/// pass (`highlight()`'s, asking how a word is spelled), which is refused at
/// the next row charged.
#[inline]
pub(super) fn asked(n: usize) -> Result<()> {
    charged(n).inspect_err(|_| {
        LEFT.set(0);
        SPARED.set(Spare { rows: 0, walks: 0 });
    })
}

/// `units` more of what `row`'s own values take, which only reading them
/// tells: a text searched, joined, copied into an expression, a path's walk
/// of its json (`docs/design/quotas.md#a-rows-own-bytes`). The first
/// [`OWN`] of a row are its own charge's, and past them it is charged the
/// rows read in the time, before the work where its length says it. Asked
/// only of values long enough to matter, so that a row of ordinary ones
/// counts nothing.
#[inline(never)]
pub(crate) fn told(row: DocId, units: usize) -> Result<()> {
    if !is_held() {
        return Ok(());
    }
    let had = match TOLD.get() {
        (last, had) if last == row => had,
        _ => 0usize,
    };
    let now = had.saturating_add(units);
    let rows = now.saturating_sub(OWN) / super::weigh::ROW;
    TOLD.set((row, now - rows * super::weigh::ROW));
    match rows {
        0 => Ok(()),
        n => asked(n),
    }
}

/// The row told of last let go of: the next is another, whatever its id.
#[inline]
pub(super) fn afresh() {
    TOLD.set((0, 0));
}

/// The bytes past which a value copied is told of: what a shorter one takes
/// is that of the names and operators beside it, and telling of each from
/// 256 on was 5% of a scan by `len` of texts of 300.
const LONG: usize = 1024;

/// `v`, a value of `row` an expression copied, told where it is long: any
/// other goes back as it came, where a refusal beside it in one `Result` of
/// the two had it moved, 43 instructions of each field an expression reads.
#[inline(always)]
pub(super) fn copied(row: DocId, v: Result<Value>) -> Result<Value> {
    match &v {
        Ok(Value::Text(t)) if t.len() < LONG => v,
        Ok(Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_)) => v,
        _ => told_copy(row, v),
    }
}

/// Out of line, so that a number or a name asks its tag alone, or its length.
#[inline(never)]
fn told_copy(row: DocId, v: Result<Value>) -> Result<Value> {
    let units = v.as_ref().map_or(0, super::weigh::copied);
    if units >= LONG / 64 && is_held() {
        told(row, units)?;
    }
    v
}

/// `v`, held until the statement is answered, charged where it is long: a
/// row for 128 bytes, from half a kilobyte on. What time is left of a row's
/// own charge ([`OWN`]) is not memory's.
#[inline]
pub(super) fn kept(v: &Value) -> Result<()> {
    match v {
        Value::Text(t) if t.len() < 512 => Ok(()),
        Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(()),
        v => kept_long(v),
    }
}

#[inline(never)]
fn kept_long(v: &Value) -> Result<()> {
    match super::weigh::copied(v) / 2 {
        0..4 => Ok(()),
        _ if !is_held() => Ok(()),
        rows => asked(rows),
    }
}

/// What putting rows in order takes under a budget, told as their keys are
/// read (`docs/design/quotas.md#a-pages-keys`): what comparing them does, by
/// their length, and the memory they are held in.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Ordered {
    rows: usize,
    /// The comparisons all the rows take: two each to pick a page out, and
    /// each of the page's the logarithm of its length to put it in order.
    asks: usize,
    read: usize,
    paid: usize,
    /// The rows read since the last sample, and the bytes of their keys.
    due: (usize, usize),
}

#[cfg(not(target_arch = "wasm32"))]
impl Ordered {
    /// The rows of a run put in order to say how far two are the same.
    const SAMPLE: usize = 32;

    pub fn new(rows: usize, k: usize) -> Ordered {
        let page = k.min(rows);
        let log = page.checked_ilog2().unwrap_or(0) as usize;
        Ordered {
            rows: rows.max(1),
            asks: rows.saturating_mul(2).saturating_add(page * log),
            read: 0,
            paid: 0,
            due: (0, 0),
        }
    }

    /// `rows` more rows read, the last in `flat`, their keys' values with
    /// `bytes` beside them, each charged what comparing it with others takes:
    /// as far as two that come one after the other are the same, which is all
    /// that two are read for. Those are found by [`Self::SAMPLE`] of a run of
    /// the rows put in order, wherever in the run they stood: compared with
    /// the row it was read after, one of two prefixes a row's number chose was
    /// found the same as none. A run is [`super::READ`] of them, or what is
    /// left at the `last`, however few long texts are read at a time. None are
    /// where keys as long, the same to their end, are a row's own: a page of
    /// names sampled was 3% of it.
    pub fn compared(
        &mut self,
        flat: &[Value],
        keys: &[super::OrderKey],
        (rows, bytes): (usize, usize),
        last: bool,
    ) -> Result<()> {
        self.read += rows;
        self.due = (self.due.0 + rows, self.due.1.saturating_add(bytes));
        if self.due.0 < super::READ && !last {
            return Ok(());
        }
        let (due, bytes) = std::mem::take(&mut self.due);
        let by = match keys.iter().any(|k| k.2.coll.is_some()) {
            true => 4,
            false => 16,
        };
        let most = (bytes / due.max(1) / by).saturating_mul(self.asks / self.rows);
        if super::weigh::past(most) == 0 {
            return Ok(());
        }
        let n = keys.len().max(1);
        let all = flat.len() / n;
        let mut left = due;
        while left > 0 {
            // Those of them let go of since are as those that were kept.
            let (of, end) = (left.min(super::READ), all.saturating_sub(due - left));
            left -= of;
            let from = end.saturating_sub(of.max(Self::SAMPLE));
            let take = (end - from).min(Self::SAMPLE);
            if take < 2 {
                break;
            }
            let row = |i: usize| &flat[(from + i) * n..(from + i) * n + n];
            // One of each equal part of them, no row's number saying which.
            let (part, mut at) = ((end - from) / take, [0usize; Self::SAMPLE]);
            for (i, at) in at[..take].iter_mut().enumerate() {
                // In 64 bits, which a phone's `usize` may not hold.
                let mixed = (from + i) as u64;
                let mixed = mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
                *at = i * part + (mixed % part as u64) as usize;
            }
            at[..take].sort_unstable_by(|a, b| super::rank::<2>(keys, row(*a), row(*b)));
            let mut units = 0usize;
            for both in at[..take].windows(2) {
                for ((a, b), key) in row(both[0]).iter().zip(row(both[1])).zip(keys) {
                    units += super::weigh::compared(a, b, key.2);
                    if a.cmp_value(b).is_ne() {
                        break;
                    }
                }
            }
            let each = units.saturating_mul(self.asks) / self.rows / (take - 1);
            charged(of * super::weigh::past(each))?;
        }
        Ok(())
    }

    /// `bytes` of keys and their texts held: past [`super::ROOM`], a row for
    /// 128 of them, less 256 for each row read.
    pub fn held(&mut self, bytes: usize) -> Result<()> {
        let past = bytes.saturating_sub(super::ROOM);
        let owed = (past / 128).saturating_sub(2 * self.read);
        let more = owed.saturating_sub(self.paid);
        self.paid += more;
        charged(more)
    }
}

/// The slots of `env` an expression over row `row` names, each as often as
/// `uses` says, told where what they hold is long: each a copy.
#[inline(always)]
pub(super) fn slots(row: DocId, uses: &[(usize, usize)], env: &[Value]) -> Result<()> {
    // Asked of each group's row as it is made.
    #[cfg(target_arch = "wasm32")]
    super::room::holds_more()?;
    // A name's length alone is asked, and the rest where one is long.
    let short = |&(at, _): &(usize, usize)| match env.get(at) {
        Some(Value::Text(t)) => t.len() < LONG,
        v => !matches!(
            v,
            Some(Value::List(_) | Value::Object(_) | Value::Vector(_))
        ),
    };
    match uses.iter().all(short) {
        true => Ok(()),
        false => told_slots(row, uses, env),
    }
}

#[inline(never)]
fn told_slots(row: DocId, uses: &[(usize, usize)], env: &[Value]) -> Result<()> {
    let units = uses.iter().fold(0usize, |n, &(at, times)| {
        let each = env.get(at).map_or(0, super::weigh::copied);
        n.saturating_add(each.saturating_mul(times))
    });
    match units {
        0..16 => Ok(()),
        n => told(row, n),
    }
}

/// A text of `len` bytes made of two joined, told as the row's told of last:
/// what is long is so by a value of its row, which was told itself as it was
/// read, or by a parameter's, which every row is charged. It does not know
/// the row it is asked of, and handing it down was 2% of every row an
/// expression is worked out of.
#[inline(always)]
pub(crate) fn made(len: usize) -> Result<()> {
    match len > 2 * LONG {
        true => told_made(len),
        false => Ok(()),
    }
}

#[inline(never)]
fn told_made(len: usize) -> Result<()> {
    told(TOLD.get().0, len / 64)
}

/// Whether a function's arguments hold a text to tell of ([`handed`]).
#[inline(always)]
pub(crate) fn is_long(args: &[Value]) -> bool {
    (args.iter()).any(|v| matches!(v, Value::Text(t) if t.len() > 2 * LONG))
}

/// The texts of a function's arguments, which it reads whole whatever it
/// makes of them, told as [`made`] is. Out of its caller's line, which asks
/// whether there is one: each asked for itself was 1.5% of a `lower` over
/// titles.
#[inline(never)]
pub(crate) fn handed(args: &[Value]) -> Result<()> {
    (args.iter().filter_map(|v| v.as_text())).try_for_each(|t| made(t.len()))
}

/// `e`, evaluated once a statement and over no row -- the vector `near`
/// takes, a document's value, an argument -- charged what it weighs before
/// it is, where a budget holds: nothing for a value or a parameter.
#[inline]
pub(super) fn once(e: &Expr, ctx: &EvalCtx) -> Result<()> {
    if matches!(e, Expr::Lit(_) | Expr::Param(_)) || !is_held() {
        return Ok(());
    }
    let units = super::weigh::Scale::new(ctx.params).weigh(e);
    charged(super::weigh::past(units))
}

/// The next [`crate::query::PAIRS`] pairs of a `case`, told what they weigh
/// as they are reached: weighed whole before it ran, a `case` of a hundred
/// whose rows met the first was charged sixty rows each for one comparison;
/// and each eight's first rows let go of, ten thousand of `when false` were
/// one row's for 160 us.
#[inline]
pub(crate) fn branches(row: DocId, next: &[[Expr; 2]], ctx: &EvalCtx) -> Result<()> {
    let mut by = super::weigh::Scale::new(ctx.params);
    // Weighed at each row too, two units a pair.
    let units = (next.iter().flatten()).fold(2 * next.len(), |n, e| n.saturating_add(by.weigh(e)));
    told(row, units)
}

/// `n` rows off this thread's budget, if one holds it.
#[inline]
fn charged(n: usize) -> Result<()> {
    let left = LEFT.get();
    if left != usize::MAX {
        if n > left {
            return Err(past_rows());
        }
        LEFT.set(left - n);
    }
    Ok(())
}

/// The entries of an index tested against a set in the time one of its rows
/// is read ([`Database::entries_pay`]): 113 as measured, and past it, so
/// that reading the rows is never the slower way.
const ENTRIES_A_ROW: u64 = 128;

/// Whether this thread runs a call's body (or a write-bound statement's
/// runs), whose budget the runs it wakes share: anywhere else -- a request
/// of a scoped token among them -- they take one of their own.
pub(super) fn in_call() -> bool {
    ARMED.load(Relaxed) && CAP.get().1 == Of::Call
}

/// What sets the rows of a request and of a call, as the refusal past them
/// says: a server's flags.
#[cfg(not(target_arch = "wasm32"))]
const SET_BY: [&str; 2] = ["--request-max-rows", "--call-max-rows"];

/// The same in a Durable Object's module, which has no flags (`json::CEILING`):
/// its class sets a request's, and nothing sets a call's
/// ([`crate::named::CALL_MAX_ROWS`], [`hold_call`]).
#[cfg(target_arch = "wasm32")]
const SET_BY: [&str; 2] = ["limits.rows", "whatever limits.rows says"];

/// A statement past its thread's budget: a query error naming the bound
/// and what sets it, the block it ran in put back by whoever opened it.
#[cold]
#[inline(never)]
fn past_rows() -> Error {
    let [request, call] = SET_BY;
    match CAP.get() {
        (n, Of::Request) => Error::Query(format!(
            "a request examines at most {n} rows ({request}), and this one reached for more: \
             index what it filters, orders, counts or facets on, or narrow it; nothing it \
             wrote landed"
        )),
        (n, _) => Error::Query(format!(
            "a call examines at most {n} rows ({call}), and this one reached for more: \
             nothing it wrote landed"
        )),
    }
}

/// Whose rows a thread's budget counts: what its refusal names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    /// No budget: the thread's rows are counted by none.
    Nothing,
    /// A call's body, a scheduled run's, a write-bound statement's runs or
    /// a webhook event's: `--call-max-rows`.
    Call,
    /// A request of a scoped token: `--request-max-rows`.
    Request,
}

thread_local! {
    /// The rows the statements running on this thread may still examine,
    /// `usize::MAX` outside a budget: `--call-max-rows` as a call's body
    /// starts ([`Bound`], `Database::bounded`), `--request-max-rows` as a
    /// scoped token's request does ([`examined_at_most`]), each given back
    /// as it ends -- so a call's rows come out of its own budget, never the
    /// request's it runs in. The thread's, not the database's: a call that
    /// reads runs under the read lock beside other reads -- a plain `get`,
    /// another call -- which a bound held in the database would charge, or
    /// refuse.
    static LEFT: Cell<usize> = const { Cell::new(usize::MAX) };
    /// What this thread's budget still leaves uncharged ([`Worked`]): taken,
    /// given back and carried as [`LEFT`] is.
    static SPARED: Cell<Spare> = const { Cell::new(SPARE) };
    /// The row whose own values were told of last, and their units not yet
    /// charged ([`told`]).
    static TOLD: Cell<(DocId, usize)> = const { Cell::new((0, 0)) };
    /// The bound [`LEFT`] counts down from, and whose it is: what a refusal
    /// names. Read only by one, and by [`in_call`].
    static CAP: Cell<(usize, Of)> = const { Cell::new((usize::MAX, Of::Nothing)) };
    /// Inside [`examined_across`], the rows the request's last run left,
    /// `usize::MAX` before its first, and what it left uncharged; `None`
    /// outside.
    static CARRIED: Cell<Option<(usize, Spare)>> = const { Cell::new(None) };
}

/// Whether a budget, a call's or a request's, was ever taken in the
/// process: until one is, a statement asks nothing more of them -- one
/// relaxed load a pass -- and from then on its own thread's rows left
/// ([`LEFT`], `usize::MAX` outside a budget). Set once and never cleared,
/// so after the first it is only read and its line stays in every core's
/// cache: a count of the budgets alive, bumped up and down by every scoped
/// request, made the line move between the connection threads at each of
/// them, and every statement's load of it miss -- +76 to +125 ns a
/// request of 1.7 us on six and eight threads in a stand-alone model,
/// where a flag read and never written cost nothing
/// (`docs/design/quotas.md#a-requests-rows`). The
/// process's, not a database's: a request's budget is taken before its
/// database is known to the engine, and a tenant node's requests reach
/// many databases.
static ARMED: AtomicBool = AtomicBool::new(false);

/// This thread's budget before [`hold`] replaced it, given back by
/// [`give_back`].
#[derive(Clone, Copy)]
struct Held {
    left: usize,
    spare: Spare,
    cap: (usize, Of),
}

/// This thread's budget set to `left` of `cap` rows of `of`'s and to
/// `spare`, [`ARMED`] set if it was not; the one it replaces handed back.
fn hold(left: usize, spare: Spare, cap: usize, of: Of) -> Held {
    // Read before it is written: written by every budget, the line moved
    // as a count's did.
    if !ARMED.load(Relaxed) {
        ARMED.store(true, Relaxed);
    }
    // What a row was told of is no other budget's.
    afresh();
    Held {
        left: LEFT.replace(left),
        spare: SPARED.replace(spare),
        cap: CAP.replace((cap, of)),
    }
}

/// A call's budget: `rows` of its own, given back by [`end_call`].
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn hold_call(rows: usize) -> Held {
    hold(rows, SPARE, rows, Of::Call)
}

/// [`hold_call`]'s budget put back.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn end_call(h: Held) {
    give_back(h);
}

/// In a Durable Object's module a call's rows are its request's too, where
/// the request is held to any ([`examined_at_most`]): the fewer of `rows` and
/// of what the request has left, and what it read comes off the request's as
/// it ends. A server hands a request its rows back whole, a call held to
/// `--call-max-rows` on one of many threads; an object has one, which a
/// `/batch` of calls holding a budget each would keep as many times as it has
/// lines.
#[cfg(target_arch = "wasm32")]
fn hold_call(rows: usize) -> Held {
    let left = LEFT.get();
    if left == usize::MAX {
        return hold(rows, SPARE, rows, Of::Call);
    }
    let reach = left.min(rows);
    let (cap, of) = match reach < rows {
        true => CAP.get(),
        false => (rows, Of::Call),
    };
    // The request's rows past the call's reach, which its own rest is added to
    // as it ends: never `usize::MAX`, by which `end_call` tells the two apart.
    Held {
        left: left - reach,
        ..hold(reach, SPARED.get(), cap, of)
    }
}

/// [`hold_call`]'s budget put back, the request's less what the call read.
#[cfg(target_arch = "wasm32")]
fn end_call(h: Held) {
    give_back(match h.left {
        usize::MAX => h,
        past => Held {
            left: past + LEFT.get(),
            spare: SPARED.get(),
            ..h
        },
    });
}

/// What [`hold`] replaced put back.
fn give_back(h: Held) {
    LEFT.set(h.left);
    SPARED.set(h.spare);
    CAP.set(h.cap);
}

/// A call's body reading over a database, its rows bounded on this thread
/// by `--call-max-rows`, given back as it is dropped -- on a return and on a panic unwinding
/// out of the body alike.
struct Bound(Held);

impl Bound {
    fn new(db: &Database) -> Self {
        Bound(hold_call(db.call_max_rows))
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        end_call(self.0);
    }
}

/// `--request-max-rows`: the rows the statements of one request may
/// examine on this thread, counted where a call's are and refused past
/// them as a call's are (`past_rows`), until the guard is dropped -- on a
/// return and on a panic unwinding alike -- when the budget the thread
/// held before is given back. A call run inside it is held to its own
/// `--call-max-rows` alone, and gives the request back the rows it had.
/// `0` holds nothing: no budget is taken, and the request's statements ask
/// nothing more than they did.
/// Inside [`examined_across`], it starts from the rows the request's run
/// before it left.
#[must_use = "the budget is given back as the guard is dropped"]
pub fn examined_at_most(rows: usize) -> Examined {
    if rows == 0 {
        return Examined(None);
    }
    let (left, spare) = CARRIED.get().unwrap_or((rows, SPARE));
    Examined(Some(hold(left.min(rows), spare, rows, Of::Request)))
}

/// A request's budget, held on this thread until it is dropped
/// ([`examined_at_most`]).
pub struct Examined(Option<Held>);

impl Drop for Examined {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            // Inside `examined_across`: what this run left, the next's.
            if CARRIED.get().is_some() {
                CARRIED.set(Some((LEFT.get(), SPARED.get())));
            }
            give_back(h);
        }
    }
}

/// The runs of one request -- a `Fennec-Wait` write's, run again as the
/// rows it waits for may have come -- held to one `--request-max-rows`
/// between them, until the guard is dropped: each [`examined_at_most`]
/// taken on this thread inside it starts from the rows the one before it
/// left. Given a budget each, a write held 30 s ran a scan of the bound at
/// every wake, its rows charged to no one.
#[must_use = "the runs share a budget until the guard is dropped"]
pub fn examined_across() -> Across {
    Across(CARRIED.replace(Some((usize::MAX, SPARE))))
}

/// The runs of one request held to one budget ([`examined_across`]).
pub struct Across(Option<(usize, Spare)>);

impl Drop for Across {
    fn drop(&mut self) {
        CARRIED.set(self.0);
    }
}

/// The bound of the request's budget this thread holds, 0 outside one --
/// a call's, which a request's runs never take, among them: what a look
/// made for it elsewhere ([`examined_at_most`] on another thread) is held
/// to.
pub fn request_bound() -> usize {
    match CAP.get() {
        (n, Of::Request) => n,
        _ => 0,
    }
}

/// A statement no database holds, or one a scoped token is not granted:
/// the same words for both ([`crate::named`]).
fn missing(name: &str) -> Error {
    Error::NotFound(format!("statement `{name}`"))
}

/// A statement that cannot run: 409, with why.
pub(super) fn broken(name: &str, why: Option<&str>) -> Error {
    Error::Exists(format!(
        "statement `{name}` is broken: {}",
        why.unwrap_or("its text did not read")
    ))
}

/// A constant of a call: a literal, a parameter or an expression of them.
fn value_of(e: &Expr, ctx: &EvalCtx) -> Result<Value> {
    match e {
        Expr::Lit(v) => Ok(v.clone()),
        e => {
            once(e, ctx)?;
            eval(e, &mut NoRow, ctx)
        }
    }
}

/// `{a: 1, b: 2}` or `$n`'s object: its members by name.
fn named(args: &Args, ctx: &EvalCtx, what: &str) -> Result<Vec<(String, Value)>> {
    match args {
        Args::None => Ok(Vec::new()),
        Args::Named(pairs) => pairs
            .iter()
            .map(|(k, e)| Ok((k.clone(), value_of(e, ctx)?)))
            .collect(),
        Args::Param(i) => match ctx.params.get(*i) {
            Some(Value::Object(members)) => Ok(members.clone()),
            Some(Value::Null) => Ok(Vec::new()),
            Some(other) => Err(Error::Query(format!(
                "`${}` holds the {what} by name, an object; it is {}",
                i + 1,
                other.type_name()
            ))),
            None => Err(Error::Query(format!("`${}` is not given", i + 1))),
        },
        Args::Placed(..) => Err(Error::Query(format!(
            "the {what} are given by name, not by place"
        ))),
    }
}

/// The claims `def` declares, read from what the call carries -- the
/// token's claims a scoped call is bound with, or `as {...}` from the
/// server's token -- each held to its declared type. A claim missing, or
/// held as `null`, `""`, an empty list or a value of another type, is a
/// claim the caller lacks, and the call is refused (403) rather than run
/// with that value in place: a filter with a hole in it would match rows it
/// was never meant to, as a policy rule naming such a claim does not apply.
fn claims(def: &Definition, given: Option<&Args>, ctx: &EvalCtx) -> Result<Vec<Value>> {
    if def.claims.is_empty() {
        return Ok(Vec::new());
    }
    let carried = match given {
        Some(a) => named(a, ctx, "claims")?,
        None => Vec::new(),
    };
    claims_from(def, &carried)
}

/// Whether `carried` -- a token's claims -- holds every claim `def`
/// declares, as a call judges them ([`claims`]): what MCP asks before it
/// lists a statement's tool, so a token that may never call it is told
/// nothing of its arguments.
pub fn claims_carried(def: &Definition, carried: &[(String, Value)]) -> bool {
    claims_from(def, carried).is_ok()
}

/// [`claims`] of the claims a call carries, evaluated.
fn claims_from(def: &Definition, carried: &[(String, Value)]) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(def.claims.len());
    for c in &def.claims {
        let lacks = || {
            Error::Denied(format!(
                "statement `{}` reads the caller's `{}` claim, as {}, and the call carries no \
                 such claim",
                def.name,
                c.claim(),
                c.ty
            ))
        };
        let v = carried
            .iter()
            .find(|(k, _)| k == c.claim())
            .map(|(_, v)| v.clone())
            .ok_or_else(lacks)?;
        if !usable(&v, true) {
            return Err(lacks());
        }
        let v = v.coerce(&c.ty).map_err(|_| lacks())?;
        // A list claim's every value names someone, or none is taken.
        if let Value::List(items) = &v {
            if items.is_empty() || !items.iter().all(|i| usable(i, false)) {
                return Err(lacks());
            }
        }
        // Spread after `in` on every call, as a policy's rule spreads one:
        // refused past the bound a policy holds it to, never cut to it.
        let n = match &v {
            Value::List(items) => items.len(),
            Value::Vector(items) => items.len(),
            _ => 0,
        };
        if n > MAX_CLAIM_VALUES {
            return Err(Error::Denied(format!(
                "statement `{}` reads the caller's `{}` claim, a list of at most {} values, and \
                 the call carries {n}",
                def.name,
                c.claim(),
                MAX_CLAIM_VALUES
            )));
        }
        out.push(v);
    }
    Ok(out)
}

/// Whether a claim's value names anyone: a text with something in it, a
/// number, a truth or a time, or a list of those -- never `null`, `""`, an
/// object or an empty list, as the policy's rules read one.
fn usable(v: &Value, list: bool) -> bool {
    match v {
        Value::Text(t) => !t.is_empty(),
        Value::Int(_) | Value::Bool(_) | Value::Timestamp(_) => true,
        Value::Float(f) => f.is_finite(),
        Value::List(items) => list && !items.is_empty() && items.iter().all(|i| usable(i, false)),
        Value::Vector(v) => list && !v.is_empty(),
        _ => false,
    }
}

/// The arguments matched to the signature and read by each parameter's
/// type, as a document's field of that type reads a value: one missing,
/// extra, given twice, `null` where it has no default, or of a type its
/// parameter refuses is a query error naming it (400).
fn arguments(def: &Definition, args: &Args, ctx: &EvalCtx) -> Result<Vec<Value>> {
    let refused = |why: String| Error::Query(format!("statement `{}`: {why}", def.name));
    let mut given: Vec<Option<Value>> = vec![None; def.params.len()];
    let by_name = match args {
        Args::Placed(p, n) => {
            if p.len() > def.params.len() {
                return Err(refused(format!(
                    "it takes {} arguments, and {} were given",
                    def.params.len(),
                    p.len()
                )));
            }
            for (slot, e) in given.iter_mut().zip(p) {
                *slot = Some(value_of(e, ctx)?);
            }
            let n = n
                .iter()
                .map(|(k, e)| Ok((k.clone(), value_of(e, ctx)?)))
                .collect::<Result<Vec<_>>>()?;
            n
        }
        a => named(a, ctx, "arguments")?,
    };
    for (k, v) in by_name {
        let Some(at) = def.params.iter().position(|p| p.name == k) else {
            return Err(refused(format!("it takes no argument `{k}`")));
        };
        if given[at].is_some() {
            return Err(refused(format!("the argument `{k}` is given twice")));
        }
        given[at] = Some(v);
    }
    let mut out = Vec::with_capacity(def.params.len() + def.claims.len());
    for (p, v) in def.params.iter().zip(given) {
        let v = match (v, &p.default) {
            (Some(v), _) => v,
            (None, Some(d)) => d.clone(),
            (None, None) => {
                return Err(refused(format!(
                    "the argument `{}`, {}, is missing",
                    p.name, p.ty
                )))
            }
        };
        if v.is_null() {
            if p.default.is_none() {
                return Err(refused(format!(
                    "the argument `{}`, {}, is never null",
                    p.name, p.ty
                )));
            }
            out.push(Value::Null);
            continue;
        }
        out.push(p.read("the argument", v).map_err(refused)?);
    }
    Ok(out)
}

/// [`Database::call_exactly`] over one side of a call, its names and
/// whether each keeps a list of numbers as written, by place: `Some(true)`
/// a list of numbers, which takes a vector of whole `f32`s as written.
fn exact_args(args: &Args, keeps: &[(&str, Option<bool>)], out: &mut super::Exactly) {
    let by_name = |k: &str| {
        keeps
            .iter()
            .find(|&&(n, _)| n == k)
            .and_then(|&(_, kept)| kept)
    };
    let one = |kept: Option<bool>, e: &Expr, out: &mut super::Exactly| match kept {
        Some(true) => super::given_list(e, out),
        Some(false) => super::given(e, out),
        None => {}
    };
    // An argument a parameter hands, `call f($1)`, is that parameter read
    // as written, as a list of numbers written in is the text.
    let named = |pairs: &[(String, Expr)], out: &mut super::Exactly| {
        for (k, e) in pairs {
            one(by_name(k), e, out);
        }
    };
    match args {
        Args::Param(i) if keeps.iter().any(|&(_, kept)| kept.is_some()) => {
            super::noted(&mut out.params, *i)
        }
        Args::Named(pairs) => named(pairs, out),
        Args::Placed(placed, pairs) => {
            named(pairs, out);
            for (j, e) in placed.iter().enumerate() {
                one(keeps.get(j).and_then(|&(_, kept)| kept), e, out);
            }
        }
        _ => {}
    }
}

/// `statements`' columns, and `describe statement`'s four after them.
const COLUMNS: [&str; 17] = [
    "name",
    "version",
    "signature",
    "writes",
    "comment",
    "broken",
    "after",
    "schedule",
    "next",
    "last",
    "held",
    "hook",
    "armed",
    "answers",
    "text",
    "depends",
    "condition",
];

/// [`COLUMNS`] as a result set holds them, each a `String`: from the
/// static list, where a list made each time was an allocation and a free
/// beside the names'.
fn columns(described: bool) -> Vec<String> {
    let listed = match described {
        true => &COLUMNS[..],
        false => &COLUMNS[..13],
    };
    listed.iter().map(|&c| String::from(c)).collect()
}

/// A statement as `statements` and `describe statement` answer it, `shown`
/// what the clock does with it (`Database::schedule_shown`) and `armed`
/// whether the server holds a secret for the hook it takes, where it takes
/// one (`Database::armed_of`).
fn row(s: &super::Stored, described: bool, shown: [Value; 4], armed: Option<bool>) -> Row {
    let text = |t: &str| Value::Text(t.to_string());
    let def = s.tree.as_deref();
    // One allocation a row, the four laid in with the rest: extended after
    // them, each row's values were moved once more, a reallocation the
    // allocator's free timed -- a fifth of a listing of statements no
    // clock runs (slice 5's review).
    let [schedule, next, last, held] = shown;
    let mut values = vec![
        text(&s.name),
        Value::List(vec![
            Value::Int(s.version.0 as i64),
            Value::Int(s.version.1 as i64),
        ]),
        def.map_or(Value::Null, |d| Value::Text(signature(d))),
        def.map_or(Value::Null, |d| Value::Bool(d.writes())),
        def.and_then(|d| d.comment.as_deref())
            .map_or(Value::Null, text),
        s.broken.as_deref().map_or(Value::Null, text),
        // What a binding is bound to, from its record -- read where its
        // text is not -- as `["orders", "set or del"]`; `null` for a
        // statement that is called.
        s.after.as_ref().map_or(Value::Null, |(c, events)| {
            Value::List(vec![
                text(c),
                Value::Text(crate::named::Binding::events_named(*events)),
            ])
        }),
        // A scheduled statement's `schedule`, `next`, `last` and `held`.
        schedule,
        next,
        last,
        held,
        // A webhook consumer's hook, from its record -- read where its text
        // is not -- and whether the server holds a secret for it: one it
        // holds none for answers its every event 401.
        s.hook.as_deref().map_or(Value::Null, text),
        armed.map_or(Value::Null, Value::Bool),
    ];
    if described {
        values.push(def.map_or(Value::Null, |d| {
            Value::List(d.answers().into_iter().map(Value::Text).collect())
        }));
        values.push(text(&s.text));
        values.push(Value::List(s.depends.iter().map(|d| text(d)).collect()));
        // A binding's condition, and a webhook consumer's.
        values.push(match s.after.is_some() || s.hook.is_some() {
            true => crate::named::condition_text(&s.text).map_or(Value::Null, text),
            false => Value::Null,
        });
    }
    Row {
        id: 0,
        values,
        score: None,
    }
}

/// `($from int, $to int) claims (sub text)`, as a caller writes a call to
/// it; a webhook consumer's each with what it reads of the event, `($intent
/// text from event.data.object.id)`, its keys as the event's JSON names
/// them.
fn signature(d: &Definition) -> String {
    let mut s = String::from("(");
    let sources = d.hook.as_ref().map(|h| &h.sources[..]);
    for (i, p) in d.params.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push('$');
        s.push_str(&p.name);
        s.push(' ');
        s.push_str(&p.ty.to_string());
        if let Some(src) = sources.and_then(|all| all.get(i)) {
            source_into(&mut s, src);
        }
        if p.default.is_some() {
            s.push_str(" = ...");
        }
    }
    s.push(')');
    if !d.claims.is_empty() {
        s.push_str(" claims (");
        for (i, c) in d.claims.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(&c.name);
            s.push(' ');
            s.push_str(&c.ty.to_string());
        }
        s.push(')');
    }
    s
}

/// ` from <source>`: what a webhook consumer's parameter reads, out of line
/// -- a callable statement's signature never comes here.
#[cold]
#[inline(never)]
fn source_into(s: &mut String, src: &crate::named::Source) {
    use crate::named::Source;
    s.push_str(" from ");
    s.push_str(match src {
        Source::Event(keys) if keys.is_empty() => "event",
        Source::Event(_) => "event.",
        Source::HookId => "hook.id",
        Source::HookAt => "hook.at",
        Source::HookEvent => "hook.event",
    });
    if let Source::Event(keys) = src {
        s.push_str(keys);
    }
}

/// A pick's order, and whether it has a `limit`.
type Picked<'a> = Option<(&'a [Sort], bool)>;

/// The collection a body statement reads rows of, its filter and its pick
/// (`order` and `limit`); `None` for one that reads none: an `insert`.
fn shape(st: &Statement) -> Option<(&str, Option<&Expr>, Picked<'_>)> {
    match st {
        Statement::Update {
            collection,
            filter,
            pick,
            ..
        }
        | Statement::Delete {
            collection,
            filter,
            pick,
            ..
        } => Some((
            collection,
            filter.as_ref(),
            pick.as_deref().map(|p| (&p.order[..], p.limit.is_some())),
        )),
        Statement::Select(sel) => Some((
            &sel.collection,
            sel.filter.as_ref(),
            Some((&sel.order[..], sel.limit.is_some())),
        )),
        _ => None,
    }
}

/// Whether `schema` holds `name`: `id`, a field, a path, or a path's
/// field.
fn holds(schema: &Schema, name: &str) -> bool {
    name == "id"
        || schema.field(name).is_some()
        || schema.path(name).is_some()
        || crate::schema::split_path(name).is_some_and(|(root, _)| schema.field(root).is_some())
}

/// A refusal of `def`'s body, saying which of its statements it is of.
#[cold]
#[inline(never)]
fn in_body(def: &Definition, i: usize, e: Error) -> Error {
    match e {
        Error::Query(why) => Error::Query(format!(
            "statement `{}`, statement {} of its body: {why}",
            def.name,
            i + 1
        )),
        e => e,
    }
}

/// What the text of `def` calls the `i`th value its body is handed.
#[cold]
fn argument(def: &Definition, i: usize) -> String {
    let places = def.after.iter().flat_map(|b| &b.places).map(|p| {
        let row = if p.old { "old" } else { "new" };
        format!("{row}.{}", p.field)
    });
    (def.params.iter().map(|p| format!("${}", p.name)))
        .chain(def.claims.iter().map(|c| format!("$jwt.{}", c.name)))
        .chain(places)
        .nth(i)
        .unwrap_or_default()
}

/// The type `def` declares for the `i`th value its body is handed, a
/// parameter's or a claim's.
fn declared(def: &Definition, i: usize) -> Option<&DataType> {
    (def.params.iter().map(|p| &p.ty))
        .chain(def.claims.iter().map(|c| &c.ty))
        .nth(i)
}

/// `e`, a condition `def` holds beside its body and asks of no collection's
/// row -- its `check`, or its hook's `where` -- held to its kinds: by the types
/// declared as it is defined, and at a run as it is worked out, of `row`.
pub(super) fn condition_kinds(
    def: &Definition,
    part: &str,
    e: &Expr,
    row: Option<&mut dyn RowAccess>,
    ctx: &EvalCtx,
) -> Result<()> {
    let (named, of) = (|i| argument(def, i), |i| declared(def, i));
    super::kinds::condition_held(e, row, ctx, &named, &of).map_err(|e| beside_body(def, part, e))
}

/// A refusal of what `def` holds beside its body, saying which part of it.
#[cold]
#[inline(never)]
fn beside_body(def: &Definition, part: &str, e: Error) -> Error {
    match e {
        Error::Query(why) => Error::Query(format!("statement `{}`, its `{part}`: {why}", def.name)),
        e => e,
    }
}

/// The first name `st` writes or filters on that its collection does not
/// hold. A `get`'s select list, order and the levels of a join or a
/// `lookup` may name an alias, which only running it tells from a field:
/// those are the statement's own checks', as anywhere.
fn unheld<'a>(schema: &Schema, st: &'a Statement) -> Option<String> {
    // Each asked once, however often it is written, and looked up: a list of them
    // shared by a `set`'s expressions was gone through anew at each, and 7 600 of
    // them, 60 KB, held the write lock 1.6 s.
    let mut asked: crate::maps::Map<&'a str, usize> = Default::default();
    let mut missing = None;
    let mut ask = |n: &'a str| {
        if missing.is_none() && asked.insert(n, 0).is_none() && !holds(schema, n) {
            missing = Some(n.to_string());
        }
    };
    let filter = match st {
        // An `insert`, the one a body holds (`named::body_refused`).
        Statement::Put { docs, .. } => {
            docs.iter().flatten().for_each(|(k, _)| ask(k));
            return missing;
        }
        Statement::Update { set, filter, .. } => {
            for (k, e) in set {
                ask(k);
                e.each_field(&mut ask);
            }
            filter
        }
        Statement::Delete { filter, .. } => filter,
        Statement::Select(sel) if plain(sel) => &sel.filter,
        _ => &None,
    };
    if let Some(f) = filter {
        f.each_field(&mut ask);
    }
    missing
}

/// A `get` over one collection's own fields: no join, no `lookup`.
fn plain(sel: &Select) -> bool {
    sel.flat.is_none() && sel.lookup.is_none()
}

/// Whether an index or an ordered walk narrows the rows `st` reads, as the
/// plan would read them with any values: an equality, an `in` or a range
/// over `id` or a field an index orders or hashes, an index over several
/// fields led by one, `match` or `near` (their own indexes: a ranking
/// capped, a `match` beside `order`, `count` or an aggregate the rows its
/// words reach, each charged to the call), a pick an ordered index walks,
/// or a `get` reading the first rows alone.
fn narrowed(
    schema: &Schema,
    st: &Statement,
    filter: Option<&Expr>,
    pick: Picked<'_>,
    holes: &[Value],
) -> bool {
    if let Statement::Select(sel) = st {
        if sel.near.is_some() || sel.matcher.is_some() || sel.fuse.is_some() {
            return true;
        }
        if filter.is_none() && sel.order.is_empty() && sel.limit.is_some() && plain(sel) {
            return true;
        }
    }
    let answers = |field: &str, range: bool| {
        if field == "id" {
            return true;
        }
        let indexed = schema
            .field(field)
            .or_else(|| schema.path(field))
            .is_some_and(|f| match f.index {
                IndexKind::Sorted { .. } => true,
                IndexKind::Hash { .. } => !range,
                _ => false,
            });
        indexed
            || schema
                .composites
                .iter()
                .any(|c| c.keys.first().is_some_and(|(k, _)| k == field))
    };
    if let Some(f) = filter {
        let mut eqs = Vec::new();
        f.conjunct_equalities(holes, &mut eqs);
        if eqs.iter().any(|(field, _)| answers(field, false)) {
            return true;
        }
        let mut ins = Vec::new();
        f.conjunct_in_sets(holes, &mut ins);
        if ins.iter().any(|(field, _)| answers(field, false)) {
            return true;
        }
        // `in $ids`, which the holes hand no list: read through the index
        // whatever list a call hands it, as `in [$a, $b]` is.
        let mut terms = Vec::new();
        f.conjuncts(&mut terms);
        let listed = |e: &Expr| matches!(e, Expr::Field(n) if answers(n, false));
        if terms
            .iter()
            .any(|t| matches!(t, Expr::InParam(l, _) if listed(l)))
        {
            return true;
        }
        let mut ranges = Vec::new();
        f.conjunct_ranges(holes, &mut ranges);
        if ranges
            .iter()
            .any(|(field, op, _)| *op != CmpOp::Ne && answers(field, true))
        {
            return true;
        }
    }
    match pick {
        Some((order, true)) => order
            .first()
            .is_some_and(|s| s.expr.is_none() && answers(&s.field, true)),
        _ => false,
    }
}
