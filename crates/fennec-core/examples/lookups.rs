//! What a `lookup` over a key of several fields costs: `make lookup-bench`.
//!
//! 2 000 shops in 100 tenants (`org`), each shop's orders and each order's
//! lines, and the page a tenant's dashboard reads: its shops, the latest
//! three orders of each, the first five lines of each order -- 20 x 3 x 5.
//! Each way of keying the children holds the same documents under the same
//! ids, and every way's page is held to the others' before it is timed:
//!
//! - `composite`: `on (org, shop) = (org, id)` and `on (org, order) =
//!   (org, id)`, the children's indexes `@sorted(org, shop, at desc)` and
//!   `@sorted(org, order, line)`, whose runs are walked in the page's order;
//! - `joined`: the same key joined into one text field of each side, `k`
//!   `@hash` on the child -- `"7:1234"` -- kept up by hand on every write,
//!   each bucket read and sorted;
//! - `hash`: the tenant left out of the key, `shop @hash` and `order @hash`,
//!   the single-field lookup as it was;
//! - `walked`: the same single field leading an index over several,
//!   `@sorted(shop, at desc)` and `@sorted(order, line)`, walked.
//!
//! `single` runs `hash` alone -- the text any build reads -- for a build
//! from before the feature to be timed beside this one's in turns.
//!
//! Then `required`: the orders that hold a line of one product (`sku
//! @hash`, a tenth of the lines), counted -- from the children's side, the
//! parents named by the `id` part probed for the whole key, against the
//! joined key's parents probed one by one and the single `id` key's child
//! side.
//!
//! `make lookup-bench ARGS="all 10 10"`: orders a shop and lines an order,
//! 10 and 10 by default; `ARGS="all 500 2"` puts the latest three of 500
//! orders a shop, where a bucket is read whole and sorted for them.
//!
//! `shared` times parents that share a key, a level's work once a key
//! rather than once a parent: 2 000 parents under one key whose 2 000
//! children a `required` level, or a level's `where`, passes none of; a
//! chain of three such levels, 200 to a key; and beside them keys each
//! parent's own -- 20 000 parents of 10 children, 2 000 of 100 -- which
//! share nothing and must cost what they did.
//!
//! A mode `i-...` runs one statement N times (a default a mode) and prints
//! the instructions a request retired on macOS (`proc_pid_rusage`), for two
//! builds held to each other by `make instr-compare PKG=fennec-core
//! EXAMPLE=lookups MODES=i-page,i-required,i-joined-page,i-joined-required,
//! i-own10,i-own100,i-own100-level`: the `hash` way's page and `required`
//! count, the `joined` way's (a key that is no `id`, each parent's own),
//! keys each parent's own of 10 and 100 children under `required` and of
//! 100 a level picks three from. `i-shared` is one key under `required`
//! that 2 000 parents share.

use fennec_core::prelude::*;
use std::time::Instant;

const ORGS: usize = 100;
const SHOPS: usize = 2_000;
const SKUS: usize = 10;

fn exec(db: &mut Database, sql: &str) {
    for s in fennec_ql::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}")) {
        db.execute(&s).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

fn put_all(db: &mut Database, collection: &str, docs: &[Vec<(String, Expr)>]) {
    for chunk in docs.chunks(20_000) {
        db.execute(&Statement::Put {
            collection: collection.into(),
            docs: chunk.to_vec(),
            insert: false,
            if_absent: false,
            docs_param: None,
            else_set: None,
            require: None,
            pick: None,
        })
        .unwrap();
    }
}

fn int(name: &str, v: usize) -> (String, Expr) {
    (name.into(), Expr::Lit(Value::Int(v as i64)))
}

fn text(name: &str, v: String) -> (String, Expr) {
    (name.into(), Expr::Lit(Value::Text(v)))
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// One way of keying the children: its schema and its page.
struct Way {
    name: &'static str,
    orders: &'static str,
    lines: &'static str,
    page: &'static str,
    required: &'static str,
    joined: bool,
}

const WAYS: [Way; 4] = [
    Way {
        name: "composite",
        orders: "@sorted(org, shop, at desc)",
        lines: "@sorted(org, order, line)",
        page: "get shops select name where org = $1 limit 20 \
               lookup orders on (org, shop) = (org, id) select at order at desc limit 3 \
               lookup lines on (org, order) = (org, id) select line, qty order line limit 5",
        required: "get orders count \
                   lookup lines on (org, order) = (org, id) required where sku = $1",
        joined: false,
    },
    Way {
        name: "joined",
        orders: "k text @hash, pk text",
        lines: "k text @hash",
        page: "get shops select name where org = $1 limit 20 \
               lookup orders on k = k select at order at desc limit 3 \
               lookup lines on k = pk select line, qty order line limit 5",
        required: "get orders count lookup lines on k = pk required where sku = $1",
        joined: true,
    },
    Way {
        name: "hash",
        orders: "shop int @hash",
        lines: "order int @hash",
        page: "get shops select name where org = $1 limit 20 \
               lookup orders on shop select at order at desc limit 3 \
               lookup lines on order select line, qty order line limit 5",
        required: "get orders count lookup lines on order required where sku = $1",
        joined: false,
    },
    Way {
        name: "walked",
        orders: "@sorted(shop, at desc)",
        lines: "@sorted(order, line)",
        page: "get shops select name where org = $1 limit 20 \
               lookup orders on shop select at order at desc limit 3 \
               lookup lines on order select line, qty order line limit 5",
        required: "get orders count lookup lines on order required where sku = $1",
        joined: false,
    },
];

/// The database of `way`: shops, `per_shop` orders a shop and `per_order`
/// lines an order, the same documents under the same ids in every way.
fn load(way: &Way, per_shop: usize, per_order: usize) -> Database {
    let mut db = Database::new();
    // `hash` keys orders by shop alone, so its own fields are declared and
    // `shop`'s @hash with them; the rest add their index after the fields.
    let (shop_field, order_field) = match way.name {
        "hash" => ("", ""),
        _ => ("shop int, ", "order int, "),
    };
    exec(
        &mut db,
        &format!(
            "create collection shops (org int @hash, name text{}); \
             create collection orders (org int @hash, {shop_field}at int, total float, {}); \
             create collection lines (org int, {order_field}line int, qty int, sku int @hash, {})",
            if way.joined { ", k text" } else { "" },
            way.orders,
            way.lines
        ),
    );
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    let shops: Vec<_> = (1..=SHOPS)
        .map(|id| {
            let org = id % ORGS;
            let mut d = vec![int("org", org), text("name", format!("shop {id}"))];
            if way.joined {
                d.push(text("k", format!("{org}:{id}")));
            }
            d
        })
        .collect();
    put_all(&mut db, "shops", &shops);
    let mut orders = Vec::with_capacity(SHOPS * per_shop);
    for i in 0..SHOPS * per_shop {
        // Shops' orders interleaved, as they arrive.
        let shop = 1 + i % SHOPS;
        let org = shop % ORGS;
        let mut d = vec![
            int("org", org),
            int("shop", shop),
            int("at", (r.next() % 1_000_000) as usize),
            (
                "total".into(),
                Expr::Lit(Value::Float((r.next() % 1000) as f64)),
            ),
        ];
        if way.joined {
            d.push(text("k", format!("{org}:{shop}")));
            d.push(text("pk", format!("{org}:{}", i + 1)));
        }
        orders.push(d);
    }
    put_all(&mut db, "orders", &orders);
    let n = orders.len();
    let mut lines = Vec::with_capacity(n * per_order);
    for i in 0..n * per_order {
        let order = 1 + i % n;
        let org = (1 + (order - 1) % SHOPS) % ORGS;
        let mut d = vec![
            int("org", org),
            int("order", order),
            int("line", (r.next() % 100) as usize),
            int("qty", 1 + (r.next() % 9) as usize),
            int("sku", (r.next() % SKUS as u64) as usize),
        ];
        if way.joined {
            d.push(text("k", format!("{org}:{order}")));
        }
        lines.push(d);
    }
    put_all(&mut db, "lines", &lines);
    db
}

/// The page's ids, every level's, for the ways to be held to each other.
fn ids(rs: &ResultSet) -> Vec<Vec<u64>> {
    let mut out = vec![rs.rows.iter().map(|r| r.id).collect()];
    let mut level = rs.nested.as_ref();
    while let Some(l) = level {
        out.push(l.groups.iter().flatten().map(|r| r.id).collect());
        level = l.nested.as_deref();
    }
    out
}

/// p50 of `n` runs of `stmt` over the tenants in turn, in microseconds.
fn timed(db: &Database, stmt: &Statement, n: usize, params: &dyn Fn(usize) -> Vec<Value>) -> f64 {
    let mut t = Vec::with_capacity(n);
    for i in 0..n {
        let p = params(i);
        let s = Instant::now();
        let r = db.query(stmt, &p).unwrap();
        t.push(s.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(r);
    }
    t.sort_by(|a, b| a.total_cmp(b));
    t[n / 2]
}

fn run(ways: &[&Way], per_shop: usize, per_order: usize) {
    println!(
        "{SHOPS} shops in {ORGS} tenants, {} orders, {} lines",
        SHOPS * per_shop,
        SHOPS * per_shop * per_order
    );
    let mut pages: Vec<Vec<Vec<Vec<u64>>>> = Vec::new();
    let mut counts: Vec<Vec<i64>> = Vec::new();
    for way in ways {
        let s = Instant::now();
        let db = load(way, per_shop, per_order);
        let loaded = s.elapsed().as_secs_f64();
        let page = fennec_ql::parse_one(way.page).unwrap();
        let required = fennec_ql::parse_one(way.required).unwrap();
        let org = |i: usize| Value::Int((i * 37 % ORGS) as i64);
        // The answers first, every tenant's, which build the indexes too.
        let mut answers = Vec::new();
        let mut counted = Vec::new();
        for i in 0..ORGS {
            let r = db.query(&page, &[org(i)]).unwrap();
            answers.push(ids(r.rows().unwrap()));
            let sku = Value::Int((i % SKUS) as i64);
            let r = db.query(&required, &[sku]).unwrap();
            let Value::Int(c) = r.rows().unwrap().rows[0].values[0] else {
                panic!()
            };
            counted.push(c);
        }
        if let Some(first) = pages.first() {
            assert!(
                first == &answers,
                "{}: another page than the first way's",
                way.name
            );
            assert!(counts[0] == counted, "{}: another count", way.name);
        }
        pages.push(answers);
        counts.push(counted);
        // LOOKUPS_N runs the page as many times, for a profiler to sample.
        let n = std::env::var("LOOKUPS_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5_000);
        let p50 = timed(&db, &page, n, &|i| vec![org(i)]);
        let rq = timed(&db, &required, n / 50, &|i| {
            vec![Value::Int((i % SKUS) as i64)]
        });
        println!(
            "  {:<10} page {:>8.1} us   required count {:>8.1} us   (loaded in {loaded:.1} s)",
            way.name, p50, rq
        );
    }
}

/// The p50 of `stmt`'s runs, in microseconds: at least three, then as
/// many as fit in a second, at most `n`.
fn timed_for(db: &Database, stmt: &Statement, n: usize) -> f64 {
    let (mut t, start) = (Vec::new(), Instant::now());
    while t.len() < 3 || (t.len() < n && start.elapsed().as_secs_f64() < 1.0) {
        let s = Instant::now();
        let r = db.query(stmt, &[]).unwrap();
        t.push(s.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(r);
    }
    t.sort_by(|a, b| a.total_cmp(b));
    t[t.len() / 2]
}

/// `a` keyed `s`, `b` keyed `s @hash` and `t`, `c` keyed `t @hash`: `a`'s
/// `parents` rows over `keys` values of `s`, each value `per` rows of `b`
/// and of `c` (`b`'s `t` its `s`), every `v` 1 or more.
fn shared_db(parents: usize, keys: usize, per: usize) -> Database {
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection a (s int, n int); \
         create collection b (s int @hash, t int, v int); \
         create collection c (t int @hash, v int)",
    );
    let a: Vec<_> = (0..parents)
        .map(|i| vec![int("s", i % keys), int("n", i)])
        .collect();
    put_all(&mut db, "a", &a);
    let b: Vec<_> = (0..keys * per)
        .map(|i| vec![int("s", i % keys), int("t", i % keys), int("v", 1 + i)])
        .collect();
    put_all(&mut db, "b", &b);
    let c: Vec<_> = (0..keys * per)
        .map(|i| vec![int("t", i % keys), int("v", 1 + i)])
        .collect();
    put_all(&mut db, "c", &c);
    db
}

fn shared() {
    let cases: [(&str, usize, usize, usize, &str); 7] = [
        (
            "one key, required",
            2_000,
            1,
            2_000,
            "get a count lookup b on s = s required where v < 0",
        ),
        (
            "one key, a level",
            2_000,
            1,
            2_000,
            "get a lookup b on s = s where v < 0",
        ),
        (
            "one key, three levels",
            200,
            1,
            200,
            "get a count lookup b on s = s required lookup c on t = t required where v < 0",
        ),
        (
            "own keys of 10, required",
            20_000,
            20_000,
            10,
            "get a count lookup b on s = s required where v < 0",
        ),
        (
            "own keys of 100, required",
            2_000,
            2_000,
            100,
            "get a count lookup b on s = s required where v < 0",
        ),
        (
            "own keys of 10, a level",
            20_000,
            20_000,
            10,
            "get a limit 200 lookup b on s = s order v desc limit 3",
        ),
        (
            "own keys of 100, a level",
            2_000,
            2_000,
            100,
            "get a limit 200 lookup b on s = s order v desc limit 3",
        ),
    ];
    for (name, parents, keys, per, text) in cases {
        let db = shared_db(parents, keys, per);
        let stmt = fennec_ql::parse_one(text).unwrap();
        let p50 = timed_for(&db, &stmt, 2_000);
        println!("  {name:<28} {p50:>12.1} us   {text}");
    }
}

/// One statement `n` times, its params turned by `params`: the
/// instructions a request, on macOS.
fn instr(what: &str, n: Option<usize>) {
    let org = |i: usize| vec![Value::Int((i * 37 % ORGS) as i64)];
    let sku = |i: usize| vec![Value::Int((i % SKUS) as i64)];
    let none = |_: usize| Vec::new();
    let way = |name: &str| WAYS.iter().find(|w| w.name == name).unwrap();
    let required = "get a count lookup b on s = s required where v < 0";
    let (db, text, params, default): (Database, &str, &dyn Fn(usize) -> Vec<Value>, usize) =
        match what {
            "i-page" => (load(way("hash"), 10, 10), way("hash").page, &org, 2_000),
            "i-required" => (load(way("hash"), 10, 10), way("hash").required, &sku, 40),
            "i-joined-page" => (load(way("joined"), 10, 10), way("joined").page, &org, 2_000),
            "i-joined-required" => (
                load(way("joined"), 10, 10),
                way("joined").required,
                &sku,
                40,
            ),
            "i-own10" => (shared_db(20_000, 20_000, 10), required, &none, 40),
            "i-own100" => (shared_db(2_000, 2_000, 100), required, &none, 40),
            "i-own100-level" => (
                shared_db(2_000, 2_000, 100),
                "get a limit 200 lookup b on s = s order v desc limit 3",
                &none,
                400,
            ),
            "i-shared" => (shared_db(2_000, 1, 2_000), required, &none, 400),
            other => panic!("no mode {other}"),
        };
    let stmt = fennec_ql::parse_one(text).unwrap();
    // The first answers, every tenant's, build what a read builds once.
    for i in 0..ORGS {
        db.query(&stmt, &params(i)).unwrap();
    }
    let n = n.unwrap_or(default);
    let all: Vec<Vec<Value>> = (0..n).map(params).collect();
    let before = retired();
    let s = Instant::now();
    for p in &all {
        std::hint::black_box(db.query(&stmt, p).unwrap());
    }
    let took = s.elapsed().as_secs_f64() * 1e6 / n as f64;
    let after = retired();
    println!("{what}: {n} requests, {took:.1} us a request");
    if let (Some(i0), Some(i1)) = (before, after) {
        println!("a request: {:.1} instructions", (i1 - i0) as f64 / n as f64);
    }
}

/// The instructions this process retired so far, every thread's
/// (`proc_pid_rusage`, `RUSAGE_INFO_V4`): the loop runs on this one alone.
#[cfg(target_os = "macos")]
fn retired() -> Option<u64> {
    extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    }
    // `rusage_info_v4`: a 16-byte uuid, then 35 counters, `ri_instructions`
    // the 30th.
    let mut info = [0u64; 37];
    // SAFETY: `info` is the 37 words of `rusage_info_v4` (above), all that
    // flavor 4 writes; the call keeps no pointer to it.
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, info.as_mut_ptr()) };
    (r == 0).then_some(info[31])
}

#[cfg(not(target_os = "macos"))]
fn retired() -> Option<u64> {
    None
}

fn main() {
    let mut args = std::env::args().skip(1);
    let what = args.next().unwrap_or_else(|| "all".into());
    if what == "shared" {
        return shared();
    }
    if what.starts_with("i-") {
        return instr(&what, args.next().and_then(|a| a.parse().ok()));
    }
    let per_shop: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(10);
    let per_order: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(10);
    let ways: Vec<&Way> = match what.as_str() {
        "single" => WAYS.iter().filter(|w| w.name == "hash").collect(),
        _ => WAYS.iter().collect(),
    };
    run(&ways, per_shop, per_order);
}
