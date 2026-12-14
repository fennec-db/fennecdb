//! The model: what the engine answers each statement and what each row
//! holds after it, worked out in `BTreeMap`s -- and, as the draw's
//! [`Known`], what the generator draws against.

use super::draw::*;
use fennec_core::prelude::{Error, Value};
use std::cmp::Ordering;
use std::rc::Rc;

/// What the engine answers a statement, as the model works it out.
#[derive(Debug, PartialEq)]
pub(crate) enum Want {
    Count(usize),
    Rows(Vec<String>, Vec<(u64, Vec<Value>)>),
    Done,
    Fail(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Duplicate,
    Unmet,
    Type,
    Query,
    NotFound,
    Exists,
    /// Refused, in whatever words: a build made without what it needs.
    Any,
}

impl Kind {
    pub(crate) fn of(e: &Error) -> Option<Kind> {
        Some(match e {
            Error::Duplicate(_) => Kind::Duplicate,
            Error::Unmet(_) => Kind::Unmet,
            Error::Type(_) => Kind::Type,
            Error::Query(_) => Kind::Query,
            Error::NotFound(_) => Kind::NotFound,
            Error::Exists(_) => Kind::Exists,
            _ => return None,
        })
    }

    pub(crate) fn takes(self, e: &Error) -> bool {
        self == Kind::Any || Kind::of(e) == Some(self)
    }
}

/// Why the model gave no answer: a refusal it foresees, or a statement it
/// cannot answer for -- which no run the generator made holds, and a
/// shrunk one may.
pub(crate) enum Out {
    Fail(Kind),
    Unknown(String),
}

pub(crate) fn unknown<T>(why: impl Into<String>) -> Result<T, Out> {
    Err(Out::Unknown(why.into()))
}

pub(crate) fn fail<T>(k: Kind) -> Result<T, Out> {
    Err(Out::Fail(k))
}

#[derive(Clone, Debug)]
pub(crate) struct Model {
    pub(crate) cs: [Coll; 4],
    pub(crate) clock: i64,
    /// The change counter: one a row written, set, deleted or let go of
    /// past its time, and one a schema change (`Database::change_seq`,
    /// what replication and `/_changes` count by).
    pub(crate) writes: u64,
}

impl Model {
    pub(crate) fn new() -> Model {
        let mut a = Coll::new(
            "a",
            vec![
                field("n", Ty::Int, Ix::None),
                field("nh", Ty::Int, Ix::Hash),
                field("ns", Ty::Int, Ix::Sorted),
                field("u", Ty::Int, Ix::Unique),
                field("uu", Ty::Int, Ix::None),
                field("p", Ty::Int, Ix::None),
                field("q", Ty::Text, Ix::None),
                field("p2", Ty::Int, Ix::None),
                field("q2", Ty::Text, Ix::None),
            ],
        );
        a.composites.push(Composite {
            keys: vec!["p".into(), "q".into()],
            unique: false,
        });
        let mut b = Coll::new(
            "b",
            vec![
                field("g", Ty::Int, Ix::None),
                field("body", Ty::Text, Ix::Text),
                field("v", Ty::Vector, Ix::Graph),
                field("v8", Ty::Vector, Ix::Int8),
                field("vb", Ty::Vector, Ix::Bit),
                field("vh", Ty::Half, Ix::Graph),
                field("sp", Ty::Sparse, Ix::Inverted),
            ],
        );
        if cfg!(feature = "geo") {
            b.fields.push(field("loc", Ty::Point, Ix::Geo));
            b.fields.push(field("loc2", Ty::Point, Ix::None));
        }
        let mut t = Coll::new(
            "t",
            vec![
                field("at", Ty::Time, Ix::Ttl),
                field("at2", Ty::Time, Ix::None),
                field("k", Ty::Int, Ix::Unique),
                field("m", Ty::Int, Ix::None),
                // Beside `@ttl` and `@unique`: a `put` letting go of a row
                // past its time that it wrote itself, its vector waiting
                // for the batch, left the vector in the graph.
                field("w", Ty::Vector, Ix::Graph),
            ],
        );
        t.ttl = Some(TTL);
        let z = Coll::new(
            "z",
            vec![
                field("n", Ty::Int, Ix::None),
                field("e", Ty::Wide, Ix::Run),
                field("eb", Ty::Wide, Ix::RunBit),
                field("eh", Ty::WideHalf, Ix::RunInt8),
            ],
        );
        Model {
            cs: [a, b, t, z],
            clock: START,
            writes: 0,
        }
    }

    pub(crate) fn coll_mut(&mut self, c: C) -> &mut Coll {
        &mut self.cs[c as usize]
    }

    /// Now less `c`'s ttl: a row whose `at` is at or before it is past its
    /// time.
    pub(crate) fn cut(&self, c: C) -> Option<i64> {
        self.coll(c).ttl.map(|ttl| self.clock.saturating_sub(ttl))
    }

    /// `st` run as a block of one: what it answers, the model moved on
    /// where it lands -- or why the model cannot say.
    pub(crate) fn run(&mut self, st: &St) -> Result<Want, String> {
        let mut next = self.clone();
        match next.apply(st) {
            Ok(w) => {
                *self = next;
                Ok(w)
            }
            Err(Out::Fail(k)) => Ok(Want::Fail(k)),
            Err(Out::Unknown(why)) => Err(why),
        }
    }

    pub(crate) fn apply(&mut self, st: &St) -> Result<Want, Out> {
        // A schema change is one write; a write counts its rows as it goes.
        if !matches!(
            st,
            St::Put { .. } | St::Set { .. } | St::Del { .. } | St::Get { .. }
        ) {
            self.writes += 1;
        }
        match st {
            St::Put {
                c,
                docs,
                how,
                require,
                ret,
            } => self.put(*c, docs, how, *require, ret),
            St::Set {
                c,
                set,
                filter,
                order,
                limit,
                require,
                ret,
            } => {
                let ids = self.pick(*c, filter.as_ref(), order, *limit, 0)?;
                let mut written = Vec::with_capacity(ids.len());
                for id in ids {
                    // A row an earlier one let go of, past its time, is not
                    // there to set, and is not counted.
                    if self.coll(*c).rows.contains_key(&id) {
                        self.set_row(*c, id, set, None)?;
                        written.push(id);
                    }
                }
                self.writes += written.len() as u64;
                self.answer(*c, ret, &written, *require)
            }
            St::Del {
                c,
                filter,
                order,
                limit,
                require,
                ret,
            } => {
                let ids = self.pick(*c, filter.as_ref(), order, *limit, 0)?;
                // Read before they go: what a pop hands back.
                let want = self.answer(*c, ret, &ids, *require)?;
                self.writes += ids.len() as u64;
                let coll = self.coll_mut(*c);
                for id in &ids {
                    coll.let_go(*id);
                }
                Ok(want)
            }
            St::Get {
                c,
                filter,
                order,
                limit,
                offset,
                require,
            } => {
                let ids = self.pick(*c, filter.as_ref(), order, *limit, *offset)?;
                if require.is_some_and(|r| r != ids.len() as u64) {
                    return fail(Kind::Unmet);
                }
                let coll = self.coll(*c);
                let columns = coll.columns();
                let rows = ids
                    .iter()
                    .map(|id| (*id, coll.values(*id, &coll.rows[id], &columns)))
                    .collect();
                Ok(Want::Rows(columns, rows))
            }
            St::Add { c, name, ty, ix } => {
                let coll = self.coll_mut(*c);
                if coll.has(name) {
                    return fail(Kind::Exists);
                }
                if !ix.built() {
                    return fail(Kind::Any);
                }
                coll.fields.push(field(name, *ty, *ix));
                Ok(Want::Done)
            }
            St::Drop { c, name } => {
                let coll = self.coll_mut(*c);
                let Some(at) = coll.fields.iter().position(|f| &f.name == name) else {
                    return fail(Kind::NotFound);
                };
                coll.fields.remove(at);
                coll.composites.retain(|k| !k.keys.contains(name));
                for row in coll.rows.values_mut() {
                    if row.contains_key(name) {
                        Rc::make_mut(row).remove(name);
                    }
                }
                Ok(Want::Done)
            }
            St::Rename { c, from, to } => {
                let coll = self.coll_mut(*c);
                if !coll.has(from) {
                    return fail(Kind::NotFound);
                }
                if coll.has(to) {
                    return fail(Kind::Exists);
                }
                for f in &mut coll.fields {
                    if &f.name == from {
                        f.name.clone_from(to);
                    }
                }
                for k in &mut coll.composites {
                    for key in &mut k.keys {
                        if key == from {
                            key.clone_from(to);
                        }
                    }
                }
                for row in coll.rows.values_mut() {
                    if let Some(v) = row.get(from).cloned() {
                        let row = Rc::make_mut(row);
                        row.remove(from);
                        row.insert(to.clone(), v);
                    }
                }
                Ok(Want::Done)
            }
            St::Expiry { ttl } => {
                let coll = self.coll_mut(C::T);
                coll.ttl = *ttl;
                for f in &mut coll.fields {
                    if f.name == "at" {
                        f.ix = if ttl.is_some() { Ix::Ttl } else { Ix::Sorted };
                    }
                }
                Ok(Want::Done)
            }
            St::Index { c, name, ix } => {
                let coll = self.coll_mut(*c);
                let Some(f) = coll.field(name) else {
                    return fail(Kind::NotFound);
                };
                if f.ix != Ix::None {
                    return fail(Kind::Exists);
                }
                if !ix.built() {
                    return fail(Kind::Any);
                }
                if *ix == Ix::Unique {
                    let mut seen: Vec<&Value> = Vec::new();
                    for row in coll.rows.values() {
                        if let Some(v) = row.get(name) {
                            if seen.iter().any(|w| same(v, w)) {
                                return fail(Kind::Duplicate);
                            }
                            seen.push(v);
                        }
                    }
                }
                for f in &mut coll.fields {
                    if &f.name == name {
                        f.ix = *ix;
                    }
                }
                Ok(Want::Done)
            }
            St::Compose { c, keys, unique } => {
                let coll = self.coll_mut(*c);
                if keys.iter().any(|k| !coll.has(k)) {
                    return fail(Kind::NotFound);
                }
                if coll.composites.iter().any(|k| &k.keys == keys) {
                    return fail(Kind::Exists);
                }
                if !cfg!(feature = "composite") {
                    return fail(Kind::Any);
                }
                if *unique {
                    let mut seen: Vec<Vec<&Value>> = Vec::new();
                    for row in coll.rows.values() {
                        let Some(vs) = keys.iter().map(|k| row.get(k)).collect::<Option<Vec<_>>>()
                        else {
                            continue;
                        };
                        if seen
                            .iter()
                            .any(|w| w.iter().zip(&vs).all(|(a, b)| same(a, b)))
                        {
                            return fail(Kind::Duplicate);
                        }
                        seen.push(vs);
                    }
                }
                coll.composites.push(Composite {
                    keys: keys.clone(),
                    unique: *unique,
                });
                Ok(Want::Done)
            }
            St::Decompose { c, keys } => {
                let coll = self.coll_mut(*c);
                let Some(at) = coll.composites.iter().position(|k| &k.keys == keys) else {
                    return fail(Kind::NotFound);
                };
                coll.composites.remove(at);
                Ok(Want::Done)
            }
        }
    }

    pub(crate) fn put(
        &mut self,
        c: C,
        docs: &[Doc],
        how: &How,
        require: Option<u64>,
        ret: &Option<Ret>,
    ) -> Result<Want, Out> {
        let insert = !matches!(how, How::Put);
        let if_absent = matches!(how, How::Absent | How::Upsert(_));
        // Every document is built, each field checked, before any is
        // written.
        let mut built = Vec::with_capacity(docs.len());
        {
            let coll = self.coll(c);
            for d in docs {
                let mut row = Row::new();
                for (name, v) in &d.values {
                    let Some(f) = coll.field(name) else {
                        return unknown(format!("no field `{name}` to put"));
                    };
                    match fits(f.ty, v) {
                        None => return fail(Kind::Type),
                        Some(Value::Null) => {}
                        Some(v) => {
                            row.insert(name.clone(), v);
                        }
                    }
                }
                built.push((d.id, row));
            }
        }
        let unique = self.coll(c).has_unique();
        // A row past its time is out of a write's way: an id it holds is
        // free, and a unique value it holds is let go of with it.
        let cut = match self.cut(c) {
            Some(cut) if insert || unique => Some(cut),
            _ => None,
        };
        let mut written = Vec::new();
        for (named, row) in built {
            let coll = self.coll_mut(c);
            let mut gone = 0;
            if let (Some(cut), true) = (cut, unique) {
                for other in coll.holders(&row, named.unwrap_or(0)) {
                    if coll.expired(other, cut) {
                        coll.let_go(other);
                        gone += 1;
                    }
                }
            }
            self.writes += gone;
            let coll = self.coll_mut(c);
            let mut held = None;
            let (id, allocated) = match named {
                None => {
                    coll.next_id += 1;
                    (coll.next_id - 1, true)
                }
                Some(id) => {
                    let gone = cut.is_some_and(|cut| coll.expired(id, cut));
                    if insert && !gone && coll.rows.contains_key(&id) {
                        if !if_absent {
                            return fail(Kind::Duplicate);
                        }
                        match how {
                            How::Upsert(_) => held = Some(id),
                            _ => continue,
                        }
                    }
                    (id, false)
                }
            };
            if held.is_none() {
                let clash = coll.holders(&row, id);
                if clash.is_empty() {
                    coll.rows.insert(id, Rc::new(row));
                    coll.next_id = coll.next_id.max(id + 1);
                    written.push(id);
                    continue;
                }
                if !if_absent {
                    return fail(Kind::Duplicate);
                }
                // Passed over: the id it was handed is handed out again.
                if allocated {
                    coll.next_id -= 1;
                }
                match how {
                    How::Upsert(_) => held = Some(clash[0]),
                    _ => continue,
                }
            }
            let (Some(id), How::Upsert(set)) = (held, how) else {
                unreachable!("only an upsert sets the row it found")
            };
            self.set_row(c, id, set, Some(&row))?;
            written.push(id);
        }
        self.writes += written.len() as u64;
        self.answer(c, ret, &written, require)
    }

    /// Row `id` set by `set`, each value worked out over the row as it was,
    /// `new` an upsert's document.
    pub(crate) fn set_row(
        &mut self,
        c: C,
        id: u64,
        set: &[(String, Ex)],
        new: Option<&Row>,
    ) -> Result<(), Out> {
        let cut = self.cut(c);
        let coll = self.coll_mut(c);
        let old = Rc::clone(&coll.rows[&id]);
        let mut row: Row = (*old).clone();
        for (name, ex) in set {
            let Some(f) = coll.field(name) else {
                return unknown(format!("no field `{name}` to set"));
            };
            let v = ex.eval(&old, new)?;
            match fits(f.ty, &v) {
                None => return fail(Kind::Type),
                Some(Value::Null) => {
                    row.remove(name);
                }
                Some(v) => {
                    row.insert(name.clone(), v);
                }
            }
        }
        // A unique value a row past its time holds is let go of with it, as
        // a `put`'s is: the row is out of every read.
        let mut gone = 0;
        if let (Some(cut), true) = (cut, coll.has_unique()) {
            for other in coll.holders(&row, id) {
                if coll.expired(other, cut) {
                    coll.let_go(other);
                    gone += 1;
                }
            }
        }
        if !coll.holders(&row, id).is_empty() {
            return fail(Kind::Duplicate);
        }
        coll.rows.insert(id, Rc::new(row));
        self.writes += gone;
        Ok(())
    }

    /// What a write answers: its count, or with `returning` the rows it
    /// wrote, each as the statement left it -- a `del`'s as it found them
    /// -- held to `require` either way.
    pub(crate) fn answer(
        &self,
        c: C,
        ret: &Option<Ret>,
        ids: &[u64],
        require: Option<u64>,
    ) -> Result<Want, Out> {
        let coll = self.coll(c);
        let want = match ret {
            None => Want::Count(ids.len()),
            Some(ret) => {
                let columns = match ret {
                    Ret::All => coll.columns(),
                    Ret::These(names) => {
                        if let Some(name) = names.iter().find(|n| !coll.has(n)) {
                            return unknown(format!("no field `{name}` to return"));
                        }
                        let mut c = vec!["id".to_string()];
                        c.extend(names.iter().cloned());
                        c
                    }
                };
                // A row the write did not find is not answered.
                let rows = ids
                    .iter()
                    .filter_map(|id| {
                        coll.rows
                            .get(id)
                            .map(|row| (*id, coll.values(*id, row, &columns)))
                    })
                    .collect();
                Want::Rows(columns, rows)
            }
        };
        let n = match &want {
            Want::Rows(_, rows) => rows.len(),
            _ => ids.len(),
        };
        if require.is_some_and(|r| r != n as u64) {
            return fail(Kind::Unmet);
        }
        Ok(want)
    }

    /// The rows a statement reaches: the living -- or, asked for, those
    /// past their time -- its filter keeps, in its order, ties by id, from
    /// `offset`, at most `limit`.
    pub(crate) fn pick(
        &self,
        c: C,
        filter: Option<&F>,
        order: &[(String, bool)],
        limit: Option<u64>,
        offset: u64,
    ) -> Result<Vec<u64>, Out> {
        let coll = self.coll(c);
        let cut = self.cut(c);
        let expired = filter.is_some_and(F::asks_expired);
        if let Some(f) = filter {
            f.check(coll)?;
        }
        // `expired()` of a collection whose rows no longer expire is refused
        // at the first row it is asked of, and never over none (a filter
        // binds what it can, the rest an error of the first row).
        if expired && cut.is_none() {
            return match (coll.rows.is_empty(), filter) {
                (true, _) => Ok(Vec::new()),
                (false, Some(F::Expired)) => fail(Kind::Query),
                _ => {
                    unknown("`expired()` among other tests, of a collection that no longer expires")
                }
            };
        }
        for (key, _) in order {
            if key != "id" && !coll.has(key) {
                return unknown(format!("no field `{key}` to order by"));
            }
        }
        let mut ids = Vec::new();
        for (id, row) in &coll.rows {
            if !expired && !coll.alive(row, cut) {
                continue;
            }
            if filter.is_none_or(|f| f.eval(*id, row, cut)) {
                ids.push(*id);
            }
        }
        if !order.is_empty() {
            let get = |id: &u64, key: &str| match key {
                "id" => Value::Int(*id as i64),
                f => coll.rows[id].get(f).cloned().unwrap_or(Value::Null),
            };
            ids.sort_by(|a, b| {
                for (key, desc) in order {
                    let o = order_key(&get(a, key), &get(b, key));
                    let o = if *desc { o.reverse() } else { o };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                a.cmp(b)
            });
        }
        let from = (offset as usize).min(ids.len());
        let to = match limit {
            Some(l) => (from + l as usize).min(ids.len()),
            None => ids.len(),
        };
        Ok(ids[from..to].to_vec())
    }

    pub(crate) fn past_their_time(&self, c: C) -> Vec<u64> {
        let coll = self.coll(c);
        match self.cut(c) {
            Some(cut) => coll
                .rows
                .keys()
                .filter(|id| coll.expired(**id, cut))
                .copied()
                .collect(),
            None => Vec::new(),
        }
    }
}

impl Ix {
    /// Whether this build makes the index: one it is made without is
    /// declared and read all the same, and `create index` of it refused.
    pub(crate) fn built(self) -> bool {
        match self {
            Ix::Sorted => cfg!(feature = "sorted"),
            Ix::Text => cfg!(feature = "text"),
            ix if ix.graph() => cfg!(feature = "vector"),
            Ix::Inverted => cfg!(feature = "sparse"),
            Ix::Geo => cfg!(feature = "geo") && cfg!(feature = "sorted"),
            _ => true,
        }
    }
}

impl F {
    /// Every field it reads is the collection's, each literal of the kind
    /// the field holds: what else the model cannot answer for.
    pub(crate) fn check(&self, coll: &Coll) -> Result<(), Out> {
        let kind = |name: &str, v: &Value| -> Result<(), Out> {
            let Some(f) = coll.field(name) else {
                return unknown(format!("no field `{name}` to filter by"));
            };
            let fine = matches!(
                (f.ty, v),
                (Ty::Int | Ty::Time, Value::Int(_) | Value::Timestamp(_))
                    | (Ty::Text, Value::Text(_))
            );
            if fine {
                Ok(())
            } else {
                unknown(format!("`{name}` compared with {v:?}"))
            }
        };
        match self {
            F::Cmp(f, _, v) => kind(f, v),
            F::In(f, vs) => vs.iter().try_for_each(|v| kind(f, v)),
            F::Between(f, a, b) => kind(f, a).and_then(|_| kind(f, b)),
            F::Null(f, _) | F::Within(f, _) => match coll.has(f) {
                true => Ok(()),
                false => unknown(format!("no field `{f}` to filter by")),
            },
            F::And(a, b) | F::Or(a, b) => a.check(coll).and_then(|_| b.check(coll)),
            F::Not(a) => a.check(coll),
            F::Id(..) | F::Ids(_) | F::Expired => Ok(()),
        }
    }
}

impl Ex {
    pub(crate) fn eval(&self, old: &Row, new: Option<&Row>) -> Result<Value, Out> {
        let plus = |a: &Value, k: i64| match a {
            Value::Null => Ok(Value::Null),
            Value::Int(i) => i
                .checked_add(k)
                .map(Value::Int)
                .ok_or(Out::Fail(Kind::Query)),
            Value::Timestamp(t) => t
                .checked_add(k)
                .map(Value::Timestamp)
                .ok_or(Out::Fail(Kind::Query)),
            other => Err(Out::Unknown(format!("{other:?} + {k}"))),
        };
        match self {
            Ex::Lit(v) => Ok(v.clone()),
            Ex::Plus(f, k) => plus(old.get(f).unwrap_or(&Value::Null), *k),
            Ex::Coalesce(f, k) => plus(old.get(f).unwrap_or(&Value::Int(0)), *k),
            Ex::Merge(f, g) => {
                let Some(new) = new else {
                    return unknown("`new.` outside an upsert");
                };
                match new.get(g) {
                    None => Ok(Value::Null),
                    Some(Value::Int(k)) => plus(old.get(f).unwrap_or(&Value::Int(0)), *k),
                    Some(other) => unknown(format!("new.{g} is {other:?}")),
                }
            }
        }
    }
}

impl Known for Model {
    fn coll(&self, c: C) -> &Coll {
        &self.cs[c as usize]
    }

    fn clock(&self) -> i64 {
        self.clock
    }

    /// The rows of `c` a read sees, ascending.
    fn visible(&self, c: C) -> Vec<u64> {
        let coll = self.coll(c);
        let cut = self.cut(c);
        coll.rows
            .iter()
            .filter(|(_, row)| coll.alive(row, cut))
            .map(|(id, _)| *id)
            .collect()
    }

    fn found(&self, c: C, filter: Option<&F>) -> usize {
        self.pick(c, filter, &[], None, 0)
            .map_or(0, |ids| ids.len())
    }

    fn land(&mut self, st: &St) -> Option<usize> {
        match self.run(st) {
            Ok(Want::Count(n)) => Some(n),
            Ok(Want::Rows(_, rows)) => Some(rows.len()),
            _ => None,
        }
    }

    fn text(&self) -> bool {
        cfg!(feature = "text")
    }

    fn geo(&self) -> bool {
        cfg!(feature = "geo")
    }
}
