//! SQL's `from orders o join customers c on c.id = o.customer_id`, read as
//! the FennecQL it means: a `lookup` from each row of the first table to its
//! matches in the next, answered flat as SQL answers it ([`Flat`]); or,
//! where only one table's columns are answered and each row of it is
//! answered once, that table's `get` with the other's rows a filter, `x in
//! (get ...)`. Whatever would answer otherwise than SQL does is refused
//! saying what to write.
//!
//! The parser reads no schema, so a name SQL would place by its schema --
//! `total`, with no table before it -- is read as the first table's, where
//! SQL would have refused it if another table had one too; and the key a
//! table is read by is its column in `on`, which the engine holds to an
//! index as a `lookup`'s.
//!
//! Every function here reads the tree the parser made of a statement's
//! `from`, and counts with no sum that can wrap: a table's place below
//! their count, held to 9, a count of terms each a node of the parser's
//! tree, or a level within the `room` the parser gives, at most one past
//! `MAX_EXPR_DEPTH`. Each bound is said beside its sum
//! (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use fennec_core::query::{
    label_of, CmpOp, Column, Count, Expr, Flat, FlatColumn, JoinNames, Lookup, Select, Sort,
};
use fennec_core::query::{Again, MAX_LOOKUP_DEPTH, TOO_DEEP};
use fennec_core::value::Value;
use std::sync::Arc;

/// An aggregate's label in its parts: `count(distinct o.s)` is `count`,
/// `distinct ` and `o.s`.
fn folded(label: &str) -> Option<(&str, &str, &str)> {
    let (call, rest) = label.split_once('(')?;
    let inner = rest.strip_suffix(')').unwrap_or(rest);
    Some(match inner.strip_prefix("distinct ") {
        Some(field) => (call, "distinct ", field),
        None => (call, "", inner),
    })
}

/// What a join's statement is refused with, and the word of it that is why.
pub(crate) enum Refused {
    Says(&'static str),
    At(String, String),
}

impl std::convert::From<&'static str> for Refused {
    fn from(why: &'static str) -> Refused {
        Refused::Says(why)
    }
}

/// Where the second table is the one read, its key and the first's: the first
/// table's column, and the second's that holds the same value.
type Key<'a> = Option<(&'a str, &'a str)>;

/// A table of `from`, and the name the statement calls it by.
#[derive(Clone)]
pub(crate) struct Table {
    pub collection: String,
    pub alias: Option<String>,
}

/// The tables of SQL's `from`, and how each after the first is joined:
/// `joins[k]` joins `tables[k + 1]` to the one before it.
pub(crate) struct From {
    pub tables: Vec<Table>,
    pub joins: Vec<Join>,
}

/// `[inner] join`, `left [outer] join`, or a comma, whose key is in the
/// `where` (`on` None).
pub(crate) struct Join {
    pub left: bool,
    pub on: Option<Expr>,
}

/// What a join's statement is refused with: the clauses only FennecQL has.
const CLAUSES: &str = "a join takes SQL's clauses; `near`, `match`, `facet` and `lookup` read \
                       one collection";

/// What a join's `on` that pairs no column of each table is refused with.
const KEY: &str = "a join pairs a column of each table in `on` by `=`: `join customers c on \
                   c.id = o.customer_id`";

/// What an inner JOIN after a LEFT JOIN is refused with.
pub(crate) const INNER: &str = "an inner JOIN after a LEFT JOIN drops the rows it kept with \
                                nulls: write the inner joins first";

/// What a key written `is not distinct from` is refused with.
const NULLS: &str = "`is not distinct from` pairs a null with a null, which no key does: write \
                     `=`, and ask for the rows whose key is null apart";

/// Whether names met one after another are looked up among those of a text,
/// not compared with each: a statement may be anyone's, but in a page's module,
/// whose statements are its page's.
const LOOKED_UP: bool = cfg!(any(not(target_arch = "wasm32"), feature = "statements"));

/// Puts `null_safe`, a query's equalities written `a is not distinct from b`,
/// in the order [`pairs_nulls`] looks for one in.
fn in_order(null_safe: &mut [(String, String)]) {
    if LOOKED_UP {
        crate::walked(null_safe.len());
        null_safe.sort_unstable();
    }
}

/// Whether the equality `a = b` was written `a is not distinct from b`, one of
/// `null_safe`, which are [`in_order`]: a key was compared with each, as many
/// as the keys.
fn pairs_nulls(a: &str, b: &str, null_safe: &[(String, String)]) -> bool {
    if LOOKED_UP {
        let at = null_safe.binary_search_by(|(x, y)| {
            crate::walked(1);
            (x.as_str(), y.as_str()).cmp(&(a, b))
        });
        return at.is_ok();
    }
    null_safe.iter().any(|(x, y)| x == a && y == b)
}

/// What an aggregate or `distinct` reading both tables is refused with.
const FOLDED: &str = "an aggregate or `distinct` over a join reads one table's columns, the \
                      other's rows a filter; another collection's row beside a group is a \
                      `lookup` after it: `get o select k, count(*) as n group k lookup c on id \
                      = k select name`";

impl From {
    /// The table `name` qualifies, and the name in it: `o.total` is
    /// `total` of the table `o` names, `customers.email` of `customers`.
    /// `None` for a name no table's qualifies -- written bare, or a path
    /// into a json field -- which is the first table's.
    fn owner<'a>(&self, name: &'a str) -> (Option<usize>, &'a str) {
        if let Some((q, rest)) = name.split_once('.') {
            // A table aliased is named by its alias alone, as in SQL.
            for (i, t) in self.tables.iter().enumerate() {
                if t.alias
                    .as_deref()
                    .unwrap_or(&t.collection)
                    .eq_ignore_ascii_case(q)
                {
                    return (Some(i), rest);
                }
            }
        }
        (None, name)
    }

    /// The tables an expression reads, a bit each.
    fn levels(&self, e: &Expr) -> u32 {
        let mut read = 0;
        e.each_field(&mut |f| read |= 1 << self.owner(f).0.unwrap_or(0));
        read
    }

    /// The field `f` of the table that is read: its name there, written bare,
    /// and where `key` says, the first table's key as the second's, an inner
    /// join's rows holding the same value in both.
    fn read<'a>(&self, f: &'a str, key: Key<'a>) -> &'a str {
        let (t, bare) = self.owner(f);
        match key {
            Some((a, b)) if t.unwrap_or(0) == 0 && bare == a => b,
            _ => bare,
        }
    }

    /// `e` with each of its fields as it is [`From::read`].
    fn strip(&self, e: &mut Expr, key: Key) {
        let _ = e.rewrite(&mut |e| {
            if let Expr::Field(f) = e {
                let bare = self.read(f, key);
                if bare != f {
                    *f = bare.to_string();
                }
            }
            Ok(false)
        });
    }

    /// A column's name as written bare: `o.total` is `total`, and an
    /// aggregate's label `count(o.id)` is `count(id)`, as the list names
    /// the item written with no table.
    fn label(&self, name: &str) -> String {
        self.label_of(name, None)
    }

    /// A field or an aggregate of one, `name` its label as written, as the
    /// table that is read has it ([`From::read`]).
    fn label_of(&self, name: &str, key: Key) -> String {
        match folded(name) {
            Some((call, head, field)) => format!("{call}({head}{})", self.read(field, key)),
            None => self.read(name, key).to_string(),
        }
    }

    /// The key pair a term of join `j`'s `on` is -- `c.id = o.customer_id`
    /// -- as the joined table's column and the one before's, each with
    /// whether it was written with no table. A side with no table is the
    /// other side's other: SQL places it by the schema.
    #[allow(clippy::type_complexity)]
    fn key(
        &self,
        t: &Expr,
        j: usize,
    ) -> Result<Option<((String, bool), (String, bool))>, &'static str> {
        let Expr::Cmp(CmpOp::Eq, a, b) = t else {
            return Ok(None);
        };
        let (Expr::Field(a), Expr::Field(b)) = (&**a, &**b) else {
            return Ok(None);
        };
        let ((ta, ra), (tb, rb)) = (self.owner(a), self.owner(b));
        let (a, b) = ((ra, ta.is_none()), (rb, tb.is_none()));
        // `x` and `y` are tables' places, below their count.
        let pair = match (ta, tb) {
            #[allow(clippy::arithmetic_side_effects)]
            (Some(x), Some(y)) if x == j && y + 1 == j => (a, b),
            #[allow(clippy::arithmetic_side_effects)]
            (Some(x), Some(y)) if y == j && x + 1 == j => (b, a),
            (Some(x), None) if x == j => (a, b),
            (None, Some(y)) if y == j => (b, a),
            #[allow(clippy::arithmetic_side_effects)]
            (Some(x), None) if x + 1 == j => (b, a),
            #[allow(clippy::arithmetic_side_effects)]
            (None, Some(y)) if y + 1 == j => (a, b),
            (Some(x), Some(y)) if (x == j) != (y == j) => {
                return Err(
                    "a join hangs off the table just before it: name the tables in \
                            the order their keys lead",
                )
            }
            _ => return Ok(None),
        };
        Ok(Some((
            (pair.0 .0.to_string(), pair.0 .1),
            (pair.1 .0.to_string(), pair.1 .1),
        )))
    }
}

/// Every term of an `and` chain.
fn terms(e: Option<Expr>) -> Vec<Expr> {
    let mut out = Vec::new();
    let mut todo: Vec<Expr> = Vec::new();
    if let Some(e) = e {
        todo.push(e);
    }
    while let Some(e) = todo.pop() {
        match e {
            Expr::And(a, b) => {
                todo.push(*b);
                todo.push(*a);
            }
            e => out.push(e),
        }
    }
    out
}

/// The terms joined by `and` again, in order, as a tree `room` levels deep
/// at most: a chain leaning left, as a written one does, where it fits,
/// and else a balanced tree of the same terms in the same order
/// ([`balanced`]), which the engine tests as it tests the chain.
/// A chain is as deep as it has terms, however few levels they were
/// written in: 257 pairs, `(a.n = 1 and a.k = 2) and ...`, 258 levels as
/// written, were a chain of 514 the base took, and nine tables' `on`s and
/// a `where` of 511 terms each one of 4 590, which `Statement::clone`
/// took 4 950 KiB of a connection's 8 MiB on. Balanced, they are 11 and
/// 14 levels. Refused in [`TOO_DEEP`]'s words where neither fits: a term
/// itself as deep as the room.
fn joined(terms: Vec<Expr>, room: usize) -> Result<Option<Expr>, &'static str> {
    // A chain's first two terms stand under all of its `n - 1` nodes,
    // each term after them under one fewer.
    let n = terms.len();
    let mut chain = 0;
    for (i, t) in terms.iter().enumerate() {
        // `room` one past `MAX_EXPR_DEPTH` at most, a depth within one
        // more, and `n` terms, each a node of the parser's tree: `i` is
        // below `n`, and `n` past 0 where there is a term.
        #[allow(clippy::arithmetic_side_effects)]
        {
            chain = chain.max(t.depth_within(room + 1) + n - i.max(1));
        }
    }
    if chain <= room {
        let mut out = None;
        for t in terms {
            out = Some(match out {
                None => t,
                Some(e) => Expr::And(Box::new(e), Box::new(t)),
            });
        }
        return Ok(out);
    }
    match balanced(terms) {
        // `room` one past `MAX_EXPR_DEPTH` at most.
        #[allow(clippy::arithmetic_side_effects)]
        Some(e) if e.depth_within(room + 1) > room => Err(TOO_DEEP),
        out => Ok(out),
    }
}

/// `terms` as a balanced tree of `and`s, in order: each half its own,
/// down the `log2` levels they make. Halves: a vector of each term with
/// its depth, paired level by level, was 841 bytes more of the browser
/// module, and pairs made in place 12.
fn balanced(mut terms: Vec<Expr>) -> Option<Expr> {
    if terms.len() < 2 {
        return terms.pop();
    }
    let right = terms.split_off(terms.len() / 2);
    let (a, b) = (balanced(terms)?, balanced(right)?);
    Some(Expr::And(Box::new(a), Box::new(b)))
}

/// An item of SQL's list: its expression as written, its name, and for
/// `o.*` the table whose every column it is.
struct Item {
    expr: Expr,
    name: String,
    star: Option<usize>,
}

/// `sel`, read off SQL's `from`: an alias alone written away, a join the
/// statement it means ([`From`]). `distinct`: SQL's `select distinct`,
/// which the caller makes a group of; here it says a row answered twice is
/// answered once. `room`: how deep a tree the statement lays out again
/// may be, the levels left under where its `get` stands ([`joined`]).
/// `null_safe`: its equalities that pair a null with a null
/// ([`pairs_nulls`]), none of which is a key.
#[inline(never)]
pub(crate) fn relate(
    mut sel: Select,
    mut from: From,
    distinct: bool,
    room: usize,
    null_safe: &mut [(String, String)],
) -> Result<Select, Refused> {
    let n = from.tables.len();
    if n == 1 {
        bare(&mut sel, &from, None);
        return Ok(sel);
    }
    in_order(null_safe);
    if sel.near.is_some()
        || sel.matcher.is_some()
        || sel.rerank.is_some()
        || sel.fuse.is_some()
        || !sel.facets.is_empty()
        || !sel.marks.is_empty()
        || sel.lookup.is_some()
        || sel.count
        || sel.require.is_some()
        || sel.order.iter().any(sort_is_distance)
    {
        return Err(CLAUSES.into());
    }
    const _: () = assert!(MAX_LOOKUP_DEPTH == 8);
    if n > MAX_LOOKUP_DEPTH + 1 {
        return Err("a join reads at most 9 tables".into());
    }
    // Each table's own terms, and each join's key.
    let mut filters: Vec<Vec<Expr>> = Vec::new();
    let mut keys: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    // Every column the statement names, with its table ([`Flat::names`]).
    let mut names: Vec<(usize, String, bool)> = Vec::new();
    for _ in 0..n {
        filters.push(Vec::new());
        keys.push((Vec::new(), Vec::new()));
    }
    let mut rest = terms(sel.filter.take());
    for j in 1..n {
        // `j` past 0: the join of table `j`.
        #[allow(clippy::arithmetic_side_effects)]
        let left = from.joins[j - 1].left;
        #[allow(clippy::arithmetic_side_effects)]
        let on = match from.joins[j - 1].on.take() {
            Some(e) => terms(Some(e)),
            // A comma: the key is among the `where`'s terms.
            None => {
                let mut on = Vec::new();
                for t in std::mem::take(&mut rest) {
                    match from.key(&t, j)? {
                        Some(_) => on.push(t),
                        None => rest.push(t),
                    }
                }
                on
            }
        };
        for t in on {
            if let Some(((child, cb), (parent, pb))) = from.key(&t, j)? {
                if let Expr::Cmp(_, a, b) = &t {
                    if matches!((&**a, &**b), (Expr::Field(a), Expr::Field(b)) if pairs_nulls(a, b, null_safe))
                    {
                        return Err(NULLS.into());
                    }
                }
                names.push((j, child.clone(), cb));
                // `j` past 0: the table before it.
                #[allow(clippy::arithmetic_side_effects)]
                names.push((j - 1, parent.clone(), pb));
                keys[j].0.push(child);
                keys[j].1.push(parent);
                continue;
            }
            let m = from.levels(&t);
            if m == 1 << j {
                filters[j].push(t);
            } else if m & 1 << j != 0 {
                return Err(KEY.into());
            } else if !left {
                rest.push(t);
            } else {
                return Err(
                    "a LEFT JOIN's `on` reads its own table's columns beside the key: a \
                     condition there on a table before it keeps that table's rows, dropping \
                     only their matches, which no `lookup` says; in the `where` it drops the \
                     rows"
                        .into(),
                );
            }
        }
        if keys[j].0.is_empty() {
            return Err(KEY.into());
        }
        // `j` a table's place, below their count.
        #[allow(clippy::arithmetic_side_effects)]
        if left && j + 1 < n && !from.joins[j].left {
            return Err(INNER.into());
        }
    }
    // `left join orders o on .. where o.id is null`: the rows with none, the
    // one condition in the `where` a LEFT JOIN's table takes. Any other
    // reads the rows it kept with nulls; one no such row holds makes it an
    // inner join, which is refused to be written so: telling which
    // conditions hold for no null row was code for a spelling SQL's own
    // style guides warn of.
    let mut none = false;
    for t in rest {
        let m = from.levels(&t);
        if m.count_ones() > 1 {
            return Err(
                "a condition reads one table's columns; the columns a join pairs go in its `on`"
                    .into(),
            );
        }
        let l = m.trailing_zeros() as usize % 32;
        // The join read in a block of the condition, after the test before
        // it: the whole test in a `let` before the `if` laid `relate` out
        // anew on aarch64.
        if l == 0 || {
            // `l` past 0, the test before: the join of table `l`.
            #[allow(clippy::arithmetic_side_effects)]
            let join = &from.joins[l - 1];
            !join.left
        } {
            filters[l].push(t);
            continue;
        }
        let key = match &t {
            Expr::IsNull(f) => match &**f {
                Expr::Field(f) => Some(from.owner(f).1),
                _ => None,
            },
            _ => None,
        };
        match key {
            Some(k)
                if n == 2 && !none && keys[1].0.len() == 1 && (k == keys[1].0[0] || k == "id") =>
            {
                none = true
            }
            _ => {
                return Err(
                    "a LEFT JOIN's table in the `where` reads the rows it kept with \
                            nulls: in `on` a condition filters its rows, an inner JOIN drops them"
                        .into(),
                )
            }
        }
    }
    let from = &from;
    let items = items(&mut sel, from);
    let same = |t: usize, f: &str| match (from.joins.get(t.wrapping_sub(1)), keys.get(t)) {
        (Some(j), Some((a, b))) => !j.left && a.iter().zip(b).any(|(a, b)| a == f && b == f),
        _ => false,
    };
    starred(&mut sel.order, from, &items, distinct, &same)?;
    // What the answer reads beyond each table's filters: the list, the
    // keys, `having` and the order. A name the list gives an item stands
    // for it there. As often as they are written: they are told apart
    // below, once ([`Once`]).
    let mut read: Vec<&str> = Vec::new();
    let mut reads = 0u32;
    for i in &items {
        match i.star {
            Some(t) => reads |= 1 << t,
            None => i.expr.each_field(&mut |f| read.push(f)),
        }
    }
    // A key, `having` or the order naming an item reads what it does.
    let mut called = Listed::new(from, &items);
    let mut key = |f| {
        if called.first(f).is_none() {
            read.push(f);
        }
    };
    for g in &sel.group {
        g.each_field(&mut key);
    }
    if let Some(h) = &sel.having {
        h.each_field(&mut key);
    }
    for s in &sel.order {
        match &s.expr {
            Some(e) => e.each_field(&mut key),
            None if s.field.contains('(') => {}
            None => key(&s.field),
        }
    }
    // Whether the first table is read for more than its key, where one
    // key pairs the two tables: `*`, or a column besides it.
    let one_key = n == 2 && keys[1].0.len() == 1;
    let mut first_more = reads & 1 != 0;
    for f in &read {
        let (t, bare) = from.owner(f);
        let t = t.unwrap_or(0);
        reads |= 1 << t;
        first_more |= t == 0 && !(one_key && bare == keys[1].1[0]);
    }
    // The rest of the names the statement writes, each its table's: the
    // engine holds them to the tables' fields ([`Flat::names`]).
    for t in filters.iter().flatten() {
        t.each_field(&mut |f| read.push(f));
    }
    for f in read {
        let (t, name) = from.owner(f);
        names.push((t.unwrap_or(0), name.to_string(), t.is_none()));
    }
    // Each once: the engine asks each of every run of the statement.
    let mut each = Once::with_capacity(names.len());
    for n in &mut names {
        let n = std::mem::take(n);
        if n.1 != "id" && !n.1.contains('(') && !each.has(&n) {
            each.list.push(n);
        }
    }
    let names = each.list;
    let mut tables = Vec::with_capacity(n);
    for t in &from.tables {
        let name = t.alias.as_ref().unwrap_or(&t.collection);
        tables.push((name.clone(), t.collection.clone()));
    }
    let names = Some(Arc::new(JoinNames { tables, names }));
    let folds = items_fold(&items) || !sel.group.is_empty() || sel.having.is_some();
    let inner = !from.joins[0].left;
    if one_key {
        let (child, parent) = (&keys[1].0[0], &keys[1].1[0]);
        let once = distinct && !folds;
        if none && reads & !1 != 0 {
            return Err(
                "the rows a LEFT JOIN finds no match for hold none of its columns: list \
                        the first table's"
                    .into(),
            );
        }
        // The first table's rows answered, the joined table's a filter:
        // each answered once where the joined table holds one match a
        // row, by its `id`, or where `distinct` counts a row once -- or,
        // for `where o.id is null`, the rows it holds none for.
        //
        // Where the joined table is found by its `id` and the rows are
        // the first table's as they come, the same join may be read
        // through the `lookup`'s probe ([`Flat::probe`]): the list answers
        // a small joined table through the first table's index, and past
        // its 100 000 values the engine reads the probe, a row's match
        // looked up by its id, where the plain join was refused. Read as
        // the probe alone, a join to three rows of `vip` looked up each of
        // 100 001 users.
        if none || reads & !1 == 0 && (child == "id" || once) {
            let probe = child == "id" && inner && !none && !folds && !distinct;
            if inner || none {
                let some = semi(from, 1, child, parent, &mut filters[1], room)?;
                filters[0].push(match none {
                    true => Expr::Not(Box::new(some)),
                    false => some,
                });
            }
            sel.flat = join_flat(names, probe);
            let own = std::mem::take(&mut filters[0]);
            return driving(sel, from, items, own, None, room, distinct);
        }
        // The joined table's, the first table's a filter -- its key read
        // as the joined table's, which an inner join's rows hold too. Its
        // probe drives the joined table, the first table a `required`
        // level found by its `id`.
        if inner && reads & !3 == 0 && !first_more && (parent == "id" || once) {
            let probe = parent == "id" && !folds && !distinct;
            let some = semi(from, 0, parent, child, &mut filters[0], room)?;
            filters[1].push(some);
            let own = std::mem::take(&mut filters[1]);
            sel.flat = join_flat(names, probe);
            let key: Key = Some((parent, child));
            return driving(sel, from, items, own, key, room, distinct);
        }
    }
    if folds || distinct {
        return Err(FOLDED.into());
    }
    Ok(flat(sel, from, items, filters, keys, names, room)?)
}

/// What a statement read off a join without flat rows carries: the names
/// it writes ([`Flat::names`]) and whether its list may be probed.
fn join_flat(names: Option<Arc<JoinNames>>, probe: bool) -> Option<Box<Flat>> {
    Some(Box::new(Flat {
        names,
        probe,
        ..Flat::default()
    }))
}

/// The item a name with no table names -- by its `as`, or its label
/// written bare, `y` for `b.y` -- as SQL's `order by`, `group by` and
/// `having` take an item's name.
#[inline(never)]
fn named<'a>(from: &From, items: &'a [Item], f: &str) -> Option<&'a Item> {
    if f.contains('.') {
        return None;
    }
    items.iter().find(|i| {
        crate::walked(1);
        i.star.is_none() && (i.name == f || from.label(&i.name) == f)
    })
}

/// A join's items for its keys to ask for one after another ([`named`]),
/// looked through for the first few and looked up for the rest, as
/// [`Called`] is: each walk writes every item's label out.
struct Listed<'a> {
    from: &'a From,
    items: &'a [Item],
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    asked: usize,
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    many: fennec_core::maps::Map<String, usize>,
}

impl<'a> Listed<'a> {
    fn new(from: &'a From, items: &'a [Item]) -> Listed<'a> {
        Listed {
            from,
            items,
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            asked: 0,
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            many: Default::default(),
        }
    }

    fn first(&mut self, f: &str) -> Option<&'a Item> {
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        {
            self.asked = self.asked.saturating_add(1);
            if self.asked > FEW {
                if self.many.is_empty() {
                    crate::walked(self.items.len());
                    let plain = |(_, i): &(usize, &Item)| i.star.is_none();
                    for (at, i) in self.items.iter().enumerate().filter(plain) {
                        self.many.entry(i.name.clone()).or_insert(at);
                        self.many.entry(self.from.label(&i.name)).or_insert(at);
                    }
                }
                crate::walked(1);
                if f.contains('.') {
                    return None;
                }
                return self.items.get(*self.many.get(f)?);
            }
        }
        named(self.from, self.items, f)
    }
}

/// How many names are looked through before the rest are looked up
/// ([`LOOKED_UP`]).
const FEW: usize = 32;

/// The first of `asked` that is none of `names`: each looked for among them for
/// the first few asked, and looked up for the rest ([`LOOKED_UP`]).
#[inline(never)]
pub(crate) fn unlisted<'a>(
    names: impl Iterator<Item = &'a str> + Clone,
    asked: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let mut many: Option<fennec_core::maps::Map<&str, ()>> = None;
    for (i, name) in asked.enumerate() {
        let listed = if LOOKED_UP && i >= FEW {
            crate::walked(1);
            let all = || names.clone().map(|n| (n, ())).collect();
            many.get_or_insert_with(all).contains_key(name)
        } else {
            names.clone().any(|n| {
                crate::walked(1);
                n == name
            })
        };
        if !listed {
            return Some(name);
        }
    }
    None
}

/// What a text lists, in its order, each to be put once: asked of the few
/// there are one by one, and looked up past them ([`LOOKED_UP`]). The 56 000
/// fields of a join's list, 512 KB of text, were each compared with every one
/// before it, 19 s of a server's thread, and 30 000 of them each named again
/// in its `order by`, 200 s.
struct Once<T> {
    list: Vec<T>,
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    many: fennec_core::maps::Map<T, ()>,
    /// How many of `list` are in `many`.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    seen: usize,
}

impl<T: Clone + Eq + std::hash::Hash> Once<T> {
    fn with_capacity(n: usize) -> Once<T> {
        Once {
            list: Vec::with_capacity(n),
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            many: Default::default(),
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            seen: 0,
        }
    }

    /// Whether `one` is in the list.
    fn has<Q: Eq + std::hash::Hash + ?Sized>(&mut self, one: &Q) -> bool
    where
        T: std::borrow::Borrow<Q>,
    {
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        if self.list.len() > FEW {
            for x in self.list.iter().skip(self.seen) {
                crate::walked(1);
                self.many.insert(x.clone(), ());
            }
            self.seen = self.list.len();
            crate::walked(1);
            return self.many.contains_key(one);
        }
        self.list.iter().any(|x| {
            crate::walked(1);
            x.borrow() == one
        })
    }
}

/// A list's items by the names they answer under, the first of each, for the
/// keys to ask one after another: looked through for the first few, and looked
/// up for the rest ([`LOOKED_UP`]), as the engine's own
/// (`fennec_core::query::Named`). Each of 37 000 keys looked for among as many
/// items, 512 KB of text, was two seconds of a server's thread.
struct Called<'a> {
    list: &'a [Column],
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    asked: usize,
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    many: fennec_core::maps::Map<&'a str, usize>,
}

impl<'a> Called<'a> {
    fn new(list: &'a [Column]) -> Called<'a> {
        Called {
            list,
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            asked: 0,
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            many: Default::default(),
        }
    }

    /// The first item named `name`, and its place from 0.
    fn first(&mut self, name: &str) -> Option<(usize, &'a Column)> {
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        {
            self.asked = self.asked.saturating_add(1);
            if self.asked > FEW {
                if self.many.is_empty() {
                    crate::walked(self.list.len());
                    for (i, c) in self.list.iter().enumerate() {
                        self.many.entry(&c.name).or_insert(i);
                    }
                }
                crate::walked(1);
                let at = *self.many.get(name)?;
                return self.list.get(at).map(|c| (at, c));
            }
        }
        self.list.iter().enumerate().find(|(_, c)| {
            crate::walked(1);
            c.name == name
        })
    }
}

/// What `e`, an item, is to a key that names no item: a field, by its name, or
/// an aggregate of one as it is written. `count(*)` by another name than its
/// label's, which a field may have.
pub(crate) fn known_as(e: &Expr) -> Option<String> {
    match e {
        Expr::Call(name, args) if name == "count" && args.is_empty() => Some(ROWS.into()),
        e => label_of(e),
    }
}

/// `count(*)`, as an order's key has it until it is the item that counts.
const ROWS: &str = "count(*)";

/// A list's items for the keys beside it, by the name each answers under
/// ([`Called`]) and by what each is ([`known_as`]): looked up, as those are.
struct Items<'a> {
    list: &'a [Column],
    called: Called<'a>,
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    are: Option<fennec_core::maps::Map<String, usize>>,
}

impl<'a> Items<'a> {
    fn new(list: &'a [Column]) -> Items<'a> {
        Items {
            list,
            called: Called::new(list),
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            are: None,
        }
    }

    /// The first item that is `one`.
    fn that_is(&mut self, one: &str) -> Option<&'a Column> {
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        {
            let list = self.list;
            let are = self.are.get_or_insert_with(|| {
                crate::walked(list.len());
                let mut are = fennec_core::maps::Map::default();
                for (i, c) in list.iter().enumerate() {
                    if let Some(k) = known_as(&c.expr) {
                        are.entry(k).or_insert(i);
                    }
                }
                are
            });
            crate::walked(1);
            list.get(*are.get(one)?)
        }
        #[cfg(not(any(not(target_arch = "wasm32"), feature = "statements")))]
        self.list
            .iter()
            .find(|c| known_as(&c.expr).as_deref() == Some(one))
    }

    /// Whether an item called `name` is another thing than `field`.
    fn other(&mut self, name: &str, field: &str) -> bool {
        let named = self.called.first(name);
        named.is_some_and(|(_, c)| !matches!(&c.expr, Expr::Field(g) if g == field))
    }

    /// `f`, a key of a join's groups, as the engine has one, which knows the
    /// fields of one table and the list's names, and reads a name of the list
    /// first: an item's name, written with no table, as it is; else the field.
    /// An item called what that field is, and none that is the field, is refused.
    fn place(&mut self, from: &From, key: Key, f: &mut String) -> Result<(), Refused> {
        if from.owner(f).0.is_none() && self.called.first(f).is_some() {
            return Ok(());
        }
        let mut own = from.read(f, key);
        if self.other(own, own) {
            own = match self.that_is(own) {
                Some(c) => &c.name,
                None => return Err(taken(from, f, own)),
            };
        }
        if own != f {
            *f = own.to_string();
        }
        Ok(())
    }

    /// `f`, a name a join's `having` reads of its groups, as the engine has one,
    /// which reads the field a key is first, one of `keys`, and then the list's
    /// names: a name of the list, written with no table, as it is; else the
    /// field. Refused where an item is called what the field is, and where a
    /// name of the list is a key's in either table too.
    fn held(
        &mut self,
        from: &From,
        key: Key,
        f: &mut String,
        keys: &mut Once<&str>,
    ) -> Result<(), Refused> {
        let own = from.read(f, key);
        let listed = from.owner(f).0.is_none() && self.other(f, own);
        let keyed = keys.has(own);
        if listed {
            return match key.is_some() && (keyed || keys.has(f.as_str())) {
                true => Err(taken(from, f, f)),
                false => Ok(()),
            };
        }
        if !keyed && self.other(own, own) {
            return Err(taken(from, f, own));
        }
        if own != f {
            *f = own.to_string();
        }
        Ok(())
    }

    /// `f`, a key of an order over groups or `distinct` rows, by the name of
    /// the item it names, or is: a field its table qualifies, an aggregate. One
    /// that is none is left as written, for who says that the list has it not.
    fn order(&mut self, from: &From, key: Key, f: &mut String) -> Result<(), Refused> {
        if from.owner(f).0.is_none() && !f.contains('(') && self.called.first(f).is_some() {
            return Ok(());
        }
        let (name, is) = (from.label(f), from.label_of(f, key));
        let named = self.called.first(&name).map(|(_, c)| c);
        *f = match named {
            Some(c) if known_as(&c.expr).as_ref() == Some(&is) => name,
            _ => match self.that_is(&is) {
                Some(c) => c.name.clone(),
                None if named.is_some() => return Err(taken(from, f, &name)),
                None => return Ok(()),
            },
        };
        Ok(())
    }
}

/// What `f`, a key or a name beside one, is refused with where another item of
/// the list is called `name`, as `f` is written bare or as it is read.
#[cold]
#[inline(never)]
fn taken(from: &From, f: &str, name: &str) -> Refused {
    // An aggregate is told at the field it is of.
    let (word, read) = match folded(f) {
        Some((_, _, field)) => (field, "is an aggregate the list does not hold"),
        None if f == name => (f, "is a key of the groups too"),
        None if from.owner(f).1 == name => (f, "is the field"),
        None => (f, "is read by the key it is joined on"),
    };
    let why = format!(
        "`{f}` {read}, and `{name}` names another item of the list: give the item another name"
    );
    Refused::At(word.to_string(), why)
}

/// An `order`'s keys over groups by the names of the items they are: a field
/// `list` has `as city`, an aggregate it has `as n`, as [`Items::order`] has a
/// join's. One no item is, is left for the engine to refuse, and `count(*)` was
/// the item called `count`, whatever that was. For whoever makes a query of a
/// text, once its clauses are read: the parser, and REST's query string. A
/// stored definition's stay as they read.
#[inline(never)]
pub fn by_item(list: &[Column], order: &mut [Sort]) {
    if list.is_empty() || crate::stored() {
        return;
    }
    let mut items = Items::new(list);
    for s in order.iter_mut().filter(|s| s.expr.is_none()) {
        if items.called.first(&s.field).is_none() {
            if let Some(c) = items.that_is(&s.field) {
                s.field = c.name.clone();
            }
        }
    }
}

/// The group's keys, the `having` and the order of `sel`, a join read as one
/// table's `get`, over `list`, its items as that table has them. Each name is
/// told apart before it is written bare: with no table before it, a list's name
/// stands first, and a field is the first table's. Written bare first, `id`
/// was the key the tables are joined on wherever it stood: `select distinct
/// o.id, o.user_id .. order by id` came in the order of `user_id`, `group by
/// u.id, o.id` made the groups of `u.id` alone, and a `delete` by its `having`
/// took rows no group held.
#[inline(never)]
fn over_items(sel: &mut Select, from: &From, list: &[Column], key: Key) -> Result<(), Refused> {
    let mut items = Items::new(list);
    for g in &mut sel.group {
        match g {
            Expr::Field(f) => items.place(from, key, f)?,
            g => from.strip(g, key),
        }
    }
    if let Some(h) = &mut sel.having {
        let (mut fields, mut worked) = (Once::with_capacity(0), Vec::new());
        for g in &sel.group {
            let k = match g {
                Expr::Field(f) => items.called.first(f).map_or(g, |(_, c)| &c.expr),
                g => g,
            };
            match k {
                Expr::Field(f) => fields.list.push(f.as_str()),
                k => worked.push(k),
            }
        }
        let again = Again::written(
            &worked,
            h,
            None,
            Some(&|f, out| out.extend_from_slice(from.read(f, key).as_bytes())),
        );
        let mut told = Ok(());
        let _ = h.rewrite(&mut |e| {
            // A key written out again is that key, and an aggregate's names are
            // its rows': the fields, whatever the list calls an item.
            if again.key(e).is_some() || e.aggregate_name().is_some() {
                from.strip(e, key);
                return Ok(true);
            }
            if let (Expr::Field(f), Ok(())) = (e, &told) {
                told = items.held(from, key, f, &mut fields);
            }
            Ok(told.is_err())
        });
        told?;
    }
    for s in &mut sel.order {
        match &mut s.expr {
            Some(e) => from.strip(e, key),
            None => items.order(from, key, &mut s.field)?,
        }
    }
    Ok(())
}

/// The key of `sel`, as written, that is a field to SQL and an item of the
/// list here, and what to write: one its table qualifies, `z.s`, of a group,
/// `having` or an order over groups, where the list gives `s` to something
/// else; and, `by` written, one the list gives to what reads that very field,
/// `select upper(status) as status, count(*) .. group by status`. SQL groups
/// both by the field, and here a name of the list stands first, as
/// FennecQL's `group s` says it. `distinct`: the list's items are the groups;
/// over one table's whole rows the word itself is told, `select distinct *`.
/// A JOIN's qualified names are told once the table it reads is known
/// ([`over_items`]).
#[inline(never)]
pub(crate) fn misread<'a>(
    sel: &'a Select,
    from: Option<&From>,
    by: bool,
    distinct: bool,
) -> Option<(&'a str, String)> {
    // Each row is its own by its `id`, so one table's whole rows are none of
    // them another's double, whatever is listed beside them, where SQL drops
    // the rows alike.
    let whole = match &sel.project {
        Some(p) => p.iter().any(|t| t.ends_with(".*")),
        None => sel.aggregate.is_empty(),
    };
    let one = from.is_none_or(|f| f.tables.len() == 1);
    if distinct && whole && one {
        let why = "every row has an `id`, so `distinct` over whole rows drops none: name the \
                   fields, `select distinct city from users`";
        return Some(("distinct", why.into()));
    }
    let list = match sel.aggregate.is_empty() {
        true => &sel.computed,
        false => &sel.aggregate,
    };
    if list.is_empty() || !(distinct || !sel.group.is_empty() || !sel.aggregate.is_empty()) {
        return None;
    }
    // `f` as its table's, with no table before it.
    fn bare<'a>(from: Option<&From>, f: &'a str) -> &'a str {
        from.map_or(f, |from| from.owner(f).1)
    }
    let mut called = Called::new(list);
    // `after`: whether `f` is a key after `by`, else one of `having`'s names
    // or an order's.
    let mut ask = |f: &'a str, after: bool| {
        let name = bare(from, f);
        let qualified = name.len() < f.len();
        if !(if qualified { one } else { after }) {
            return None;
        }
        // The item it names, where that is not the field itself.
        let (at, Column { expr: e, .. }) = called.first(name)?;
        if matches!(e, Expr::Field(g) if bare(from, g) == name) {
            return None;
        }
        let why = if qualified {
            format!(
                "`{f}` is the field, and `{name}` names another item of the list: give the item \
                 another name"
            )
        } else {
            let mut read = Vec::new();
            e.referenced_fields(&mut read);
            // The field, or a path into it.
            let own = |r: &String| {
                let rest = bare(from, r).as_bytes().strip_prefix(f.as_bytes());
                matches!(rest, Some([] | [b'.', ..]))
            };
            if e.has_aggregate() || !read.iter().any(own) {
                return None;
            }
            format!(
                "`group by {f}` is the field to SQL, and here the list's `{f}`: write `group by \
                 {}` for the item, or give it another name to group by the field",
                at.saturating_add(1)
            )
        };
        Some((f, why))
    };
    for g in &sel.group {
        if let Expr::Field(f) = g {
            if let told @ Some(_) = ask(f, by) {
                return told;
            }
        }
    }
    if let (Some(h), Some(from), true) = (&sel.having, from, one) {
        let mut ask = |f| ask(f, false);
        // A group's key written again is that key, whatever the list calls it:
        // looked for in the few that would be refused.
        if outside(h, &Again::default(), &mut ask).is_some() {
            let mut called = Called::new(list);
            let mut key = |g: &'a Expr| {
                let item = match g {
                    Expr::Lit(Value::Int(n)) if by => {
                        list.get(usize::try_from(*n).ok()?.checked_sub(1)?)?
                    }
                    Expr::Field(f) => called.first(from.owner(f).1)?.1,
                    _ => return None,
                };
                Some(&item.expr)
            };
            let keys: Vec<&Expr> = sel.group.iter().map(|g| key(g).unwrap_or(g)).collect();
            let of =
                |f: &str, out: &mut Vec<u8>| out.extend_from_slice(bare(Some(from), f).as_bytes());
            let again = Again::written(&keys, h, Some(&of), Some(&of));
            if let told @ Some(_) = outside(h, &again, &mut ask) {
                return told;
            }
        }
    }
    let mut order = sel.order.iter().filter(|s| s.expr.is_none());
    order.find_map(|s| ask(&s.field, false))
}

/// The first `ask` tells of the fields `e` reads outside an aggregate, whose
/// argument is its rows', and outside a key of its group written `again`.
fn outside<'a, T>(
    e: &'a Expr,
    again: &Again,
    ask: &mut dyn FnMut(&'a str) -> Option<T>,
) -> Option<T> {
    match e {
        e if again.key(e).is_some() => None,
        Expr::Field(f) => ask(f),
        e if e.aggregate_name().is_some() => None,
        e => {
            let mut told = None;
            e.each_child(&mut |c| {
                if told.is_none() {
                    told = outside(c, again, ask);
                }
            });
            told
        }
    }
}

/// The keys of an order over rows that name an item, as the item reads:
/// its field, or what it works out.
#[inline(never)]
fn order_by_items(sel: &mut Select, from: &From, items: &[Item]) {
    let mut called = Listed::new(from, items);
    for s in &mut sel.order {
        if s.expr.is_some() {
            continue;
        }
        if let Some(i) = called.first(&s.field) {
            match &i.expr {
                Expr::Field(f) => s.field = f.clone(),
                e if i.star.is_none() => {
                    s.field.clear();
                    s.expr = Some(e.duplicate());
                }
                _ => {}
            }
        }
    }
}

/// The list of `sel` as SQL's items, its places in `sel` emptied.
#[inline(never)]
fn items(sel: &mut Select, from: &From) -> Vec<Item> {
    let mut out = Vec::new();
    if !sel.aggregate.is_empty() {
        for c in std::mem::take(&mut sel.aggregate) {
            out.push(Item {
                expr: c.expr,
                name: c.name,
                star: None,
            });
        }
        return out;
    }
    let computed = std::mem::take(&mut sel.computed);
    match sel.project.take() {
        None => {
            for t in 0..from.tables.len() {
                out.push(Item {
                    expr: Expr::Lit(Value::Null),
                    name: String::new(),
                    star: Some(t),
                });
            }
        }
        Some(names) => {
            let mut worked = Called::new(&computed);
            for name in names {
                if let Some((_, c)) = worked.first(&name) {
                    out.push(Item {
                        expr: c.expr.duplicate(),
                        name,
                        star: None,
                    });
                    continue;
                }
                let star = match from.owner(&name) {
                    (Some(t), "*") => Some(t),
                    _ => None,
                };
                out.push(Item {
                    expr: Expr::Field(name.clone()),
                    name,
                    star,
                });
            }
        }
    }
    out
}

/// `key in (get <table> select <col> where <its terms>)`: the rows of the
/// other table a filter, its terms taken from `terms`.
fn semi(
    from: &From,
    table: usize,
    col: &str,
    key: &str,
    terms: &mut Vec<Expr>,
    room: usize,
) -> Result<Expr, &'static str> {
    // Qualified, so that the driving table's strip places it.
    // `table` 0 or 1, of the two its callers read.
    #[allow(clippy::arithmetic_side_effects)]
    let t = &from.tables[1 - table];
    let at = t.alias.as_deref().unwrap_or(&t.collection);
    in_get(
        format!("{at}.{key}"),
        from,
        table,
        col.to_string(),
        std::mem::take(terms),
        // A term of the filter, under a `not` at most.
        room.saturating_sub(1),
    )
}

/// `left in (get <from's table> select <col> where <terms>)`, the terms'
/// names written bare: a tree `room` levels deep at most. It says that the two
/// are a key SQL pairs ([`Select::pairs`]).
fn in_get(
    left: String,
    from: &From,
    table: usize,
    col: String,
    terms: Vec<Expr>,
    room: usize,
) -> Result<Expr, &'static str> {
    let mut filter = joined(terms, room.saturating_sub(1))?;
    if let Some(f) = &mut filter {
        from.strip(f, None);
    }
    let inner = Select {
        collection: from.tables[table].collection.clone(),
        project: Some(vec![col]),
        filter,
        pairs: true,
        ..Select::default()
    };
    Ok(Expr::InSelect(Box::new(Expr::Field(left)), Box::new(inner)))
}

/// An `order`'s names with no table beside a list that answers every column of
/// a table after the first, `select o.* from users u join orders o .. order by
/// created_at`: SQL's is the list's, `o`'s where it has one, and with no schema
/// read it was `u`'s, whose `created_at` or `id` put the rows in another order.
/// `id` every table has, and a `distinct` orders by what it lists; any other is
/// refused. `same`: a key by one name in both, which `using` pairs.
#[inline(never)]
fn starred(
    order: &mut [Sort],
    from: &From,
    items: &[Item],
    distinct: bool,
    same: &dyn Fn(usize, &str) -> bool,
) -> Result<(), Refused> {
    let table = items.iter().find_map(|i| i.star.filter(|t| *t > 0));
    let Some((t, of)) = table.and_then(|t| Some((t, from.tables.get(t)?))) else {
        return Ok(());
    };
    if crate::stored() {
        return Ok(());
    }
    let of = of.alias.as_ref().unwrap_or(&of.collection);
    let mut called = Listed::new(from, items);
    for s in order.iter_mut().filter(|s| s.expr.is_none()) {
        let f = &s.field;
        if from.owner(f).0.is_some() || f.contains('(') || called.first(f).is_some() || same(t, f) {
            continue;
        }
        let named = format!("{of}.{f}");
        if !distinct && f != "id" {
            let why = format!(
                "`{f}` may be `{named}`, which the list answers, or the first table's: name its \
                 table"
            );
            return Err(Refused::At(f.clone(), why));
        }
        s.field = named;
    }
    Ok(())
}

/// `sel` as the `get` of one table -- the first, or with `key` the second,
/// the first's key read as its own -- its filter `terms`. `distinct`: its rows
/// are made groups of its items after, which an order names by what they are
/// called. A stored definition has the tree its digest is of.
fn driving(
    mut sel: Select,
    from: &From,
    items: Vec<Item>,
    terms: Vec<Expr>,
    key: Key,
    room: usize,
    distinct: bool,
) -> Result<Select, Refused> {
    let at = key.map_or(0, |_| 1);
    sel.collection = from.tables[at].collection.clone();
    sel.filter = joined(terms, room)?;
    // An item `o.*` alone is every field; beside others it is refused as
    // a field named `*`, by the engine.
    let star = items.len() == 1 && items[0].star.is_some();
    let folds = !sel.group.is_empty() || sel.having.is_some() || items_fold(&items);
    // Whether its keys are its items' names, each row of a `distinct` a group.
    let over = (folds || distinct && !star) && !crate::stored();
    if !folds && (!distinct || crate::stored()) {
        order_by_items(&mut sel, from, &items);
    }
    let mut list = Vec::with_capacity(items.len());
    for mut i in items.into_iter().filter(|_| !star) {
        if Some(&i.name) == label_of(&i.expr).as_ref() {
            i.name = from.label(&i.name);
        }
        from.strip(&mut i.expr, key);
        list.push(Column {
            expr: i.expr,
            name: i.name,
        });
    }
    if over {
        over_items(&mut sel, from, &list, key)?;
        if let Some(f) = &mut sel.filter {
            from.strip(f, key);
        }
    }
    if folds {
        sel.aggregate = list;
    } else {
        for c in list {
            let names = sel.project.get_or_insert_with(Vec::new);
            names.push(c.name.clone());
            if !matches!(&c.expr, Expr::Field(f) if *f == c.name) {
                sel.computed.push(c);
            }
        }
    }
    if !over {
        bare(&mut sel, from, key);
    }
    Ok(sel)
}

/// Whether any item folds rows: an aggregating list.
#[inline(never)]
fn items_fold(items: &[Item]) -> bool {
    items.iter().any(|i| i.expr.has_aggregate())
}

/// Every name of `sel` but its list written bare: its filter, keys,
/// `having` and order, and for an alias alone its list too.
fn bare(sel: &mut Select, from: &From, key: Option<(&str, &str)>) {
    if let Some(f) = &mut sel.filter {
        from.strip(f, key);
    }
    for g in &mut sel.group {
        from.strip(g, key);
    }
    if let Some(h) = &mut sel.having {
        from.strip(h, key);
    }
    let grouped = !sel.aggregate.is_empty() || !sel.group.is_empty();
    for s in &mut sel.order {
        match &mut s.expr {
            Some(e) => from.strip(e, key),
            // Over groups a key names a column, by its label.
            None if grouped => s.field = from.label(&s.field),
            None => {
                let mut f = Expr::Field(std::mem::take(&mut s.field));
                from.strip(&mut f, key);
                if let Expr::Field(f) = f {
                    s.field = f;
                }
            }
        }
    }
    // An alias alone: the list's names too.
    if from.tables.len() == 1 {
        for c in sel.aggregate.iter_mut().chain(&mut sel.computed) {
            if Some(&c.name) == label_of(&c.expr).as_ref() {
                c.name = from.label(&c.name);
            }
            from.strip(&mut c.expr, None);
        }
        let mut worked = Called::new(&sel.computed);
        for p in sel.project.as_mut().map_or(&mut [][..], |p| &mut p[..]) {
            if worked.first(p).is_none() {
                *p = from.owner(p).1.to_string();
            }
        }
        if let Some(p) = &sel.project {
            if let [one] = &p[..] {
                if one == "*" {
                    sel.project = None;
                }
            }
        }
        for m in &mut sel.marks {
            m.field = from.owner(&m.field).1.to_string();
        }
        for f in &mut sel.facets {
            f.field = from.owner(&f.field).1.to_string();
        }
    }
}

/// The name of a column worked out of the first table's row in that row,
/// `name` its answer's: one no field has, a `.` after it, where `fields`, the
/// table's own that the list answers beside it, hold one of that name. Under
/// the one name the row's column was the worked out, so that `t.n + 1 as n,
/// t.n as was` answered the sum twice. A stored definition's text reads as it
/// did (`crate::stored`). The fields are in order where they are looked up
/// ([`LOOKED_UP`]).
fn worked_out(name: &str, fields: &[String]) -> String {
    let held = match LOOKED_UP {
        true => {
            let at = fields.binary_search_by(|f| {
                crate::walked(1);
                f.as_str().cmp(name)
            });
            at.is_ok()
        }
        false => fields.iter().any(|f| f == name),
    };
    let mut out = name.to_string();
    if held && !crate::stored() {
        out.push('.');
    }
    out
}

/// The join's rows as SQL answers them: a `lookup` from each table to the
/// next, flat ([`Flat`]). The order is the first table's, whose rows the
/// chain hangs off -- a joined table's would order each row's children
/// alone, which no SQL order is -- and the page is the first table's where
/// every join finds a row by its `id`, at most one a row, and else cut
/// from the flat rows, the first table read as far as the page could need.
#[inline(never)]
fn flat(
    mut sel: Select,
    from: &From,
    items: Vec<Item>,
    mut filters: Vec<Vec<Expr>>,
    mut keys: Vec<(Vec<String>, Vec<String>)>,
    names: Option<Arc<JoinNames>>,
    room: usize,
) -> Result<Select, &'static str> {
    let n = from.tables.len();
    order_by_items(&mut sel, from, &items);
    for s in &sel.order {
        let at = match &s.expr {
            Some(e) => from.levels(e),
            None => 1 << from.owner(&s.field).0.unwrap_or(0),
        };
        if at & !1 != 0 {
            return Err(
                "a join's rows are put in order by the first table's columns: name \
                        the table it orders by first",
            );
        }
    }
    let mut projects: Vec<Option<Once<String>>> = Vec::with_capacity(n);
    for _ in 0..n {
        projects.push(Some(Once::with_capacity(0)));
    }
    // The first table's fields the list answers as they are, where it works
    // one out beside them ([`worked_out`]).
    let mut fields = Vec::new();
    if items.iter().any(|i| !matches!(i.expr, Expr::Field(_))) {
        for i in &items {
            if let Expr::Field(f) = &i.expr {
                let (t, bare) = from.owner(f);
                if t.unwrap_or(0) == 0 {
                    fields.push(bare.to_string());
                }
            }
        }
        if LOOKED_UP {
            fields.sort_unstable();
        }
    }
    let mut columns = Vec::new();
    for mut i in items {
        if let Some(t) = i.star {
            projects[t] = None;
            columns.push(FlatColumn {
                level: t,
                column: String::new(),
                name: String::new(),
            });
            continue;
        }
        if Some(&i.name) == label_of(&i.expr).as_ref() {
            i.name = from.label(&i.name);
        }
        let column = match i.expr {
            Expr::Field(f) => {
                let (t, bare) = from.owner(&f);
                let (t, column) = (t.unwrap_or(0), bare.to_string());
                if let Some(p) = &mut projects[t] {
                    if !p.has(&column) {
                        p.list.push(column.clone());
                    }
                }
                FlatColumn {
                    level: t,
                    column,
                    name: i.name,
                }
            }
            mut e => {
                if from.levels(&e) & !1 != 0 {
                    return Err(
                        "a column worked out of a row reads the first table's columns; \
                                a joined table's are listed as they are",
                    );
                }
                from.strip(&mut e, None);
                if projects[0].is_none() {
                    return Err("`o.*` beside a column worked out of the row: name the fields");
                }
                let column = worked_out(&i.name, &fields);
                if let Some(p) = &mut projects[0] {
                    p.list.push(column.clone());
                }
                sel.computed.push(Column {
                    expr: e,
                    name: column.clone(),
                });
                FlatColumn {
                    level: 0,
                    column,
                    name: i.name,
                }
            }
        };
        columns.push(column);
    }
    // A row of each table at most, by `id`: the first table's page is the
    // flat rows'.
    let by_id = keys[1..].iter().all(|(c, _)| c.len() == 1 && c[0] == "id");
    // The chain, the last level first.
    let mut next: Option<Box<Lookup>> = None;
    for j in (1..n).rev() {
        let mut filter = joined(std::mem::take(&mut filters[j]), room)?;
        if let Some(f) = &mut filter {
            from.strip(f, None);
        }
        let (on, parent) = std::mem::take(&mut keys[j]);
        // `j` past 0: the join of table `j`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            next = Some(Box::new(Lookup {
                collection: from.tables[j].collection.clone(),
                on,
                parent,
                project: projects[j].take().map(|p| p.list),
                filter,
                required: !from.joins[j - 1].left,
                next,
                ..Lookup::default()
            }));
        }
    }
    sel.lookup = next.map(|l| *l);
    sel.project = projects[0].take().map(|p| p.list);
    sel.filter = joined(std::mem::take(&mut filters[0]), room)?;
    bare(&mut sel, from, None);
    let mut page = Flat {
        columns,
        names,
        ..Flat::default()
    };
    if !by_id {
        page.offset = std::mem::take(&mut sel.offset);
        page.limit = sel.limit.take();
        sel.limit = match (page.limit, page.offset) {
            (Some(Count::N(l)), Count::N(o)) => Some(Count::N(l.saturating_add(o))),
            _ => None,
        };
    }
    sel.flat = Some(Box::new(page));
    Ok(sel)
}

/// SQL's correlated `exists (select 1 from <inner> where <filter>)`: the
/// one equality of `filter` between a column of `inner` and one of a table
/// `around` names -- `o.customer_id = c.id` -- as `c.id in (get orders
/// select customer_id where <the rest>)`. A name with no table, or the
/// query's own, is the query's, as SQL reads it first. The column around
/// is written bare where the statement reads one collection, and as
/// written in a join's, which places it.
#[inline(never)]
pub(crate) fn correlate(
    inner: &From,
    around: &From,
    filter: Option<Expr>,
    room: usize,
    null_safe: &mut [(String, String)],
) -> Result<Expr, &'static str> {
    const ONE: &str = "an `exists` reads the row around it by one equality, `where \
                       o.customer_id = c.id`";
    in_order(null_safe);
    let outside = |f: &str| inner.owner(f).0.is_none() && around.owner(f).0.is_some();
    let mut own = Vec::new();
    let mut key: Option<(String, String)> = None;
    for t in terms(filter) {
        let mut around = false;
        t.each_field(&mut |f| around |= outside(f));
        if !around {
            own.push(t);
            continue;
        }
        let pair = match &t {
            Expr::Cmp(CmpOp::Eq, a, b) => match (&**a, &**b) {
                (Expr::Field(a), Expr::Field(b)) if pairs_nulls(a, b, null_safe) => {
                    return Err(NULLS)
                }
                (Expr::Field(a), Expr::Field(b)) if outside(b) && !outside(a) => Some((a, b)),
                (Expr::Field(a), Expr::Field(b)) if outside(a) && !outside(b) => Some((b, a)),
                _ => None,
            },
            _ => None,
        };
        match (pair, &key) {
            (Some((here, there)), None) => {
                key = Some((inner.owner(here).1.to_string(), there.clone()));
            }
            _ => return Err(ONE),
        }
    }
    let Some((here, there)) = key else {
        return Err(ONE);
    };
    let there = match around.tables.len() {
        1 => around.owner(&there).1.to_string(),
        _ => there,
    };
    in_get(there, inner, 0, here, own, room)
}

/// Whether a sort key is SQL's distance operator, which `near` reads.
#[inline(never)]
pub(crate) fn sort_is_distance(s: &Sort) -> bool {
    matches!(&s.expr, Some(Expr::Call(name, _)) if name.starts_with('<'))
}

/// Whether `sel`'s rows come best first: a `near`, by its clause or SQL's
/// distance, or a `match` no `order` makes a filter of.
#[inline(never)]
pub(crate) fn ranked(sel: &Select) -> bool {
    sel.near.is_some()
        || match sel.order.first() {
            Some(first) => sort_is_distance(first),
            None => sel.matcher.is_some(),
        }
}
