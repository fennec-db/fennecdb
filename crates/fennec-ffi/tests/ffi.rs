//! The C ABI as a binding calls it: pointers in, codes and JSON out.

use fennec_ffi::*;
use std::ffi::{c_char, CStr};
use std::path::PathBuf;

/// A call's code and the text it wrote, freed.
fn taken(code: i32, out: *mut c_char) -> (i32, String) {
    let text = match out.is_null() {
        true => String::new(),
        // SAFETY: `out` is not NULL: the text the call just wrote through it,
        // a NUL-ended `CString`, read once and then freed once, as fennec.h
        // says.
        false => unsafe {
            let s = CStr::from_ptr(out).to_str().unwrap().to_string();
            fennec_free_string(out);
            s
        },
    };
    (code, text)
}

fn open(path: &str, flags: u32) -> Result<u64, (i32, String)> {
    let (mut h, mut out) = (0, std::ptr::null_mut());
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_open(
            path.as_ptr(),
            path.len(),
            flags,
            &mut h,
            &mut out,
            std::ptr::null_mut(),
        )
    };
    match taken(code, out) {
        (0, _) => Ok(h),
        failed => Err(failed),
    }
}

fn memory() -> u64 {
    let mut h = 0;
    // SAFETY: `h` is a local to write; the out pointers are NULL, as fennec.h
    // allows.
    let code = unsafe { fennec_open_memory(&mut h, std::ptr::null_mut(), std::ptr::null_mut()) };
    assert_eq!(code, FENNEC_OK);
    h
}

fn query_with(h: u64, sql: &str, params: &str, vectors: &[u8]) -> (i32, String) {
    let (mut out, mut len) = (std::ptr::null_mut(), 0usize);
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_query(
            h,
            sql.as_ptr(),
            sql.len(),
            params.as_ptr(),
            params.len(),
            vectors.as_ptr(),
            vectors.len(),
            &mut out,
            &mut len,
        )
    };
    let (code, text) = taken(code, out);
    assert_eq!(len, text.len());
    (code, text)
}

fn query(h: u64, sql: &str, params: &str) -> String {
    let (code, text) = query_with(h, sql, params, &[]);
    assert_eq!(code, FENNEC_OK, "{sql}: {text}");
    text
}

fn by_handle(
    f: unsafe extern "C" fn(u64, *mut *mut c_char, *mut usize) -> i32,
    h: u64,
) -> (i32, String) {
    let mut out = std::ptr::null_mut();
    // SAFETY: `f` is one of the C ABI's calls taking a handle and the out
    // pointers: `out` a local to write, `out_len` NULL, as fennec.h allows.
    let code = unsafe { f(h, &mut out, std::ptr::null_mut()) };
    taken(code, out)
}

fn changes(h: u64, since: u64) -> String {
    let mut out = std::ptr::null_mut();
    // SAFETY: a handle and a number, and `out` a local to write; `out_len`
    // NULL, as fennec.h allows.
    let code = unsafe { fennec_changes(h, since, &mut out, std::ptr::null_mut()) };
    let (code, text) = taken(code, out);
    assert_eq!(code, FENNEC_OK, "{text}");
    text
}

fn vector(at: u32, xs: &[f32]) -> Vec<u8> {
    let mut b = [at.to_le_bytes(), (xs.len() as u32).to_le_bytes()].concat();
    xs.iter().for_each(|x| b.extend(x.to_le_bytes()));
    b
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fennec-ffi-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("app.fennec")
}

#[test]
fn a_statement_answers_as_the_browser_module_does() {
    let h = memory();
    let r = query(h, "create collection t (a int, e vector<2> @hnsw(l2))", "");
    assert_eq!(r, r#"{"kind":"ok","message":"collection `t` created"}"#);
    let r = query(h, "put t [{a: 1, e: [1, 0]}, {a: 2, e: [0, 1]}]", "");
    assert_eq!(r, r#"{"kind":"affected","count":2}"#);
    // The vector apart, as f32s, where the JSON holds its null.
    let (code, r) = query_with(
        h,
        "get t select a near e $1 limit 2",
        "[null]",
        &vector(0, &[1.0, 0.0]),
    );
    assert_eq!(code, FENNEC_OK, "{r}");
    assert!(
        r.starts_with(r#"{"kind":"rows","result":{"columns":["a"]"#),
        "{r}"
    );
    assert!(
        r.contains(r#"{"a":1,"_score":0},{"a":2,"_score":1.4142135}"#),
        "{r}"
    );
    let r = query(h, "collections", "");
    assert!(r.starts_with(r#"{"kind":"schemas""#), "{r}");
    by_handle(fennec_close, h);
}

#[test]
fn an_error_is_its_code_and_its_json() {
    let h = memory();
    let (code, r) = query_with(h, "get nowhere", "", &[]);
    assert_eq!(code, FENNEC_NOT_FOUND, "{r}");
    assert!(r.starts_with(r#"{"kind":"error","message":"#), "{r}");
    let (code, _) = query_with(h, "broken query", "", &[]);
    assert_eq!(code, FENNEC_QUERY);
    query(h, "create collection t (a int @unique)", "");
    let (code, _) = query_with(h, "create collection t (a int)", "", &[]);
    assert_eq!(code, FENNEC_EXISTS);
    query(h, "put t {a: 1}", "");
    let (code, _) = query_with(h, "put t {a: 1}", "", &[]);
    assert_eq!(code, FENNEC_DUPLICATE);
    let (code, _) = query_with(h, "put t {a: \"x\"}", "", &[]);
    assert_eq!(code, FENNEC_TYPE);
    let (code, r) = query_with(h, "get t", "[1,", &[]);
    assert_eq!(code, FENNEC_QUERY, "{r}");
    let (code, r) = query_with(h, "get t", "[null]", &vector(3, &[1.0]));
    assert_eq!(
        (code, r.contains("malformed vector parameters")),
        (FENNEC_QUERY, true)
    );
    // Not UTF-8, and a null with a length.
    let bad = [0xff, 0xfe];
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_query(
            h,
            bad.as_ptr(),
            2,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            &mut out,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(taken(code, out).0, FENNEC_MISUSE);
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_query(
            h,
            std::ptr::null(),
            4,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            &mut out,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(taken(code, out).0, FENNEC_MISUSE);
    // The out pointers may be null: the answer is let go of.
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        let sql = "get t";
        fennec_query(
            h,
            sql.as_ptr(),
            sql.len(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, FENNEC_OK);
    by_handle(fennec_close, h);
}

/// A typed field compared with a value of another kind is refused before
/// anything of the text runs past it, in a read's one statement and in a
/// text's several, a declared schema's migration among them.
#[test]
fn a_field_beside_another_kind_and_a_parameter_unnamed_are_refused() {
    let h = memory();
    query(h, "create collection t (a int, at timestamp)", "");
    query(h, "put t [{a: 1, at: '2026-01-01'}, {a: 2}]", "");
    for op in ["<", "=", "!="] {
        let why = format!(
            "`a` is int, and $1 is text: `{op}` between them holds for every row or for none"
        );
        for (sql, at) in [
            ("get t where a < $1", None),
            ("del t where a < $1", None),
            ("get t count; get t where a < $1 count", Some(1)),
            ("put t {a: 3}; del t where a < $1", Some(1)),
        ] {
            let sql = &sql.replace('<', op);
            let (code, said) = query_with(h, sql, r#"["5"]"#, &[]);
            assert_eq!(code, FENNEC_QUERY, "{sql}: {said}");
            assert!(said.contains(&why), "{sql}: {said}");
            let at = at.map(|i| format!(r#""at":{i}"#));
            assert!(at.is_none_or(|at| said.contains(&at)), "{sql}: {said}");
        }
    }
    // Beside another in an `or`, it finds nothing.
    let (code, said) = query_with(h, "get t where a = $1 or at = $1 count", "[2]", &[]);
    assert!(
        code == FENNEC_OK && said.contains(r#"[{"count":1}]"#),
        "{said}"
    );
    // Nor a list that is not the text's own, place for place, in a read and
    // in a write; the whole text's, its statements each naming a part. One
    // the next hides was passed over, one too few an answer over no rows, and
    // what runs beside the database was asked nothing.
    for (sql, params, why) in [
        (
            "put t $1",
            r#"[{"a":8},{"a":9}]"#,
            "2 parameters were given and the text does not name `$2`: a list of documents \
             is one parameter, `[docs]`",
        ),
        (
            "get t where a = 1 count",
            "[1]",
            "1 parameter was given and the text does not name `$1`: in quotes, `'$1'` is a text",
        ),
        (
            "del t where '$1' != 'x' and a > $2",
            r#"["y", 0]"#,
            "2 parameters were given and the text does not name `$1`: in quotes",
        ),
        (
            "set t {a: $1} where a = $1; set t {a: $2} where a = $2",
            "[1, 2, 3]",
            "3 parameters were given and the text does not name `$3`",
        ),
        (
            "get t where a = 99 and a < $1",
            "",
            "parameter $1 is not bound",
        ),
        (
            "set t {a: $1}; del t where a = 99 and a < $2",
            "[1]",
            "parameter $2 is not bound",
        ),
        (
            "set t {a: a + $3} where a = $2",
            "[[[]], 1, 1]",
            "3 parameters were given and the text does not name `$1`",
        ),
        ("compact", "[1]", "the text does not name `$1`"),
        ("compact t", "[1]", "the text does not name `$1`"),
        (
            "create index on t (a) @sorted",
            "[1]",
            "the text does not name `$1`",
        ),
    ] {
        let (code, said) = query_with(h, sql, params, &[]);
        assert_eq!(code, FENNEC_QUERY, "{sql}: {said}");
        assert!(said.contains(why), "{sql}: {said}");
    }
    query(h, "create index on t (a) @sorted", "");
    query(
        h,
        "set t {a: $1} where a = $1; set t {a: $2} where a = $2",
        "[1, 2]",
    );
    // An empty list is no value too many, in a statement's list and in one
    // several share.
    for sql in [
        "set t {a: a + $3} where a = $2",
        "set t {a: a - $3} where a = $2 + $3; get t count",
    ] {
        query(h, sql, "[[], 1, 1]");
    }
    let r = query(h, "get t where a < 5 and at < '2027-01-01' count", "");
    assert!(r.contains(r#"[{"count":1}]"#), "{r}");
    for op in ["<", "!="] {
        let purge = format!("del t where at {op} 'yesterday'");
        let purge = format!(r#"{{"format":1,"collections":[],"migrations":["{purge}"]}}"#);
        let (code, said) = schema(h, &purge, FENNEC_SCHEMA_APPLY);
        assert_eq!(code, FENNEC_QUERY, "{said}");
        assert!(said.contains("`yesterday` names no time"), "{said}");
    }
    by_handle(fennec_close, h);
}

/// `params` is a list, as fennec.h says: an object was `$1`'s value, and `a
/// != $1` then holds of every row.
#[test]
fn parameters_that_are_no_list_are_refused() {
    let h = memory();
    query(h, "create collection t (a int); put t {a: 1}", "");
    for params in [r#"{"a": 1}"#, "1", r#""x""#, "null"] {
        for sql in ["del t where a != $1", "insert t $1", "get t"] {
            let (code, said) = query_with(h, sql, params, &[]);
            assert_eq!(code, FENNEC_QUERY, "{sql} {params}: {said}");
            assert_eq!(
                said,
                r#"{"kind":"error","message":"query error: `params` is a list: [2024, \"rust\"]"}"#,
                "{sql} {params}"
            );
        }
    }
    let r = query(h, "get t where a != $1 count", " [2] ");
    assert!(r.contains(r#"[{"count":1}]"#), "{r}");
    by_handle(fennec_close, h);
}

/// A flag this version does not know is refused by its bits, as a schema's
/// mode and a sync's event are: taken, a later version's was a promise not
/// kept. Nothing is opened, and no lock is held.
#[test]
fn an_open_flag_not_known_is_refused() {
    let path = scratch("flags");
    let p = path.to_str().unwrap();
    for (flags, bits) in [(8, "0x8"), (u32::MAX, "0xfffffff8"), (9, "0x8")] {
        let (code, said) = open(p, flags).unwrap_err();
        assert_eq!(code, FENNEC_MISUSE, "{said}");
        assert!(
            said.contains(&format!("no fennec_open flag {bits}\"")),
            "{said}"
        );
    }
    assert!(!path.exists(), "nothing was made");
    // Nor is a database in memory a file of that name, SQLite's for one.
    let (code, said) = open(":memory:", 0).unwrap_err();
    assert_eq!(code, FENNEC_MISUSE, "{said}");
    assert!(
        said.contains(
            "fennec_open :memory: would be a file of that name: fennec_open_memory opens one in \
             memory"
        ),
        "{said}"
    );
    for made in [":memory:", ":memory:.lock"] {
        assert!(!std::path::Path::new(made).exists(), "{made}");
    }
    let all = FENNEC_OPEN_NO_SYNC | FENNEC_OPEN_IN_MEMORY | FENNEC_OPEN_NO_AUTO_COMPACT;
    by_handle(fennec_close, open(p, all).unwrap());
}

#[test]
fn a_closed_handle_is_refused_and_never_reused() {
    let h = memory();
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_OK);
    let (code, r) = query_with(h, "collections", "", &[]);
    assert_eq!(code, FENNEC_MISUSE, "{r}");
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_MISUSE);
    assert_eq!(by_handle(fennec_sync, h).0, FENNEC_MISUSE);
    assert_ne!(memory(), h);
    assert_eq!(by_handle(fennec_sync, 0).0, FENNEC_MISUSE);
}

#[test]
fn a_json_field_asks_for_its_list_as_json() {
    let h = memory();
    query(h, "create collection t (meta json)", "");
    let (code, r) = query_with(h, "put t {meta: $1}", "[null]", &vector(0, &[0.1, 0.2]));
    assert_eq!(code, FENNEC_QUERY);
    assert!(r.ends_with(r#""exact":[0]}"#), "{r}");
    // Sent again as written, its numbers are kept as written.
    query(h, "put t {meta: $1}", "[[0.1, 0.2]]");
    let r = query(h, "get t select meta", "");
    assert!(r.contains(r#"{"meta":[0.1,0.2]}"#), "{r}");
    by_handle(fennec_close, h);
}

/// A point handed apart as a vector's `f32`s is asked for as JSON, as a
/// json field's list is: 179.999999999 as an `f32` is 180. Sent as written,
/// a radius, a box and `near` answer over its degrees through `@geo`.
#[test]
fn a_point_asks_for_its_list_as_json() {
    let h = memory();
    query(h, "create collection p (name text, loc geo @geo)", "");
    let (code, r) = query_with(h, "put p {loc: $1}", "[null]", &vector(0, &[179.9, -17.7]));
    assert_eq!(code, FENNEC_QUERY);
    assert!(r.ends_with(r#""exact":[0]}"#), "{r}");
    query(
        h,
        "put p [{name: \"date line\", loc: $1}, {name: \"suva\", loc: [178.4419, -18.1248]}]",
        "[[179.999999999, -17.7]]",
    );
    let r = query(h, "get p select loc where name = \"date line\"", "");
    assert!(r.contains(r#"{"loc":[179.999999999,-17.7]}"#), "{r}");
    let r = query(
        h,
        "get p select name where distance(loc, $1) = 0",
        "[[179.999999999, -17.7]]",
    );
    assert!(r.contains("date line") && !r.contains("suva"), "{r}");
    let r = query(
        h,
        "get p where within(loc, [170, -20, -170, -10]) count",
        "",
    );
    assert!(r.contains(r#"{"count":2}"#), "{r}");
    let r = query(
        h,
        "get p select name near loc $1 limit 1",
        "[[178.4, -18.1]]",
    );
    assert!(r.contains(r#"[{"name":"suva""#), "{r}");
    by_handle(fennec_close, h);
}

#[test]
fn changes_name_the_collections_a_write_landed_in() {
    let h = memory();
    query(
        h,
        "create collection a (n int); create collection b (n int)",
        "",
    );
    let seq = |s: &str| -> u64 {
        let n = &s["{\"seq\":".len()..];
        n[..n.find(',').unwrap()].parse().unwrap()
    };
    let at = seq(&changes(h, u64::MAX));
    query(h, "put a {n: 1}", "");
    assert!(changes(h, at).ends_with(r#""collections":["a"]}"#));
    // A text that fails is put back whole and names nothing.
    let at = seq(&changes(h, u64::MAX));
    let (code, _) = query_with(h, "put a {n: 1}; put b {n: \"x\"}", "", &[]);
    assert_eq!(code, FENNEC_TYPE);
    assert!(changes(h, at).ends_with(r#""collections":[]}"#));
    query(h, "drop collection b", "");
    assert!(changes(h, at).ends_with(r#""collections":null}"#));
    by_handle(fennec_close, h);
}

#[test]
fn a_file_is_there_again_after_a_close() {
    let path = scratch("reopen");
    let p = path.to_str().unwrap();
    let h = open(p, 0).unwrap();
    query(
        h,
        "create collection t (title text, e vector<2> @hnsw(cosine))",
        "",
    );
    for i in 0..50 {
        query(
            h,
            "put t {title: $1, e: $2}",
            &format!("[\"n{i}\", [{}, 1]]", i as f32 / 10.0),
        );
    }
    // Open already: here, and so for another process.
    let (code, r) = open(p, 0).unwrap_err();
    assert_eq!(code, FENNEC_LOCKED, "{r}");
    assert_eq!(by_handle(fennec_close, h), (FENNEC_OK, String::new()));
    let h = open(p, 0).unwrap();
    let r = query(h, "get t count", "");
    assert!(r.contains(r#"{"count":50}"#), "{r}");
    let r = query(h, "get t select title near e [0, 1] limit 1", "");
    assert!(r.contains(r#"{"title":"n0","_score":1}"#), "{r}");
    assert_eq!(by_handle(fennec_checkpoint, h).0, FENNEC_OK);
    query(h, "put t {title: \"after\"}", "");
    by_handle(fennec_close, h);
    let h = open(p, 0).unwrap();
    assert!(query(h, "get t count", "").contains(r#"{"count":51}"#));
    by_handle(fennec_close, h);
}

/// A file closed is free to open again at once, whatever else the process
/// does meanwhile: here a thread spawning children, as Swift's tests start
/// a server beside another test's close and open. An `flock` was the open
/// file's, which a child spawned while it was open shares until its exec,
/// and the open after a close was refused now and then: 48 to 66 of these
/// 3 000 in each run, and once in a CI run of `swift test`.
#[test]
fn a_file_closed_opens_again_beside_children_spawned() {
    let path = scratch("spawned");
    let p = path.to_str().unwrap();
    let h = open(p, FENNEC_OPEN_NO_SYNC).unwrap();
    query(h, "create collection t (n int)", "");
    by_handle(fennec_close, h);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let spawning = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut n = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = std::process::Command::new("/bin/sh")
                    .args(["-c", ":"])
                    .status();
                n += 1;
            }
            n
        })
    };
    let mut refused = Vec::new();
    for i in 0..3_000 {
        match open(p, FENNEC_OPEN_NO_SYNC | FENNEC_OPEN_NO_AUTO_COMPACT) {
            Ok(h) => assert_eq!(by_handle(fennec_close, h), (FENNEC_OK, String::new())),
            Err(e) => refused.push((i, e)),
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let spawned = spawning.join().unwrap();
    assert!(spawned > 0);
    assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
}

/// The lock still keeps another process out: the test binary run again
/// as a child that opens the file and holds it until its stdin ends.
#[test]
fn another_process_cannot_open_a_file_held_open() {
    if let Ok(p) = std::env::var("FENNEC_FFI_HOLD") {
        let h = open(&p, 0).unwrap();
        println!("held");
        use std::io::Write;
        std::io::stdout().flush().unwrap();
        let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0u8; 1]);
        by_handle(fennec_close, h);
        return;
    }
    let path = scratch("other-process");
    let p = path.to_str().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "ffi::another_process_cannot_open_a_file_held_open",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("FENNEC_FFI_HOLD", p)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Waits for the child's word that it holds the file.
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("held") {
        line.clear();
        let n = std::io::BufRead::read_line(&mut out, &mut line).unwrap();
        assert!(n > 0, "the child ended before it held the file");
    }
    let (code, r) = open(p, 0).unwrap_err();
    assert_eq!(code, FENNEC_LOCKED, "{r}");
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let h = open(p, 0).unwrap();
    by_handle(fennec_close, h);
}

#[test]
fn a_handle_opened_not_to_sync_writes_on_sync_and_flush() {
    let path = scratch("nosync");
    let p = path.to_str().unwrap();
    let h = open(p, FENNEC_OPEN_NO_SYNC).unwrap();
    query(h, "create collection t (a int)", "");
    let len = || std::fs::metadata(&path).unwrap().len();
    let before = len();
    query(h, "put t {a: 1}", "");
    // In the buffer still.
    assert_eq!(len(), before);
    assert_eq!(by_handle(fennec_flush, h).0, FENNEC_OK);
    assert!(len() > before);
    query(h, "put t {a: 2}", "");
    let before = len();
    assert_eq!(by_handle(fennec_sync, h).0, FENNEC_OK);
    assert!(len() > before);
    by_handle(fennec_close, h);
    // Read into memory rather than mapped: the same file.
    let h = open(p, FENNEC_OPEN_IN_MEMORY).unwrap();
    assert!(query(h, "get t count", "").contains(r#"{"count":2}"#));
    by_handle(fennec_close, h);
}

#[test]
fn a_handle_is_used_from_several_threads_at_once() {
    let path = scratch("threads");
    let h = open(path.to_str().unwrap(), 0).unwrap();
    query(
        h,
        "create collection t (w int, i int, e vector<4> @hnsw(l2))",
        "",
    );
    let threads: Vec<_> = (0..8)
        .map(|w| {
            std::thread::spawn(move || {
                for i in 0..40 {
                    if w % 2 == 0 {
                        let v = vector(2, &[w as f32, i as f32, 1.0, 0.5]);
                        let (code, r) = query_with(
                            h,
                            "put t {w: $1, i: $2, e: $3}",
                            &format!("[{w}, {i}, null]"),
                            &v,
                        );
                        assert_eq!(code, FENNEC_OK, "{r}");
                    } else {
                        let (code, r) = query_with(
                            h,
                            "get t near e $1 limit 3",
                            "[null]",
                            &vector(0, &[0.0, 1.0, 1.0, 0.5]),
                        );
                        assert_eq!(code, FENNEC_OK, "{r}");
                    }
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|t| t.join().unwrap());
    assert!(query(h, "get t count", "").contains(r#"{"count":160}"#));
    by_handle(fennec_close, h);
}

/// A long read is pinned and read with no lock held, as a server reads
/// one: a write lands while it reads, and it answers as at the pin -- a
/// text of several reads all at the one change. The read is held mid-way
/// by a function of its own (`hold`), let go once the write is answered:
/// under the read lock the write would wait for the read and the read for
/// the write, until `hold` gives up, which is the failure.
#[test]
fn a_write_lands_beside_a_pinned_read() {
    use fennec_core::prelude::Value;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let h = memory();
    query(h, "create collection t (n int)", "");
    query(h, "put t [{n: 1}, {n: 2}, {n: 3}]", "");
    let flag = || Arc::new(AtomicBool::new(false));
    let (entered, release, gave_up) = (flag(), flag(), flag());
    {
        let db = fennec_ffi::database(h).unwrap();
        let mut db = db.write().unwrap();
        // Every read it can answer is pinned, these three rows too.
        db.set_pin_at(0);
        let (entered, release, gave_up) = (entered.clone(), release.clone(), gave_up.clone());
        let hold = move |args: &[Value]| {
            entered.store(true, SeqCst);
            let t = Instant::now();
            while !release.load(SeqCst) {
                if t.elapsed() > Duration::from_secs(20) {
                    gave_up.store(true, SeqCst);
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(args[0].clone())
        };
        db.registry_mut()
            .register_fn("hold", Arc::new(hold))
            .unwrap();
    }
    for (text, want) in [
        ("get t select sum(hold(n)) as s", r#"[{"s":6}]"#),
        (
            "get t select sum(hold(n)) as s; get t select count(*) as c",
            r#"[{"c":4}]"#,
        ),
    ] {
        entered.store(false, SeqCst);
        release.store(false, SeqCst);
        let reader = std::thread::spawn(move || query(h, text, ""));
        while !entered.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The read is under way, holding no lock: the write is answered.
        query(h, "put t {n: 10}", "");
        release.store(true, SeqCst);
        let r = reader.join().unwrap();
        assert!(!gave_up.load(SeqCst), "the write waited for the read");
        assert!(r.contains(want), "{text}: {r}");
    }
    assert!(query(h, "get t select sum(n) as s", "").contains(r#"[{"s":26}]"#));
    by_handle(fennec_close, h);
}

#[test]
fn an_index_built_beside_the_database_lands_in_the_file() {
    let path = scratch("maintain");
    let p = path.to_str().unwrap();
    let h = open(p, 0).unwrap();
    query(h, "create collection t (k text, e vector<2>)", "");
    query(
        h,
        "put t [{k: \"a\", e: [1, 0]}, {k: \"b\", e: [0, 1]}]",
        "",
    );
    query(h, "create index on t (e) @hnsw(l2)", "");
    query(h, "create index on t (k) @hash", "");
    query(h, "compact", "");
    by_handle(fennec_close, h);
    let h = open(p, 0).unwrap();
    let r = query(
        h,
        "get t select k where k = \"b\" near e [0, 1] limit 1",
        "",
    );
    assert!(r.contains(r#"{"k":"b","_score":0}"#), "{r}");
    by_handle(fennec_close, h);
}

fn schema(h: u64, text: &str, mode: u32) -> (i32, String) {
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_schema(
            h,
            text.as_ptr(),
            text.len(),
            mode,
            &mut out,
            std::ptr::null_mut(),
        )
    };
    taken(code, out)
}

fn warm(h: u64, only: &str) -> (i32, String) {
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe { fennec_warm(h, only.as_ptr(), only.len(), &mut out, std::ptr::null_mut()) };
    taken(code, out)
}

/// What an open leaves for the first read is built by `fennec_warm`: those
/// it names, then the rest, and none twice.
#[test]
fn warm_builds_what_an_open_left_unbuilt() {
    let path = scratch("warm");
    let p = path.to_str().unwrap();
    let h = open(p, 0).unwrap();
    query(
        h,
        "create collection t (a text @hash, b text @text, c int @sorted)",
        "",
    );
    query(
        h,
        "put t [{a: \"x\", b: \"one two\", c: 1}, {a: \"y\", b: \"two\", c: 2}]",
        "",
    );
    by_handle(fennec_close, h);
    let h = open(p, 0).unwrap();
    assert_eq!(warm(h, "t.b"), (FENNEC_OK, r#"{"built":1}"#.into()));
    assert_eq!(warm(h, ""), (FENNEC_OK, r#"{"built":2}"#.into()));
    assert_eq!(warm(h, ""), (FENNEC_OK, r#"{"built":0}"#.into()));
    let r = query(h, "get t select a match b \"two\" limit 5", "");
    assert!(r.contains(r#""a":"y""#), "{r}");
    by_handle(fennec_close, h);
}

/// A schema declared in code is compared and applied as the browser module
/// does it, a file kept between, and described back as it was declared.
#[test]
fn a_declared_schema_is_applied_once_and_described() {
    let path = scratch("schema");
    let p = path.to_str().unwrap();
    let todos = r#"{"format":1,"collections":[{"name":"todos","fields":[{"name":"title","type":"text","required":true},{"name":"at","type":"timestamp","index":{"kind":"sorted"}}]}],"migrations":["alter collection todos rename field name to title"]}"#;
    let h = open(p, 0).unwrap();
    let (code, plan) = schema(h, todos, FENNEC_SCHEMA_PLAN);
    assert_eq!(code, FENNEC_OK, "{plan}");
    assert!(
        plan.contains(r#""applied":false"#) && plan.contains("create collection todos"),
        "{plan}"
    );
    assert_eq!(
        query(h, "collections", ""),
        r#"{"kind":"schemas","collections":[]}"#
    );
    let (code, done) = schema(h, todos, FENNEC_SCHEMA_APPLY);
    assert_eq!(code, FENNEC_OK, "{done}");
    assert!(
        done.contains(r#""applied":true,"ran":false,"migrations":[1]"#),
        "{done}"
    );
    by_handle(fennec_close, h);
    let h = open(p, 0).unwrap();
    let (_, again) = schema(h, todos, FENNEC_SCHEMA_APPLY);
    assert!(
        again.contains(r#""applied":false"#) && again.contains(r#""statements":[]"#),
        "{again}"
    );
    let (_, described) = schema(h, "", FENNEC_SCHEMA_DESCRIBE);
    assert_eq!(
        described,
        r#"{"format":1,"collections":[{"name":"todos","fields":[{"name":"title","type":"text","required":true},{"name":"at","type":"timestamp","index":{"kind":"sorted"}}]}]}"#
    );
    // Followed, a field the database lacks is told, and nothing runs.
    let more = todos.replace(
        r#"{"name":"at""#,
        r#"{"name":"due","type":"int"},{"name":"at""#,
    );
    let (_, f) = schema(h, &more, FENNEC_SCHEMA_FOLLOW);
    assert!(f.contains(r#""kind":"field_missing""#), "{f}");
    let (code, bad) = schema(h, "{}", FENNEC_SCHEMA_APPLY);
    assert_eq!(code, FENNEC_QUERY, "{bad}");
    by_handle(fennec_close, h);
}

/// `include/fennec.h` declares every function the library exports, and only
/// those: it is written by hand.
#[test]
fn the_header_declares_what_the_library_exports() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let names = |text: &str, before: &str| -> Vec<String> {
        let mut out: Vec<String> = text
            .match_indices(before)
            .filter_map(|(at, _)| {
                let rest = &text[at + before.len()..];
                let name: String = rest
                    .chars()
                    .skip_while(|c| *c == ' ' || *c == '*')
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                name.starts_with("fennec_").then_some(name)
            })
            .collect();
        out.sort();
        out.dedup();
        out
    };
    let header = std::fs::read_to_string(root.join("include/fennec.h")).unwrap();
    let declared: Vec<String> = header
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim_start().starts_with('*') && !l.starts_with("/*"))
        .flat_map(|l| {
            l.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|w| w.starts_with("fennec_") && l.contains(&format!("{w}(")))
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let exported = names(&lib, "extern \"C\" fn");
    assert_eq!(declared, exported);
    // And its codes are the library's.
    for (name, value) in [
        ("FENNEC_OK", FENNEC_OK),
        ("FENNEC_NOT_FOUND", FENNEC_NOT_FOUND),
        ("FENNEC_QUERY", FENNEC_QUERY),
        ("FENNEC_IO", FENNEC_IO),
        ("FENNEC_DENIED", FENNEC_DENIED),
        ("FENNEC_PANIC", FENNEC_PANIC),
        ("FENNEC_MISUSE", FENNEC_MISUSE),
        ("FENNEC_LOCKED", FENNEC_LOCKED),
        ("FENNEC_OPEN_NO_SYNC", FENNEC_OPEN_NO_SYNC as i32),
        ("FENNEC_OPEN_IN_MEMORY", FENNEC_OPEN_IN_MEMORY as i32),
        (
            "FENNEC_OPEN_NO_AUTO_COMPACT",
            FENNEC_OPEN_NO_AUTO_COMPACT as i32,
        ),
        ("FENNEC_SYNC_POLL", FENNEC_SYNC_POLL as i32),
        ("FENNEC_SYNC_RESPONSE", FENNEC_SYNC_RESPONSE as i32),
        ("FENNEC_SYNC_OPENED", FENNEC_SYNC_OPENED as i32),
        ("FENNEC_SYNC_BYTES", FENNEC_SYNC_BYTES as i32),
        ("FENNEC_SYNC_CLOSED", FENNEC_SYNC_CLOSED as i32),
        ("FENNEC_SYNC_TIMER", FENNEC_SYNC_TIMER as i32),
        ("FENNEC_SYNC_SIGNAL", FENNEC_SYNC_SIGNAL as i32),
        ("FENNEC_SCHEMA_PLAN", FENNEC_SCHEMA_PLAN as i32),
        ("FENNEC_SCHEMA_APPLY", FENNEC_SCHEMA_APPLY as i32),
        ("FENNEC_SCHEMA_FOLLOW", FENNEC_SCHEMA_FOLLOW as i32),
        ("FENNEC_SCHEMA_DESCRIBE", FENNEC_SCHEMA_DESCRIBE as i32),
    ] {
        assert!(
            header.contains(&format!("#define {name} {value}")),
            "{name}"
        );
    }
    assert!(header.contains(&format!(
        "#define FENNEC_VECTOR_EXACT {FENNEC_VECTOR_EXACT:#x}u"
    )));
}

#[test]
fn the_version_is_the_crates() {
    // SAFETY: `fennec_version` answers a static NUL-ended string.
    let v = unsafe { CStr::from_ptr(fennec_version()) };
    assert_eq!(v.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
}

fn feed(h: u64, kind: u32, id: u64, status: i32, bytes: &[u8]) -> String {
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_sync_feed(
            h,
            kind,
            id,
            status,
            0,
            bytes.as_ptr(),
            bytes.len(),
            &mut out,
            std::ptr::null_mut(),
        )
    };
    let (code, text) = taken(code, out);
    assert_eq!(code, FENNEC_OK, "{text}");
    text
}

/// A handle made to sync routes a write to a synced collection through the
/// sync -- applied at once, a request for the server due -- and leaves the
/// rest as it was.
#[test]
fn a_synced_handle_queues_its_writes_for_the_server() {
    let h = memory();
    query(
        h,
        "create collection tasks (key text @hash, title text)",
        "",
    );
    query(h, "create collection notes (t text)", "");
    let config = r#"{"url":"https://example.test","token":"tk","seed":"0123456789abcdef0123456789abcdef","shapes":[{"collection":"tasks","key":"key"}]}"#;
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_sync_start(
            h,
            config.as_ptr(),
            config.len(),
            &mut out,
            std::ptr::null_mut(),
        )
    };
    let (code, actions) = taken(code, out);
    assert_eq!(code, FENNEC_OK, "{actions}");
    assert!(
        actions.contains(r#""do":"stream","id":1,"url":"https://example.test/tasks/changes""#),
        "{actions}"
    );
    assert!(
        actions.contains(r#""authorization":"Bearer tk""#),
        "{actions}"
    );
    feed(h, FENNEC_SYNC_OPENED, 1, 200, b"");
    let seed =
        b"event: seed\ndata: {\"seq\":3,\"rows\":[{\"id\":1,\"key\":\"x\",\"title\":\"one\"}]}\n\n";
    let a = feed(h, FENNEC_SYNC_BYTES, 1, 0, seed);
    assert!(a.contains("changed"), "{a}");

    let r = query(h, r#"put tasks {title: "two"}"#, "");
    assert_eq!(r, r#"{"kind":"affected","count":1}"#);
    let a = feed(h, FENNEC_SYNC_POLL, 0, 0, b"");
    assert!(
        a.contains(r#""do":"request""#) && a.contains("/query") && a.contains("idempotency-key"),
        "{a}"
    );
    let titles = query(h, "get tasks select title order title", "");
    assert!(
        titles.contains(r#"[{"title":"one"},{"title":"two"}]"#),
        "{titles}"
    );
    let (_, status) = by_handle(fennec_sync_status, h);
    assert!(status.contains(r#""pending":1"#), "{status}");
    // A local collection is the app's own; the server's schema is not.
    query(h, r#"put notes {t: "x"}"#, "");
    let (code, text) = query_with(h, "drop collection tasks", "", &[]);
    assert_eq!(code, FENNEC_READ_ONLY, "{text}");
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_OK);
}

/// A call whose statement reads is a read in the native library too, on a
/// handle no file was opened before: taken beside the other readers, its
/// answer the last statement's and no change counted -- alone and in a
/// text of reads -- while one that writes lands as a write.
#[test]
fn a_call_that_reads_is_read_beside_the_readers() {
    let h = memory();
    query(
        h,
        "create collection notes (title text, n int); \
         put notes {title: 'a', n: 1}; put notes {title: 'b', n: 2}; \
         create statement titles($over int) as get notes select title where n > $over; \
         create statement note($t text) public as insert notes {title: $t, n: 9} returning id",
        "",
    );
    let seq = |s: &str| -> u64 {
        let n = &s["{\"seq\":".len()..];
        n[..n.find(',').unwrap()].parse().unwrap()
    };
    let at = seq(&changes(h, u64::MAX));
    let r = query(h, "call titles {over: 1}", "");
    assert!(r.contains(r#"[{"title":"b"}]"#), "{r}");
    let r = query(h, "get notes count; call titles $1", r#"[{"over": 0}]"#);
    assert!(r.contains(r#"{"title":"a"},{"title":"b"}"#), "{r}");
    assert_eq!(seq(&changes(h, u64::MAX)), at);
    let r = query(h, "call note {t: 'c'}", "");
    assert!(r.contains(r#""id":3"#), "{r}");
    assert_eq!(seq(&changes(h, u64::MAX)), at + 1);
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_OK);
}

/// A synced handle refuses every named statement through `fennec_query`, a
/// call that reads among them, in the sync's words (`NAMED`): a call the
/// replica held was answered from its part of the rows (0), and one it did
/// not as a missing statement (`FENNEC_NOT_FOUND`), since the read branch
/// ran before the sync was asked. The sync scenarios ask the sync itself,
/// so only a call through the library meets that order.
#[test]
fn a_synced_handle_refuses_a_call_that_reads() {
    let h = memory();
    query(
        h,
        "create collection tasks (key text @hash, title text); \
         create statement titles() as get tasks select title",
        "",
    );
    let config = r#"{"url":"https://example.test","token":"tk","seed":"0123456789abcdef0123456789abcdef","shapes":[{"collection":"tasks","key":"key"}]}"#;
    let mut out = std::ptr::null_mut();
    // SAFETY: pointers and lengths of live `&str`s and slices, or NULL as
    // fennec.h's *Pointers and lengths* allows; the out pointers locals' or
    // NULL.
    let code = unsafe {
        fennec_sync_start(
            h,
            config.as_ptr(),
            config.len(),
            &mut out,
            std::ptr::null_mut(),
        )
    };
    let (code, actions) = taken(code, out);
    assert_eq!(code, FENNEC_OK, "{actions}");
    feed(h, FENNEC_SYNC_OPENED, 1, 200, b"");
    let seed =
        b"event: seed\ndata: {\"seq\":3,\"rows\":[{\"id\":1,\"key\":\"x\",\"title\":\"one\"}]}\n\n";
    feed(h, FENNEC_SYNC_BYTES, 1, 0, seed);
    for sql in [
        "call titles",
        "get tasks count; call titles",
        "call missing",
        "create statement more() as get tasks select key",
    ] {
        let (code, text) = query_with(h, sql, "", &[]);
        assert_eq!(code, FENNEC_QUERY, "{sql}: {text}");
        assert!(
            text.contains("a synced database runs no named statement"),
            "{sql}: {text}"
        );
    }
    let (_, status) = by_handle(fennec_sync_status, h);
    assert!(status.contains(r#""pending":0"#), "{status}");
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_OK);
}

/// The native library runs no schedule (F3's decision 8): an app's file
/// whose slot is due -- `tick`, every hour, defined a day ago by a server
/// -- takes the app's writes and keeps its slot due and unmarked; the app
/// runs one by hand with `call`, in the server's token's place, which marks
/// nothing; and the library takes no definition, which no scheduler of its
/// would run.
#[test]
fn the_native_library_runs_no_schedule() {
    let path = scratch("scheduled");
    {
        fennec_ql::install();
        let mut db = fennec_core::fs::open(&path).unwrap();
        db.allow_schedules();
        let now = fennec_core::time::now_ms().unwrap();
        db.set_clock(Some(now - 25 * 3_600_000));
        for q in [
            "create collection ticks (slot timestamp, n int)",
            "create statement tick every 1h as insert ticks {slot: slot(), n: 1}",
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        if let Some(sync) = db.flush().unwrap() {
            sync().unwrap();
        }
    }
    let p = path.to_str().unwrap();
    let h = open(p, 0).unwrap();
    query(h, "put ticks {n: 2}", "");
    query(h, "call tick", "");
    let (code, text) = query_with(
        h,
        "create statement tock every 1d as insert ticks {n: 3}",
        "",
        &[],
    );
    assert_ne!(code, FENNEC_OK, "{text}");
    assert!(text.contains("no scheduler runs"), "{text}");
    assert_eq!(by_handle(fennec_close, h).0, FENNEC_OK);
    let db = fennec_core::fs::open(&path).unwrap();
    assert!(db.last_mark("tick").is_none() && db.pending().is_empty());
    let due = db.due(fennec_core::time::now_ms().unwrap());
    assert!(due[0].run.is_some(), "still due");
    let ticks = (db.stats().iter())
        .find(|s| s.name == "ticks")
        .map_or(0, |s| s.documents);
    assert_eq!(ticks, 2, "the app's row and its call's");
}
