//! The draw: the collections the model's runs make, the statements and
//! their FennecQL, and the generator drawing them, a seed's steps as one
//! `Rng` draws them. It reads fennec-core's public API alone and nothing of
//! the files beside it, so that a crate outside takes it by `#[path]`
//! (fennec-sim, docs/design/simulation.md): what a statement is drawn
//! against is a [`Known`], here the model. Nor does it ask `cfg!`, which
//! would read the features of the crate taking it: the `Known` says what
//! the build answers.

use fennec_core::prelude::Value;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;

// ------------------------------------------------------------- the draw

/// xorshift64*, as `num.rs`'s tests draw. The seed goes through splitmix64
/// first, so seeds 0, 1, 2 start far apart and none is the zero state
/// xorshift never leaves.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn seeded(seed: u64) -> Rng {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Rng((z ^ (z >> 31)) | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub(crate) fn upto(&mut self, n: usize) -> usize {
        self.below(n as u64) as usize
    }

    pub(crate) fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    pub(crate) fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }

    pub(crate) fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.upto(xs.len())]
    }
}

// ------------------------------------------------------ the collections

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum C {
    A,
    B,
    T,
    /// A graph run's ([`Step::Graph`]), empty but within one.
    Z,
}

/// The collections the generator draws statements over.
pub(crate) const COLLECTIONS: [C; 3] = [C::A, C::B, C::T];
/// Every collection: what an open or a crash may change.
pub(crate) const ALL: [C; 4] = [C::A, C::B, C::T, C::Z];

impl C {
    pub(crate) fn name(self) -> &'static str {
        match self {
            C::A => "a",
            C::B => "b",
            C::T => "t",
            C::Z => "z",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ty {
    Int,
    Text,
    Time,
    Vector,
    /// A vector of halves, `vector<3, f16>`.
    Half,
    /// A graph run's vectors, eight wide, and as halves.
    Wide,
    WideHalf,
    Sparse,
    Point,
}

impl Ty {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Ty::Int => "int",
            Ty::Text => "text",
            Ty::Time => "timestamp",
            Ty::Vector => "vector<3>",
            Ty::Half => "vector<3, f16>",
            Ty::Wide => "vector<8>",
            Ty::WideHalf => "vector<8, f16>",
            Ty::Sparse => "sparse<6>",
            Ty::Point => "geo",
        }
    }

    /// How far a score may stand from the cosine of the vector as written:
    /// a field of halves holds each component rounded, and scores the
    /// vector made unit length in halves.
    pub(crate) fn slack(self) -> f64 {
        match self {
            Ty::Half | Ty::WideHalf => 4e-3,
            _ => 1e-5,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ix {
    None,
    Hash,
    Sorted,
    Unique,
    Text,
    Graph,
    /// A graph over int8 codes, and over bit codes: `near` orders the
    /// candidates by the documents' own vectors.
    Int8,
    Bit,
    Inverted,
    Geo,
    /// `@ttl`: the collection's `ttl` says for how long.
    Ttl,
    /// A graph run's three, each linking with a narrower beam than the
    /// defaults (`m` 16, `ef_construction` 200): thousands of vectors a
    /// run, where `b`'s graphs hold a few.
    Run,
    RunBit,
    RunInt8,
}

impl Ix {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Ix::None | Ix::Ttl => "",
            Ix::Hash => " @hash",
            Ix::Sorted => " @sorted",
            Ix::Unique => " @unique",
            Ix::Text => " @text",
            Ix::Graph => " @hnsw(cosine)",
            Ix::Int8 => " @hnsw(cosine, quant=int8)",
            Ix::Bit => " @hnsw(cosine, quant=bit)",
            Ix::Inverted => " @inverted",
            Ix::Geo => " @geo",
            Ix::Run => " @hnsw(cosine, m=8, ef_construction=32)",
            Ix::RunBit => " @hnsw(cosine, quant=bit, m=8, ef_construction=32)",
            Ix::RunInt8 => " @hnsw(cosine, quant=int8, m=8, ef_construction=32)",
        }
    }

    /// Whether it is a graph, `@hnsw`, of any kind.
    pub(crate) fn graph(self) -> bool {
        matches!(
            self,
            Ix::Graph | Ix::Int8 | Ix::Bit | Ix::Run | Ix::RunBit | Ix::RunInt8
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub(crate) name: String,
    pub(crate) ty: Ty,
    pub(crate) ix: Ix,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Composite {
    pub(crate) keys: Vec<String>,
    pub(crate) unique: bool,
}

/// A row's fields; a field it does not hold is `null`.
pub(crate) type Row = BTreeMap<String, Value>;

#[derive(Clone, Debug)]
pub(crate) struct Coll {
    pub(crate) name: &'static str,
    pub(crate) fields: Vec<Field>,
    pub(crate) composites: Vec<Composite>,
    /// Every row the store holds, those past their time among them.
    pub(crate) rows: BTreeMap<u64, Rc<Row>>,
    pub(crate) next_id: u64,
    /// How long after `at` a row of `t` is past its time, in milliseconds.
    pub(crate) ttl: Option<i64>,
    /// The ids rows lately left, the newest last: a write naming one makes
    /// the row again, where an index may still hold what it held.
    pub(crate) freed: Vec<u64>,
}

/// The twins: fields written the same value each write, one answered by
/// the scan and the others through an index -- what holds every index to
/// the plain scan. The first of each is the scan's.
pub(crate) const N: [&str; 3] = ["n", "nh", "ns"];
pub(crate) const U: [&str; 2] = ["uu", "u"];
pub(crate) const P: [&str; 2] = ["p2", "p"];
pub(crate) const Q: [&str; 2] = ["q2", "q"];
pub(crate) const L: [&str; 2] = ["loc2", "loc"];
pub(crate) const AT: [&str; 2] = ["at2", "at"];
/// `b`'s vectors, each a graph of another kind: over `f32`s, over int8
/// codes, over bit codes -- the vectors whole until it holds 2 048, as a
/// graph run's does in the weekly run -- and over halves. Each is held to
/// `near ... exact` and to the model, as the scan's twin is to an index.
pub(crate) const V: [&str; 4] = ["v", "v8", "vb", "vh"];
/// A graph run's vectors, a graph of each kind: over `f32`s, over bit
/// codes, and over int8 codes of halves.
pub(crate) const Z: [&str; 3] = ["e", "eb", "eh"];
/// The names `alter` adds, renames and drops; the twins stay as made.
pub(crate) const EXTRA: [&str; 4] = ["x0", "x1", "x2", "x3"];
pub(crate) const TTL: i64 = 10_000;
/// Where the clock starts: 2023-11-14, in milliseconds.
pub(crate) const START: i64 = 1_700_000_000_000;

pub(crate) const WORDS: [&str; 5] = ["fox", "dog", "cat", "owl", "bee"];
pub(crate) const LETTERS: [&str; 4] = ["a", "b", "c", "d"];
/// Few, so that rows share them: a vector written again is one node of
/// the graph, the rest aliases.
pub(crate) const VECTORS: [[f32; 3]; 6] = [
    [1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, 1.0],
    [1.0, 1.0, 0.0],
    [0.5, 0.5, 1.0],
    [-1.0, 0.0, 0.0],
];
pub(crate) const LONS: [f64; 5] = [10.0, 10.5, 11.0, 11.5, 12.0];
pub(crate) const LATS: [f64; 5] = [44.0, 44.5, 45.0, 45.5, 46.0];

pub(crate) fn field(name: &str, ty: Ty, ix: Ix) -> Field {
    Field {
        name: name.to_string(),
        ty,
        ix,
    }
}

/// The collections a run makes, empty, in [`C`]'s order: here rather than
/// in the model, so that a crate taking this file makes the ones its
/// statements are drawn over. `geo` is whether the build reads points.
pub(crate) fn collections(geo: bool) -> [Coll; 4] {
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
    if geo {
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
    [a, b, t, z]
}

/// The statement that makes `coll`.
pub(crate) fn create(coll: &Coll) -> String {
    let mut s = format!("create collection {} (", coll.name);
    for (i, f) in coll.fields.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{} {}{}", f.name, f.ty.word(), f.ix.word());
        if f.ix == Ix::Ttl {
            let _ = write!(s, " @ttl({}s)", coll.ttl.expect("a ttl") / 1000);
        }
    }
    for k in &coll.composites {
        let kind = if k.unique { "unique" } else { "sorted" };
        let _ = write!(s, ", @{kind}({})", k.keys.join(", "));
    }
    s.push(')');
    s
}

impl Coll {
    pub(crate) fn new(name: &'static str, fields: Vec<Field>) -> Coll {
        Coll {
            name,
            fields,
            composites: Vec::new(),
            rows: BTreeMap::new(),
            next_id: 1,
            ttl: None,
            freed: Vec::new(),
        }
    }

    /// The row `id` taken out -- deleted, swept or let go of past its time
    /// -- and its id kept among the freed.
    pub(crate) fn let_go(&mut self, id: u64) {
        if self.rows.remove(&id).is_some() {
            self.freed.retain(|f| *f != id);
            if self.freed.len() == 4 {
                self.freed.remove(0);
            }
            self.freed.push(id);
        }
    }

    pub(crate) fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.field(name).is_some()
    }

    pub(crate) fn columns(&self) -> Vec<String> {
        let mut c = vec!["id".to_string()];
        c.extend(self.fields.iter().map(|f| f.name.clone()));
        c
    }

    pub(crate) fn values(&self, id: u64, row: &Row, columns: &[String]) -> Vec<Value> {
        columns
            .iter()
            .map(|c| match c.as_str() {
                "id" => Value::Int(id as i64),
                f => row.get(f).cloned().unwrap_or(Value::Null),
            })
            .collect()
    }

    pub(crate) fn has_unique(&self) -> bool {
        self.fields.iter().any(|f| f.ix == Ix::Unique) || self.composites.iter().any(|c| c.unique)
    }

    /// The rows other than `me` holding one of `row`'s unique values: by
    /// field in the order they are declared, each ascending, then by index
    /// over several fields -- the order the engine finds them in, whose
    /// first an upsert sets.
    pub(crate) fn holders(&self, row: &Row, me: u64) -> Vec<u64> {
        let mut out = Vec::new();
        for f in self.fields.iter().filter(|f| f.ix == Ix::Unique) {
            let Some(v) = row.get(&f.name) else { continue };
            for (id, other) in &self.rows {
                if *id != me && other.get(&f.name).is_some_and(|w| same(v, w)) {
                    out.push(*id);
                }
            }
        }
        for c in self.composites.iter().filter(|c| c.unique) {
            let Some(vs) = c
                .keys
                .iter()
                .map(|k| row.get(k))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            for (id, other) in &self.rows {
                let all = c
                    .keys
                    .iter()
                    .zip(&vs)
                    .all(|(k, v)| other.get(k).is_some_and(|w| same(v, w)));
                if *id != me && all {
                    out.push(*id);
                }
            }
        }
        out
    }

    /// Whether the row `id` is past its time at `cut`, now less the ttl.
    pub(crate) fn expired(&self, id: u64, cut: i64) -> bool {
        self.rows
            .get(&id)
            .is_some_and(|row| matches!(row.get("at"), Some(Value::Timestamp(t)) if *t <= cut))
    }

    pub(crate) fn alive(&self, row: &Row, cut: Option<i64>) -> bool {
        // The row's `at` looked up only where a ttl makes it matter: every
        // read the model answers asks this of every row.
        let Some(cut) = cut else {
            return true;
        };
        match row.get("at") {
            Some(Value::Timestamp(t)) => *t > cut,
            _ => true,
        }
    }

    /// The fields a filter, an order or a write of the generator's reads:
    /// those holding numbers, text and times.
    pub(crate) fn plain(&self) -> Vec<String> {
        self.fields
            .iter()
            .filter(|f| matches!(f.ty, Ty::Int | Ty::Text | Ty::Time))
            .map(|f| f.name.clone())
            .collect()
    }
}

/// Two values the engine finds equal: of one kind and the same, a time
/// and an int by their milliseconds.
pub(crate) fn same(a: &Value, b: &Value) -> bool {
    compare(a, b) == Some(Ordering::Equal)
}

pub(crate) fn number(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) | Value::Timestamp(i) => Some(*i),
        _ => None,
    }
}

/// Two values in their order, where the model knows it: numbers by value,
/// texts by their bytes.
pub(crate) fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Text(x), Value::Text(y)) => Some(x.as_bytes().cmp(y.as_bytes())),
        _ => Some(number(a)?.cmp(&number(b)?)),
    }
}

/// A key of `order`: `null` first, then the values.
pub(crate) fn order_key(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        _ => compare(a, b).expect("a field holds one kind"),
    }
}

/// `v` as a field of type `ty` takes it, or `None` where it is refused.
pub(crate) fn fits(ty: Ty, v: &Value) -> Option<Value> {
    match (ty, v) {
        (_, Value::Null)
        | (Ty::Int, Value::Int(_))
        | (Ty::Text, Value::Text(_))
        | (Ty::Time, Value::Timestamp(_))
        | (Ty::Vector | Ty::Half | Ty::Wide | Ty::WideHalf, Value::Vector(_))
        | (Ty::Sparse, Value::Sparse(..))
        | (Ty::Point, Value::List(_)) => Some(v.clone()),
        (Ty::Time, Value::Int(t)) => Some(Value::Timestamp(*t)),
        _ => None,
    }
}

pub(crate) fn point(lon: f64, lat: f64) -> Value {
    Value::List(vec![Value::Float(lon), Value::Float(lat)])
}

pub(crate) fn lon_lat(v: &Value) -> Option<(f64, f64)> {
    match v {
        Value::List(xs) => match xs.as_slice() {
            [Value::Float(lon), Value::Float(lat)] => Some((*lon, *lat)),
            _ => None,
        },
        _ => None,
    }
}

/// Whether two sparse vectors share a place: a dot product above zero, as
/// every value drawn is.
pub(crate) fn overlaps(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Sparse(_, x), Value::Sparse(_, y)) => {
            x.iter().any(|(i, _)| y.iter().any(|(j, _)| i == j))
        }
        _ => false,
    }
}

// ------------------------------------------------------- the statements

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Op {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
        }
    }

    pub(crate) fn holds(self, o: Ordering) -> bool {
        match self {
            Op::Eq => o.is_eq(),
            Op::Ne => o.is_ne(),
            Op::Lt => o.is_lt(),
            Op::Le => o.is_le(),
            Op::Gt => o.is_gt(),
            Op::Ge => o.is_ge(),
        }
    }
}

pub(crate) const OPS: [Op; 6] = [Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge];

/// A filter, as the model reads it: two-valued, a comparison with `null`
/// false but for `!=`.
#[derive(Clone, Debug)]
pub(crate) enum F {
    Cmp(String, Op, Value),
    In(String, Vec<Value>),
    Between(String, Value, Value),
    /// `is null`, or `is not null` when true.
    Null(String, bool),
    Id(Op, u64),
    Ids(Vec<u64>),
    And(Box<F>, Box<F>),
    Or(Box<F>, Box<F>),
    Not(Box<F>),
    /// `expired()`: the rows past their time, the living left out.
    Expired,
    Within(String, [f64; 4]),
}

impl F {
    pub(crate) fn asks_expired(&self) -> bool {
        match self {
            F::Expired => true,
            F::And(a, b) | F::Or(a, b) => a.asks_expired() || b.asks_expired(),
            F::Not(a) => a.asks_expired(),
            _ => false,
        }
    }

    pub(crate) fn eval(&self, id: u64, row: &Row, cut: Option<i64>) -> bool {
        let at = |f: &str| row.get(f);
        match self {
            F::Cmp(f, op, lit) => match at(f) {
                None => *op == Op::Ne,
                Some(v) => op.holds(compare(v, lit).expect("checked")),
            },
            F::In(f, lits) => at(f).is_some_and(|v| lits.iter().any(|l| same(v, l))),
            F::Between(f, lo, hi) => at(f).is_some_and(|v| {
                compare(v, lo).expect("checked").is_ge() && compare(v, hi).expect("checked").is_le()
            }),
            F::Null(f, not) => at(f).is_none() != *not,
            F::Id(op, n) => op.holds(id.cmp(n)),
            F::Ids(ids) => ids.contains(&id),
            F::And(a, b) => a.eval(id, row, cut) && b.eval(id, row, cut),
            F::Or(a, b) => a.eval(id, row, cut) || b.eval(id, row, cut),
            F::Not(a) => !a.eval(id, row, cut),
            F::Expired => match (cut, at("at")) {
                (Some(cut), Some(Value::Timestamp(t))) => *t <= cut,
                _ => false,
            },
            F::Within(f, [w, s, e, n]) => at(f)
                .and_then(lon_lat)
                .is_some_and(|(lon, lat)| *w <= lon && lon <= *e && *s <= lat && lat <= *n),
        }
    }

    pub(crate) fn renamed(&self, from: &str, to: &str) -> F {
        let name = |f: &String| if f == from { to.to_string() } else { f.clone() };
        match self {
            F::Cmp(f, op, v) => F::Cmp(name(f), *op, v.clone()),
            F::In(f, vs) => F::In(name(f), vs.clone()),
            F::Between(f, a, b) => F::Between(name(f), a.clone(), b.clone()),
            F::Null(f, not) => F::Null(name(f), *not),
            F::Within(f, b) => F::Within(name(f), *b),
            F::And(a, b) => F::And(Box::new(a.renamed(from, to)), Box::new(b.renamed(from, to))),
            F::Or(a, b) => F::Or(Box::new(a.renamed(from, to)), Box::new(b.renamed(from, to))),
            F::Not(a) => F::Not(Box::new(a.renamed(from, to))),
            other => other.clone(),
        }
    }

    pub(crate) fn text(&self) -> String {
        match self {
            F::Cmp(f, op, v) => format!("{f} {} {}", op.word(), lit(v)),
            F::In(f, vs) => format!("{f} in [{}]", list(vs)),
            F::Between(f, a, b) => format!("{f} between {} and {}", lit(a), lit(b)),
            F::Null(f, false) => format!("{f} is null"),
            F::Null(f, true) => format!("{f} is not null"),
            F::Id(op, n) => format!("id {} {n}", op.word()),
            F::Ids(ids) => format!(
                "id in [{}]",
                ids.iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            F::And(a, b) => format!("({} and {})", a.text(), b.text()),
            F::Or(a, b) => format!("({} or {})", a.text(), b.text()),
            F::Not(a) => format!("not ({})", a.text()),
            F::Expired => "expired()".to_string(),
            F::Within(f, [w, s, e, n]) => format!("within({f}, [{w}, {s}, {e}, {n}])"),
        }
    }
}

pub(crate) fn lit(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Int(i) | Value::Timestamp(i) => i.to_string(),
        Value::Text(s) => format!("\"{s}\""),
        Value::Vector(xs) => format!(
            "[{}]",
            xs.iter().map(f32::to_string).collect::<Vec<_>>().join(", ")
        ),
        // A sparse vector's text counts its places from 1, as pgvector's.
        Value::Sparse(dim, es) => format!(
            "\"{{{}}}/{dim}\"",
            es.iter()
                .map(|(i, x)| format!("{}:{x}", i + 1))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::List(_) => {
            let (lon, lat) = lon_lat(v).expect("a point");
            format!("[{lon}, {lat}]")
        }
        other => unreachable!("no literal for {other:?}"),
    }
}

pub(crate) fn list(vs: &[Value]) -> String {
    vs.iter().map(lit).collect::<Vec<_>>().join(", ")
}

/// A `set` value: worked out over the row as it was.
#[derive(Clone, Debug)]
pub(crate) enum Ex {
    Lit(Value),
    /// `f + k`
    Plus(String, i64),
    /// `coalesce(f, 0) + k`
    Coalesce(String, i64),
    /// `coalesce(f, 0) + new.g`, an upsert's.
    Merge(String, String),
}

impl Ex {
    pub(crate) fn text(&self) -> String {
        match self {
            Ex::Lit(v) => lit(v),
            Ex::Plus(f, k) => format!("{f} + {k}"),
            Ex::Coalesce(f, k) => format!("coalesce({f}, 0) + {k}"),
            Ex::Merge(f, g) => format!("coalesce({f}, 0) + new.{g}"),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Doc {
    pub(crate) id: Option<u64>,
    pub(crate) values: Vec<(String, Value)>,
}

impl Doc {
    pub(crate) fn text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(id) = self.id {
            parts.push(format!("id: {id}"));
        }
        for (f, v) in &self.values {
            parts.push(format!("{f}: {}", lit(v)));
        }
        format!("{{{}}}", parts.join(", "))
    }
}

#[derive(Clone, Debug)]
pub(crate) enum How {
    Put,
    Insert,
    /// `put ... if absent`
    Absent,
    /// `put ... if absent else set {...}`
    Upsert(Vec<(String, Ex)>),
}

#[derive(Clone, Debug)]
pub(crate) enum Ret {
    All,
    These(Vec<String>),
}

#[derive(Clone, Debug)]
pub(crate) enum St {
    Put {
        c: C,
        docs: Vec<Doc>,
        how: How,
        require: Option<u64>,
        ret: Option<Ret>,
    },
    Set {
        c: C,
        set: Vec<(String, Ex)>,
        filter: Option<F>,
        order: Vec<(String, bool)>,
        limit: Option<u64>,
        require: Option<u64>,
        ret: Option<Ret>,
    },
    Del {
        c: C,
        filter: Option<F>,
        order: Vec<(String, bool)>,
        limit: Option<u64>,
        require: Option<u64>,
        ret: Option<Ret>,
    },
    /// A read in a block, or one guarding it with `require`.
    Get {
        c: C,
        filter: Option<F>,
        order: Vec<(String, bool)>,
        limit: Option<u64>,
        offset: u64,
        require: Option<u64>,
    },
    Add {
        c: C,
        name: String,
        ty: Ty,
        ix: Ix,
    },
    Drop {
        c: C,
        name: String,
    },
    Rename {
        c: C,
        from: String,
        to: String,
    },
    /// `t`'s `at` made to expire after `ttl`, or no longer.
    Expiry {
        ttl: Option<i64>,
    },
    Index {
        c: C,
        name: String,
        ix: Ix,
    },
    Compose {
        c: C,
        keys: Vec<String>,
        unique: bool,
    },
    Decompose {
        c: C,
        keys: Vec<String>,
    },
}

pub(crate) fn assigns(set: &[(String, Ex)]) -> String {
    let pairs: Vec<String> = set
        .iter()
        .map(|(f, e)| format!("{f}: {}", e.text()))
        .collect();
    format!("{{{}}}", pairs.join(", "))
}

pub(crate) fn tail(
    filter: &Option<F>,
    order: &[(String, bool)],
    limit: Option<u64>,
    offset: u64,
    require: Option<u64>,
) -> String {
    let mut s = String::new();
    if let Some(f) = filter {
        let _ = write!(s, " where {}", f.text());
    }
    if !order.is_empty() {
        let keys: Vec<String> = order
            .iter()
            .map(|(k, desc)| {
                if *desc {
                    format!("{k} desc")
                } else {
                    k.clone()
                }
            })
            .collect();
        let _ = write!(s, " order {}", keys.join(", "));
    }
    if let Some(l) = limit {
        let _ = write!(s, " limit {l}");
    }
    if offset > 0 {
        let _ = write!(s, " offset {offset}");
    }
    if let Some(r) = require {
        let _ = write!(s, " require {r}");
    }
    s
}

/// `get <c> select id [where ...] near <field> <q> [exact] [limit <l>]`.
pub(crate) fn near_text(
    c: C,
    field: &str,
    q: &str,
    filter: &Option<F>,
    exact: bool,
    limit: Option<u64>,
) -> String {
    let mut s = format!("get {} select id", c.name());
    if let Some(f) = filter {
        let _ = write!(s, " where {}", f.text());
    }
    let _ = write!(s, " near {field} {q}");
    if exact {
        s.push_str(" exact");
    }
    if let Some(l) = limit {
        let _ = write!(s, " limit {l}");
    }
    s
}

pub(crate) fn returning(ret: &Option<Ret>) -> String {
    match ret {
        None => String::new(),
        Some(Ret::All) => " returning *".to_string(),
        Some(Ret::These(names)) => format!(" returning id, {}", names.join(", ")),
    }
}

impl St {
    pub(crate) fn text(&self) -> String {
        match self {
            St::Put {
                c,
                docs,
                how,
                require,
                ret,
            } => {
                let verb = if matches!(how, How::Insert) {
                    "insert"
                } else {
                    "put"
                };
                let docs = match docs.as_slice() {
                    [one] => one.text(),
                    many => format!(
                        "[{}]",
                        many.iter().map(Doc::text).collect::<Vec<_>>().join(", ")
                    ),
                };
                let how = match how {
                    How::Put | How::Insert => String::new(),
                    How::Absent => " if absent".to_string(),
                    How::Upsert(set) => format!(" if absent else set {}", assigns(set)),
                };
                format!(
                    "{verb} {} {docs}{how}{}{}",
                    c.name(),
                    tail(&None, &[], None, 0, *require),
                    returning(ret)
                )
            }
            St::Set {
                c,
                set,
                filter,
                order,
                limit,
                require,
                ret,
            } => format!(
                "set {} {}{}{}",
                c.name(),
                assigns(set),
                tail(filter, order, *limit, 0, *require),
                returning(ret)
            ),
            St::Del {
                c,
                filter,
                order,
                limit,
                require,
                ret,
            } => format!(
                "del {}{}{}",
                c.name(),
                tail(filter, order, *limit, 0, *require),
                returning(ret)
            ),
            St::Get {
                c,
                filter,
                order,
                limit,
                offset,
                require,
            } => format!(
                "get {}{}",
                c.name(),
                tail(filter, order, *limit, *offset, *require)
            ),
            St::Add { c, name, ty, ix } => format!(
                "alter collection {} add field {name} {}{}",
                c.name(),
                ty.word(),
                ix.word()
            ),
            St::Drop { c, name } => format!("alter collection {} drop field {name}", c.name()),
            St::Rename { c, from, to } => {
                format!("alter collection {} rename field {from} to {to}", c.name())
            }
            St::Expiry { ttl: Some(ms) } => {
                format!("alter collection t alter field at @ttl({}s)", ms / 1000)
            }
            St::Expiry { ttl: None } => "alter collection t alter field at @sorted".to_string(),
            St::Index { c, name, ix } => {
                format!("create index on {} ({name}){}", c.name(), ix.word())
            }
            St::Compose { c, keys, unique } => format!(
                "create index on {} ({}) @{}",
                c.name(),
                keys.join(", "),
                if *unique { "unique" } else { "sorted" }
            ),
            St::Decompose { c, keys } => {
                format!("drop index on {} ({})", c.name(), keys.join(", "))
            }
        }
    }

    pub(crate) fn coll(&self) -> C {
        match self {
            St::Put { c, .. }
            | St::Set { c, .. }
            | St::Del { c, .. }
            | St::Get { c, .. }
            | St::Add { c, .. }
            | St::Drop { c, .. }
            | St::Rename { c, .. }
            | St::Index { c, .. }
            | St::Compose { c, .. }
            | St::Decompose { c, .. } => *c,
            St::Expiry { .. } => C::T,
        }
    }

    pub(crate) fn require_mut(&mut self) -> Option<&mut Option<u64>> {
        match self {
            St::Put { require, .. } | St::Set { require, .. } | St::Del { require, .. } => {
                Some(require)
            }
            _ => None,
        }
    }
}

/// A read held to the model, and through each twin to the others.
#[derive(Clone, Debug)]
pub(crate) enum Read {
    /// `get <c> select id` with this filter and page over the scan's twin,
    /// then again over each other twin -- `with` renames it to them.
    Twins {
        c: C,
        filter: Option<F>,
        order: Vec<(String, bool)>,
        limit: Option<u64>,
        offset: u64,
        with: Vec<Vec<(&'static str, &'static str)>>,
    },
    Count {
        c: C,
        filter: Option<F>,
    },
    /// `match` beside `order`: the rows holding the word.
    Match(&'static str),
    /// `near` over a vector field -- each of `b`'s, `t`'s `w` -- through
    /// the graph and exactly, over the rows a filter keeps where drawn, to
    /// a limit where drawn.
    Near {
        c: C,
        field: &'static str,
        q: [f32; 3],
        filter: Option<F>,
        limit: Option<u64>,
    },
    /// `near sp`, through `@inverted` and exactly.
    Sparse(Value, Option<u64>),
}

impl Read {
    pub(crate) fn text(&self) -> String {
        match self {
            Read::Twins {
                c,
                filter,
                order,
                limit,
                offset,
                with,
            } => {
                let twins: Vec<String> = with
                    .iter()
                    .map(|w| {
                        w.iter()
                            .map(|(a, b)| format!("{a} as {b}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                format!(
                    "get {} select id{} [again with {}]",
                    c.name(),
                    tail(filter, order, *limit, *offset, None),
                    twins.join("; ")
                )
            }
            Read::Count { c, filter } => {
                format!("get {}{} count", c.name(), tail(filter, &[], None, 0, None))
            }
            Read::Match(w) => format!("get b select id match body \"{w}\" order id"),
            Read::Near {
                c,
                field,
                q,
                filter,
                limit,
            } => {
                let q = lit(&Value::Vector(q.to_vec()));
                format!(
                    "{} [and exact]",
                    near_text(*c, field, &q, filter, false, *limit)
                )
            }
            Read::Sparse(q, limit) => format!(
                "get b select id near sp {}{} [and exact]",
                lit(q),
                limit.map(|l| format!(" limit {l}")).unwrap_or_default()
            ),
        }
    }
}

/// One step of a run.
#[derive(Clone, Debug)]
pub(crate) enum Step {
    Run(St),
    /// `execute_block`: every statement lands, as one record, or none.
    Block(Vec<St>),
    /// `begin`, the statements, then `commit` -- or `rollback` when false,
    /// or at the first refused.
    Begin(Vec<St>, bool),
    Compact,
    Checkpoint,
    Clock(i64),
    Sweep,
    Reopen,
    /// A crash: the file cut back past at most this many of its last
    /// records, as `Cut` says, then opened again.
    Crash(usize, Cut),
    Check(Vec<Read>),
    /// A graph run ([`World::graph`]): `z` filled with this many vectors,
    /// drawn from the seed, searched and emptied again, in one block.
    Graph(u64, u64),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Cut {
    /// At the record boundary.
    Clean,
    /// At the boundary, then this many zeros: a file the disk grew and
    /// never wrote.
    Zeros(usize),
    /// Inside the record after the boundary.
    Torn(usize),
    /// Zeros from inside the record after the boundary to the end, the
    /// file as long as it was: pages a power cut lost.
    Zeroed(usize),
}

impl Step {
    pub(crate) fn text(&self) -> String {
        let block = |sts: &[St]| sts.iter().map(St::text).collect::<Vec<_>>().join("; ");
        match self {
            Step::Run(st) => st.text(),
            Step::Block(sts) => format!("[block] {}", block(sts)),
            Step::Begin(sts, true) => format!("[begin] {} [commit]", block(sts)),
            Step::Begin(sts, false) => format!("[begin] {} [rollback]", block(sts)),
            Step::Compact => "compact".to_string(),
            Step::Checkpoint => "-- Database::checkpoint".to_string(),
            Step::Clock(t) => format!("-- Database::set_clock({t})"),
            Step::Sweep => "-- t swept (Database::expired, Database::sweep)".to_string(),
            Step::Reopen => "-- the file opened again".to_string(),
            Step::Crash(back, cut) => {
                format!("-- the file cut back {back} records ({cut:?}) and opened again")
            }
            Step::Check(reads) => format!(
                "-- check: {}",
                reads.iter().map(Read::text).collect::<Vec<_>>().join("; ")
            ),
            Step::Graph(seed, rows) => {
                format!("-- a graph run: {rows} vectors drawn from {seed} (World::graph)")
            }
        }
    }
}

// ------------------------------------------------------------ the known

/// What the generator draws against: the database as it stands. Here it is
/// the model (`model.rs`); a crate that takes this file keeps its own. A
/// statement is drawn from its collection's fields and rows, a `require`
/// from the count it would meet, and a block's statements each against the
/// ones before it, on a clone.
pub(crate) trait Known: Clone {
    fn coll(&self, c: C) -> &Coll;

    /// Now, as `Database::set_clock` last set it.
    fn clock(&self) -> i64;

    /// The rows of `c` a read sees, ascending.
    fn visible(&self, c: C) -> Vec<u64>;

    /// How many rows of `c` `filter` reaches: none where it cannot say.
    fn found(&self, c: C, filter: Option<&F>) -> usize;

    /// `st` run as a block of one, moved on where it lands: the rows it
    /// wrote or answered, `None` where it is refused or cannot be said.
    fn land(&mut self, st: &St) -> Option<usize>;

    /// Whether the build answers `match` (fennec-core's `text` feature):
    /// a `cfg!` here would read the features of the crate taking the file.
    fn text(&self) -> bool;

    /// Whether the build reads points (fennec-core's `geo` feature).
    fn geo(&self) -> bool;
}

// --------------------------------------------------------- the generator

/// A value of `name`'s, drawn from few so that rows share them: a bucket
/// of many, a range over equals, a unique value clashing.
pub(crate) fn drawn(r: &mut Rng, m: &impl Known, c: C, name: &str) -> Value {
    let text = |s: &str| Value::Text(s.to_string());
    match name {
        // Now and then at an end of an int, where `+ 1` overflows.
        "n" | "nh" | "ns" if r.one_in(30) => {
            Value::Int(*r.pick(&[i64::MAX, i64::MAX - 2, i64::MIN + 1, i64::MIN + 3]))
        }
        "n" | "nh" | "ns" => Value::Int(r.range(-3, 12)),
        "u" | "uu" => Value::Int(r.range(0, 40)),
        "p" | "p2" => Value::Int(r.range(0, 3)),
        "q" | "q2" => text(r.pick(&LETTERS)),
        "g" => Value::Int(r.range(0, 5)),
        "body" => {
            let words: Vec<&str> = (0..1 + r.upto(3)).map(|_| *r.pick(&WORDS)).collect();
            Value::Text(words.join(" "))
        }
        "v" | "v8" | "vb" | "vh" | "w" => Value::Vector(r.pick(&VECTORS).to_vec()),
        "sp" => {
            let mut es = Vec::new();
            for i in 0..6u32 {
                if r.one_in(3) {
                    es.push((i, *r.pick(&[0.5f32, 1.0, 2.0])));
                }
            }
            if es.is_empty() {
                es.push((r.below(6) as u32, 1.0));
            }
            Value::Sparse(6, es)
        }
        "loc" | "loc2" => point(*r.pick(&LONS), *r.pick(&LATS)),
        "at" | "at2" => Value::Timestamp(m.clock() + r.range(-15_000, 15_000)),
        "k" => Value::Int(r.range(0, 20)),
        "m" => Value::Int(r.range(0, 9)),
        extra => match m.coll(c).field(extra).map(|f| f.ty) {
            Some(Ty::Text) => text(r.pick(&LETTERS)),
            _ => Value::Int(r.range(0, 6)),
        },
    }
}

pub(crate) fn value(r: &mut Rng, m: &impl Known, c: C, name: &str) -> Value {
    if r.one_in(10) {
        Value::Null
    } else {
        drawn(r, m, c, name)
    }
}

/// The fields written together: a twin's every field, or one field alone.
pub(crate) fn groups(m: &impl Known, c: C) -> Vec<Vec<String>> {
    let names = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match c {
        C::A => {
            let mut g = vec![names(&N), names(&U), names(&P), names(&Q)];
            for f in &m.coll(c).fields {
                if f.name.starts_with('x') {
                    g.push(vec![f.name.clone()]);
                }
            }
            g
        }
        C::B => {
            let mut g = vec![names(&["g"]), names(&["body"]), names(&V), names(&["sp"])];
            if m.geo() {
                g.push(names(&L));
            }
            g
        }
        C::T => vec![names(&AT), names(&["k"]), names(&["m"]), names(&["w"])],
        // A graph run writes its own rows.
        C::Z => Vec::new(),
    }
}

/// An id a write names: one a row holds, one a row lately left, one past
/// the last handed out, or one below it that may be free.
pub(crate) fn named_id(r: &mut Rng, m: &impl Known, c: C) -> u64 {
    let coll = m.coll(c);
    let ids: Vec<u64> = coll.rows.keys().copied().collect();
    match r.below(10) {
        0..=4 if !ids.is_empty() => *r.pick(&ids),
        5 if !coll.freed.is_empty() => *r.pick(&coll.freed),
        6 | 7 => coll.next_id + r.below(3),
        _ => 1 + r.below(coll.next_id),
    }
}

pub(crate) fn doc(r: &mut Rng, m: &impl Known, c: C) -> Doc {
    let id = r.one_in(4).then(|| named_id(r, m, c));
    let mut values = Vec::new();
    for g in groups(m, c) {
        if r.below(10) < 7 {
            let v = value(r, m, c, &g[0]);
            for f in g {
                values.push((f, v.clone()));
            }
        }
    }
    Doc { id, values }
}

pub(crate) fn id_filter(r: &mut Rng, m: &impl Known, c: C) -> F {
    match r.below(3) {
        0 => F::Id(Op::Eq, named_id(r, m, c)),
        1 => F::Id(*r.pick(&OPS), named_id(r, m, c)),
        _ => F::Ids((0..1 + r.upto(3)).map(|_| named_id(r, m, c)).collect()),
    }
}

/// A test of one field, `name`.
pub(crate) fn test_of(r: &mut Rng, m: &impl Known, c: C, name: &str) -> F {
    let name = name.to_string();
    match r.below(10) {
        0..=4 => F::Cmp(name.clone(), *r.pick(&OPS), drawn(r, m, c, &name)),
        5 | 6 => F::In(
            name.clone(),
            (0..1 + r.upto(3)).map(|_| drawn(r, m, c, &name)).collect(),
        ),
        7 => {
            let (a, b) = (drawn(r, m, c, &name), drawn(r, m, c, &name));
            match compare(&a, &b) {
                Some(Ordering::Greater) => F::Between(name, b, a),
                _ => F::Between(name, a, b),
            }
        }
        _ => F::Null(name, r.one_in(2)),
    }
}

pub(crate) fn bbox(r: &mut Rng) -> [f64; 4] {
    let (w, e) = (*r.pick(&LONS), *r.pick(&LONS));
    let (s, n) = (*r.pick(&LATS), *r.pick(&LATS));
    [w.min(e), s.min(n), w.max(e), s.max(n)]
}

pub(crate) fn filter(r: &mut Rng, m: &impl Known, c: C, depth: u32) -> F {
    if depth < 2 && r.one_in(4) {
        let a = Box::new(filter(r, m, c, depth + 1));
        return match r.below(3) {
            0 => F::And(a, Box::new(filter(r, m, c, depth + 1))),
            1 => F::Or(a, Box::new(filter(r, m, c, depth + 1))),
            _ => F::Not(a),
        };
    }
    if r.one_in(6) {
        return id_filter(r, m, c);
    }
    if c == C::T && m.coll(c).ttl.is_some() && r.one_in(20) {
        return F::Expired;
    }
    if c == C::B && m.geo() && r.one_in(5) {
        return F::Within(r.pick(&L).to_string(), bbox(r));
    }
    let fields = m.coll(c).plain();
    let name = r.pick(&fields).clone();
    test_of(r, m, c, &name)
}

pub(crate) fn order(r: &mut Rng, m: &impl Known, c: C) -> Vec<(String, bool)> {
    let mut fields = m.coll(c).plain();
    fields.push("id".to_string());
    let first = r.pick(&fields).clone();
    let mut keys = vec![(first.clone(), r.one_in(2))];
    if r.one_in(3) {
        let second = r.pick(&fields).clone();
        if second != first {
            keys.push((second, r.one_in(2)));
        }
    }
    keys
}

pub(crate) fn sets(r: &mut Rng, m: &impl Known, c: C) -> Vec<(String, Ex)> {
    let gs = groups(m, c);
    let mut used = Vec::new();
    let mut out = Vec::new();
    for _ in 0..1 + r.upto(2) {
        let gi = r.upto(gs.len());
        if used.contains(&gi) {
            continue;
        }
        used.push(gi);
        let g = &gs[gi];
        let ty = m.coll(c).field(&g[0]).map(|f| f.ty);
        if matches!(ty, Some(Ty::Int | Ty::Time)) && r.one_in(2) {
            let time = ty == Some(Ty::Time);
            let k = if time {
                r.range(-5, 5) * 1000
            } else {
                r.range(-3, 3)
            };
            let coalesce = !time && r.one_in(3);
            for f in g {
                let ex = if coalesce {
                    Ex::Coalesce(f.clone(), k)
                } else {
                    Ex::Plus(f.clone(), k)
                };
                out.push((f.clone(), ex));
            }
        } else {
            let v = value(r, m, c, &g[0]);
            for f in g {
                out.push((f.clone(), Ex::Lit(v.clone())));
            }
        }
    }
    out
}

pub(crate) fn upsert_sets(r: &mut Rng, m: &impl Known, c: C) -> Vec<(String, Ex)> {
    match c {
        C::A if r.one_in(2) => N
            .iter()
            .map(|f| (f.to_string(), Ex::Merge(f.to_string(), f.to_string())))
            .collect(),
        C::T if r.one_in(2) => vec![("m".to_string(), Ex::Merge("m".into(), "m".into()))],
        _ => sets(r, m, c),
    }
}

pub(crate) fn ret(r: &mut Rng, m: &impl Known, c: C) -> Option<Ret> {
    match r.below(8) {
        0 => Some(Ret::All),
        1 => {
            let fields = m.coll(c).plain();
            let mut names = vec![r.pick(&fields).clone()];
            let second = r.pick(&fields).clone();
            if second != names[0] {
                names.push(second);
            }
            Some(Ret::These(names))
        }
        _ => None,
    }
}

pub(crate) fn page(
    r: &mut Rng,
    m: &impl Known,
    c: C,
    share: u64,
) -> (Vec<(String, bool)>, Option<u64>) {
    match r.below(100) < share {
        true => (order(r, m, c), Some(1 + r.below(4))),
        false => (Vec::new(), r.one_in(6).then(|| 1 + r.below(4))),
    }
}

pub(crate) fn put(r: &mut Rng, m: &impl Known, c: C) -> St {
    let n = if r.one_in(4) { 2 + r.upto(2) } else { 1 };
    let mut docs: Vec<Doc> = (0..n).map(|_| doc(r, m, c)).collect();
    // A later document of the statement meeting an earlier one: its id,
    // the row written twice, or its unique values, which take a row the
    // earlier one made -- and let it go where it was past its time.
    if n > 1 && r.one_in(2) {
        let j = 1 + r.upto(n - 1);
        let i = r.upto(j);
        match r.one_in(3) {
            true if docs[i].id.is_some() => docs[j].id = docs[i].id,
            _ => {
                let unique: Vec<String> = m
                    .coll(c)
                    .fields
                    .iter()
                    .filter(|f| f.ix == Ix::Unique)
                    .flat_map(|f| {
                        groups(m, c)
                            .into_iter()
                            .filter(move |g| g.contains(&f.name))
                    })
                    .flatten()
                    .collect();
                for name in unique {
                    let held = docs[i].values.iter().find(|(f, _)| *f == name).cloned();
                    docs[j].values.retain(|(f, _)| *f != name);
                    docs[j].values.extend(held);
                }
            }
        }
    }
    let how = match r.below(20) {
        0..=10 => How::Put,
        11..=14 => How::Insert,
        15 | 16 => How::Absent,
        _ => How::Upsert(upsert_sets(r, m, c)),
    };
    St::Put {
        c,
        docs,
        how,
        require: None,
        ret: ret(r, m, c),
    }
}

pub(crate) fn set(r: &mut Rng, m: &impl Known, c: C) -> St {
    let filter = (!r.one_in(10)).then(|| filter(r, m, c, 0));
    let (order, limit) = page(r, m, c, 25);
    St::Set {
        c,
        set: sets(r, m, c),
        filter,
        order,
        limit,
        require: None,
        ret: ret(r, m, c),
    }
}

pub(crate) fn del(r: &mut Rng, m: &impl Known, c: C) -> St {
    // Narrow mostly, so that a collection keeps rows to read.
    let filter = match r.below(10) {
        0..=3 => id_filter(r, m, c),
        4 | 5 => {
            let fields = m.coll(c).plain();
            let name = r.pick(&fields).clone();
            F::Cmp(name.clone(), Op::Eq, drawn(r, m, c, &name))
        }
        _ => filter(r, m, c, 0),
    };
    let (order, limit) = page(r, m, c, 30);
    St::Del {
        c,
        filter: Some(filter),
        order,
        limit,
        require: None,
        ret: ret(r, m, c),
    }
}

/// `st` made to require the count it writes -- or, a third of the time,
/// one more, so that it is refused.
pub(crate) fn with_require(r: &mut Rng, m: &impl Known, mut st: St) -> St {
    if !r.one_in(8) {
        return st;
    }
    let Some(n) = m.clone().land(&st) else {
        return st;
    };
    let want = if r.one_in(3) { n + 1 } else { n };
    if let Some(require) = st.require_mut() {
        *require = Some(want as u64);
    }
    st
}

pub(crate) fn write(r: &mut Rng, m: &impl Known) -> St {
    let c = *r.pick(&[C::A, C::A, C::B, C::T]);
    let rows = m.visible(c).len();
    // Some 20 to 40 rows a collection: enough for an index's buckets and
    // pages to hold several, few enough to read whole each step.
    let (puts, dels) = match rows {
        0..=15 => (70, 10),
        16..=40 => (50, 15),
        _ => (25, 40),
    };
    let x = r.below(100);
    let st = if x < puts {
        put(r, m, c)
    } else if x < puts + dels {
        del(r, m, c)
    } else {
        set(r, m, c)
    };
    with_require(r, m, st)
}

/// A `get` guarding a block: it requires the rows it finds, or one more.
pub(crate) fn guard(r: &mut Rng, m: &impl Known, wrong: bool) -> St {
    let c = *r.pick(&COLLECTIONS);
    let filter = Some(filter(r, m, c, 0));
    let n = m.found(c, filter.as_ref()) as u64;
    St::Get {
        c,
        filter,
        order: Vec::new(),
        limit: None,
        offset: 0,
        require: Some(n + u64::from(wrong)),
    }
}

/// A statement that is refused: a taken id or unique value, a type, an
/// overflow, a count not met.
pub(crate) fn failing(r: &mut Rng, m: &impl Known) -> St {
    let alive = m.visible(C::A);
    let a = m.coll(C::A);
    let row = |id: &u64| &a.rows[id];
    match r.below(5) {
        0 if !alive.is_empty() => St::Put {
            c: C::A,
            docs: vec![Doc {
                id: Some(*r.pick(&alive)),
                values: Vec::new(),
            }],
            how: How::Insert,
            require: None,
            ret: None,
        },
        1 if !alive.is_empty() => St::Set {
            c: C::A,
            set: N
                .iter()
                .map(|f| (f.to_string(), Ex::Lit(Value::Text("x".into()))))
                .collect(),
            filter: Some(F::Id(Op::Eq, *r.pick(&alive))),
            order: Vec::new(),
            limit: None,
            require: None,
            ret: None,
        },
        2 => {
            let held: Vec<&Value> = alive.iter().filter_map(|id| row(id).get("u")).collect();
            if held.is_empty() {
                return guard(r, m, true);
            }
            let v = (*r.pick(&held)).clone();
            St::Put {
                c: C::A,
                docs: vec![Doc {
                    id: None,
                    values: U.iter().map(|f| (f.to_string(), v.clone())).collect(),
                }],
                how: How::Put,
                require: None,
                ret: None,
            }
        }
        3 => {
            let big: Vec<u64> = alive
                .iter()
                .copied()
                .filter(|id| matches!(row(id).get("n"), Some(Value::Int(n)) if *n > 0))
                .collect();
            if big.is_empty() {
                return guard(r, m, true);
            }
            St::Set {
                c: C::A,
                set: N
                    .iter()
                    .map(|f| (f.to_string(), Ex::Plus(f.to_string(), i64::MAX)))
                    .collect(),
                filter: Some(F::Id(Op::Eq, *r.pick(&big))),
                order: Vec::new(),
                limit: None,
                require: None,
                ret: None,
            }
        }
        _ => guard(r, m, true),
    }
}

/// A change of a collection: a field added, dropped or renamed, an index
/// made or taken off, `t`'s expiry -- or one refused.
pub(crate) fn schema(r: &mut Rng, m: &impl Known) -> St {
    let a = m.coll(C::A);
    let extras: Vec<&Field> = a
        .fields
        .iter()
        .filter(|f| f.name.starts_with('x'))
        .collect();
    let free: Vec<&str> = EXTRA.iter().copied().filter(|x| !a.has(x)).collect();
    let bare: Vec<&Field> = extras
        .iter()
        .copied()
        .filter(|f| f.ix == Ix::None)
        .collect();
    let pq = vec!["p".to_string(), "q".to_string()];
    // Each change the collection allows, as many times as it weighs: a
    // field added more often while few are, dropped while all are.
    let mut can: Vec<u8> = vec![7, 9, 10];
    if !free.is_empty() {
        can.extend_from_slice(if extras.len() < 2 { &[0; 6] } else { &[0; 2] });
    }
    if !extras.is_empty() {
        can.extend_from_slice(if free.is_empty() { &[3; 5] } else { &[3; 2] });
    }
    if !extras.is_empty() && !free.is_empty() {
        can.extend_from_slice(&[4; 2]);
    }
    if !bare.is_empty() {
        can.extend_from_slice(&[5; 3]);
    }
    if extras.len() >= 2 {
        can.extend_from_slice(&[8; 2]);
    }
    match *r.pick(&can) {
        0 => St::Add {
            c: C::A,
            name: r.pick(&free).to_string(),
            ty: *r.pick(&[Ty::Int, Ty::Text]),
            ix: *r.pick(&[Ix::None, Ix::None, Ix::Hash, Ix::Sorted, Ix::Unique]),
        },
        3 => St::Drop {
            c: C::A,
            name: r.pick(&extras).name.clone(),
        },
        4 => St::Rename {
            c: C::A,
            from: r.pick(&extras).name.clone(),
            to: r.pick(&free).to_string(),
        },
        5 => St::Index {
            c: C::A,
            name: r.pick(&bare).name.clone(),
            ix: *r.pick(&[Ix::Hash, Ix::Sorted, Ix::Unique]),
        },
        7 if a.composites.iter().any(|k| k.keys == pq) => St::Decompose { c: C::A, keys: pq },
        7 => St::Compose {
            c: C::A,
            keys: pq,
            unique: r.one_in(5),
        },
        8 => {
            let x = r.upto(extras.len());
            let y = (x + 1 + r.upto(extras.len() - 1)) % extras.len();
            let keys = vec![extras[x].name.clone(), extras[y].name.clone()];
            match a.composites.iter().any(|k| k.keys == keys) {
                true => St::Decompose { c: C::A, keys },
                false => St::Compose {
                    c: C::A,
                    keys,
                    unique: r.one_in(3),
                },
            }
        }
        9 => St::Expiry {
            ttl: *r.pick(&[Some(5_000), Some(TTL), Some(20_000), None]),
        },
        // Refused: a field taken, or one indexed already.
        _ => match r.one_in(2) {
            true => St::Add {
                c: C::A,
                name: "n".to_string(),
                ty: Ty::Int,
                ix: Ix::None,
            },
            false => St::Index {
                c: C::A,
                name: r.pick(&N[1..]).to_string(),
                ix: Ix::Hash,
            },
        },
    }
}

/// Two to five statements as one block, each drawn against the ones
/// before it -- a third of them with one refused among them.
pub(crate) fn block(r: &mut Rng, m: &impl Known) -> Vec<St> {
    let mut scratch = m.clone();
    let n = 2 + r.upto(4);
    let refused = r.one_in(3).then(|| r.upto(n));
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let st = if refused == Some(i) {
            failing(r, &scratch)
        } else if r.one_in(12) {
            schema(r, &scratch)
        } else if r.one_in(10) {
            guard(r, &scratch, false)
        } else {
            write(r, &scratch)
        };
        let _ = scratch.land(&st);
        out.push(st);
    }
    out
}

/// A read over one field of twins, its first the scan's.
pub(crate) fn twins(r: &mut Rng, m: &impl Known, c: C, twins: &[&'static str]) -> Read {
    let scan = twins[0];
    let filter = match r.below(4) {
        0 => None,
        1 => Some(F::And(
            Box::new(test_of(r, m, c, scan)),
            Box::new(test_of(r, m, c, scan)),
        )),
        _ => Some(test_of(r, m, c, scan)),
    };
    let (order, limit, offset) = match r.below(3) {
        0 => (Vec::new(), None, 0),
        _ => (
            vec![(scan.to_string(), r.one_in(2))],
            (!r.one_in(4)).then(|| 1 + r.below(6)),
            if r.one_in(3) { r.below(4) } else { 0 },
        ),
    };
    Read::Twins {
        c,
        filter,
        order,
        limit,
        offset,
        with: twins[1..].iter().map(|t| vec![(scan, *t)]).collect(),
    }
}

/// `near` over one of the vector fields, `t`'s as often as `b`'s four: the
/// rows a `put` lets go of past their time are `t`'s.
pub(crate) fn near(r: &mut Rng, m: &impl Known) -> Read {
    let fields = [
        (C::B, "v"),
        (C::B, "v8"),
        (C::B, "vb"),
        (C::B, "vh"),
        (C::T, "w"),
        (C::T, "w"),
        (C::T, "w"),
        (C::T, "w"),
    ];
    let (c, field) = *r.pick(&fields);
    Read::Near {
        c,
        field,
        q: *r.pick(&VECTORS),
        filter: r.one_in(3).then(|| filter(r, m, c, 0)),
        limit: r.one_in(2).then(|| 1 + r.below(4)),
    }
}

pub(crate) fn read(r: &mut Rng, m: &impl Known) -> Read {
    match r.below(13) {
        12 => near(r, m),
        0..=2 => twins(r, m, C::A, &N),
        3 => twins(r, m, C::A, &U),
        4 if m.coll(C::A).composites.iter().any(|k| k.keys == ["p", "q"]) => {
            // An index over several fields: the first part equal, a range
            // or an order over the second.
            let p = drawn(r, m, C::A, "p2");
            let filter = match r.below(3) {
                0 => F::Cmp("p2".into(), Op::Eq, p),
                1 => F::And(
                    Box::new(F::Cmp("p2".into(), Op::Eq, p)),
                    Box::new(test_of(r, m, C::A, "q2")),
                ),
                _ => test_of(r, m, C::A, "p2"),
            };
            let desc = r.one_in(2);
            Read::Twins {
                c: C::A,
                filter: Some(filter),
                order: vec![("p2".into(), desc), ("q2".into(), desc)],
                limit: r.one_in(2).then(|| 1 + r.below(5)),
                offset: 0,
                with: vec![vec![("p2", "p"), ("q2", "q")]],
            }
        }
        5 | 6 => twins(r, m, C::T, &AT),
        7 => match r.below(4) {
            0 if m.text() => Read::Match(r.pick(&WORDS)),
            1 => near(r, m),
            2 if m.geo() => Read::Twins {
                c: C::B,
                filter: Some(F::Within("loc2".into(), bbox(r))),
                order: Vec::new(),
                limit: None,
                offset: 0,
                with: vec![vec![("loc2", "loc")]],
            },
            _ => Read::Sparse(
                drawn(r, m, C::B, "sp"),
                (!r.one_in(3)).then(|| 1 + r.below(4)),
            ),
        },
        8 => {
            let c = *r.pick(&COLLECTIONS);
            Read::Count {
                c,
                filter: r
                    .one_in(5)
                    .then(|| filter(r, m, c, 0))
                    .or_else(|| Some(filter(r, m, c, 0))),
            }
        }
        _ => {
            // Any field, the ones `alter` made among them, the model alone.
            let c = *r.pick(&[C::A, C::A, C::T]);
            let (order, limit) = page(r, m, c, 50);
            Read::Twins {
                c,
                filter: Some(filter(r, m, c, 0)),
                order,
                limit,
                offset: 0,
                with: Vec::new(),
            }
        }
    }
}

/// `graph`: how many vectors a graph run fills `z` with. A run of thousands
/// is drawn as much less often as it is larger: at 2 200, one in some
/// 22 000 steps, four or five a weekly seed. One in 1 000, 8 seeds of
/// 10 000 steps in the weekly run's build took 154.1 G instructions where
/// runs of 48 took 56.5 G: some 1.2 G a run.
pub(crate) fn step(r: &mut Rng, m: &impl Known, graph: u64) -> Step {
    match r.below(1000) {
        0 if r.below(graph.div_ceil(100)) == 0 => Step::Graph(r.next(), graph),
        0..=379 => Step::Run(write(r, m)),
        380..=409 => Step::Run(failing(r, m)),
        410..=499 => Step::Block(block(r, m)),
        500..=559 => Step::Begin(block(r, m), !r.one_in(3)),
        560..=589 => Step::Run(schema(r, m)),
        590..=604 => Step::Compact,
        605..=614 => Step::Checkpoint,
        615..=674 => {
            let to = match r.one_in(8) {
                true => m.clock() - r.range(0, 5_000),
                false => m.clock() + r.range(0, 8_000),
            };
            Step::Clock(to)
        }
        675..=684 => Step::Sweep,
        685..=709 => Step::Reopen,
        710..=744 => {
            let cut = match r.below(4) {
                0 => Cut::Clean,
                1 => Cut::Zeros(1 + r.upto(600)),
                2 => Cut::Torn(r.next() as usize),
                _ => Cut::Zeroed(r.next() as usize),
            };
            Step::Crash(r.upto(4), cut)
        }
        _ => Step::Check((0..2 + r.upto(3)).map(|_| read(r, m)).collect()),
    }
}
