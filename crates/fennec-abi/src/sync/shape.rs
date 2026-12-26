//! A shape -- the rows of one collection a replica keeps -- as a binding
//! hands it over, and what is made of it: the subscription's query string
//! and the local collection's text. `web/fennec.js`'s `normalizeShape`,
//! `shapeParams` and `schemaDDL`, written once for every native binding.

use fennec_core::error::{Error, Result};
use fennec_core::json;
use fennec_core::query::Statement;
use fennec_core::value::Value;
use std::cell::RefCell;
use std::collections::HashMap;

/// A member of a JSON object, by name.
pub fn member<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.iter().find(|(k, _)| k == name).map(|(_, v)| v),
        _ => None,
    }
}

/// Refuses a member of `v` that is none of those `what` takes, which
/// [`member`] would pass over: a shape's `were`, read as no filter, put
/// every row on the device.
pub fn only(v: &Value, what: &str, takes: &[&str]) -> Result<()> {
    let Value::Object(m) = v else {
        return Ok(());
    };
    match m.iter().find(|(k, _)| !takes.contains(&k.as_str())) {
        None => Ok(()),
        Some((k, _)) => Err(Error::Query(format!(
            "{what} takes {}, not `{k}`",
            both(takes)
        ))),
    }
}

/// `` `a`, `b` and `c` ``.
pub fn both(names: &[&str]) -> String {
    let last = names.len().saturating_sub(1);
    let one = |(i, n): (usize, &&str)| match i {
        0 => format!("`{n}`"),
        i if i == last => format!(" and `{n}`"),
        _ => format!(", `{n}`"),
    };
    names.iter().enumerate().map(one).collect()
}

/// FennecQL's identifier rule, as the builders and the lexer read it.
pub fn ident(name: &str, what: &str) -> Result<String> {
    let mut chars = name.chars();
    let ok = matches!(chars.next(), Some(c) if c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric());
    match ok {
        true => Ok(name.to_string()),
        false => Err(Error::Query(format!(
            "invalid {what} name: {}",
            json::to_string(&Value::Text(name.into()))
        ))),
    }
}

pub struct Spec {
    pub collection: String,
    pub key: Option<String>,
    pub select: Option<Vec<String>>,
    /// The filter as the subscription's query string takes it,
    /// `field=op.value`.
    pub params: Vec<(String, String)>,
}

/// `{collection, where?, select?, key?}`.
pub fn spec(v: &Value) -> Result<Spec> {
    only(v, "a shape", &["collection", "where", "select", "key"])?;
    let collection = match member(v, "collection") {
        Some(Value::Text(c)) => ident(c, "collection")?,
        _ => {
            return Err(Error::Query(
                "a shape must be `{ collection, where?, select?, key? }`".into(),
            ))
        }
    };
    let key = match member(v, "key") {
        None | Some(Value::Null) => None,
        Some(Value::Text(k)) => Some(ident(k, "field")?),
        Some(_) => return Err(Error::Query("a shape's `key` is a field's name".into())),
    };
    let select = match member(v, "select") {
        None | Some(Value::Null) => None,
        // `[]` was the ids alone, every other field of a row null.
        Some(Value::List(cols)) if cols.is_empty() => {
            return Err(Error::Query(
                "a shape's `select` is a list of the fields it takes, one at least".into(),
            ))
        }
        Some(Value::List(cols)) => {
            let mut out = vec!["id".to_string()];
            for c in cols {
                let Value::Text(c) = c else {
                    return Err(Error::Query("a shape's `select` lists fields".into()));
                };
                let c = ident(c, "field")?;
                if !out.contains(&c) {
                    out.push(c);
                }
            }
            Some(out)
        }
        Some(_) => return Err(Error::Query("a shape's `select` lists fields".into())),
    };
    let params = match member(v, "where") {
        None | Some(Value::Null) => Vec::new(),
        Some(w @ Value::Object(_)) => where_params(w)?,
        Some(_) => return Err(Error::Query("a shape condition must be an object".into())),
    };
    Ok(Spec {
        collection,
        key,
        select,
        params,
    })
}

/// The JS sync layer's operator names, to the REST surface's.
fn rest_op(k: &str) -> Option<&'static str> {
    Some(match k {
        "=" | "eq" => "eq",
        "!=" | "ne" | "neq" => "neq",
        "<" | "lt" => "lt",
        "<=" | "lte" | "le" => "lte",
        ">" | "gt" => "gt",
        ">=" | "gte" | "ge" => "gte",
        "like" => "like",
        "~" | "contains" => "contains",
        "has" => "has",
        "in" => "in",
        _ => return None,
    })
}

/// `{status: 'open', priority: {gte: 3}}` as `status=eq.open&priority=gte.3`:
/// no `or`, no call, the escaping the transport's and the types the
/// server's, as a shape is in JS.
fn where_params(w: &Value) -> Result<Vec<(String, String)>> {
    let Value::Object(fields) = w else {
        unreachable!()
    };
    let mut out = Vec::new();
    for (field, spec) in fields {
        let field = ident(field, "field")?;
        match spec {
            Value::Null => out.push((field, "is.null".into())),
            // As the builders refuse it: no condition, it was every row.
            Value::Object(ops) if ops.is_empty() => {
                return Err(Error::Query(format!(
                    "empty condition object (field: {field})"
                )))
            }
            Value::Object(ops) => {
                for (k, v) in ops {
                    if k == "not" {
                        let inner = match v {
                            Value::Null => "is.null".to_string(),
                            Value::Object(o) if o.len() == 1 => op(&o[0].0, &o[0].1, &field)?,
                            Value::Object(_) => {
                                return Err(Error::Query("`not` takes a single condition".into()))
                            }
                            v => op("eq", v, &field)?,
                        };
                        out.push((field.clone(), format!("not.{inner}")));
                    } else {
                        out.push((field.clone(), op(k, v, &field)?));
                    }
                }
            }
            v => out.push((field.clone(), format!("eq.{}", scalar(v, &field)?))),
        }
    }
    Ok(out)
}

fn op(k: &str, v: &Value, field: &str) -> Result<String> {
    let op = rest_op(k)
        .ok_or_else(|| Error::Query(format!("unknown operator `{k}` in shape (field: {field})")))?;
    if op != "in" {
        let mut text = scalar(v, field)?;
        // A shape's `like` is FennecQL's, a builder's too, whose pattern has
        // no escape: the query string's has, and takes no star bare
        // (fennec-http's `api::text_test`).
        if op == "like" {
            text = text.replace('\\', "\\\\").replace('*', "\\*");
        }
        return Ok(format!("{op}.{text}"));
    }
    let items: Vec<Value> = match v {
        Value::List(l) => l.clone(),
        Value::Vector(f) => f.iter().map(|x| Value::Float(*x as f64)).collect(),
        _ => Vec::new(),
    };
    if items.is_empty() {
        return Err(Error::Query(format!(
            "`in` expects a non-empty array (field: {field})"
        )));
    }
    let texts: Result<Vec<String>> = items.iter().map(|x| scalar(x, field)).collect();
    Ok(format!("in.({})", listed(&texts?)))
}

/// The texts of a shape's `in` as the list of `in.(..)` holds them: each as
/// it is, or, where a server would read another of it, in double quotes, a
/// `\` before each quote and backslash (fennec-http's `api::listed`). Bare,
/// `Doe, Jane` was the two texts `Doe` and `Jane`: a replica followed the
/// wrong rows, and said nothing.
///
/// Quoted only there, and so by its place too: a server from before the
/// quotes looks for a text with them on, and reads every other as it did.
/// It split the list at its commas, took the blanks off each text and cut
/// every bracket the list began or ended with. Beside those, this release's
/// reads another of a text that begins with a quote and of the empty one
/// alone, `in.()`, a list of nothing, and refuses texts whose brackets read
/// two ways, by those that do not pair in their text (`api::two_ways`): one
/// that a later text closes, `f(a,b)`, or a list that seems to end and
/// another to begin, `a),(b`. As `web/fennec.js` quotes them.
fn listed(texts: &[String]) -> String {
    let last = texts.len().saturating_sub(1);
    let quoted = |i: usize, t: &str| {
        t.contains(',')
            || t.starts_with(|c: char| c == '"' || c.is_whitespace())
            || t.ends_with(char::is_whitespace)
            || (i == 0 && t.starts_with('('))
            || (i == last && t.ends_with(')'))
            || (last == 0 && t.is_empty())
    };
    // Each without the pairs of brackets in it, a quoted one a quote.
    let without = |(i, t): (usize, &String)| {
        if quoted(i, t) {
            return "\"".to_string();
        }
        let (mut left, mut opened) = (String::new(), Vec::new());
        for c in t.chars() {
            match c {
                '(' => opened.push(left.len()),
                ')' => {
                    if let Some(at) = opened.pop() {
                        left.truncate(at);
                        continue;
                    }
                }
                _ => {}
            }
            left.push(c);
        }
        left
    };
    let left: Vec<String> = texts.iter().enumerate().map(without).collect();
    let (mut two_ways, mut opened, mut closed) = (false, false, false);
    for c in left.join(",").chars() {
        match c {
            '(' => (two_ways, opened) = (two_ways || closed, true),
            ')' => (two_ways, closed) = (two_ways || opened, true),
            ',' => {}
            c => closed &= c.is_whitespace(),
        }
    }
    let written = |(t, left): (&String, &String)| {
        if left != "\"" && !(two_ways && left.contains(['(', ')'])) {
            return t.clone();
        }
        format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
    };
    let each: Vec<String> = texts.iter().zip(&left).map(written).collect();
    each.join(",")
}

fn scalar(v: &Value, field: &str) -> Result<String> {
    match v {
        Value::Null => Err(Error::Query(format!(
            "a shape value cannot be empty (field: {field})"
        ))),
        Value::Text(s) => Ok(s.clone()),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(json::to_string(v)),
        _ => Err(Error::Query(format!(
            "a shape value must be a scalar (field: {field})"
        ))),
    }
}

/// Percent-encoding for a query string: everything but RFC 3986's
/// unreserved characters.
pub fn encode(s: &str, out: &mut String) {
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

/// What this library makes of a schema of `GET /collections` ([`read`]).
pub struct Read {
    /// The `create collection` it makes, and its text: two listings that
    /// make one text say the same of the collection to this library.
    pub create: Statement,
    pub text: String,
    /// What of the schema it does not read, a piece in words each: nothing
    /// of what a server of its release or an earlier one lists.
    pub unread: Vec<String>,
}

/// The pieces of one collection's schema tried against the parser, at most,
/// alike ones once: a listing with 100 000 indexes no parser knows held the
/// app's thread 50 seconds. What is left untried goes as what does not read.
const TRIES: usize = 1000;

/// The pieces left out that are named to the app, at most.
const TOLD: usize = 20;

/// The lines asked of the parser, and whether each reads ([`TRIES`]).
#[derive(Default)]
struct Asked(RefCell<HashMap<String, bool>>);

impl Asked {
    /// Whether a collection of `lines` reads, `name` before the first.
    fn reads(&self, name: &str, lines: &str) -> bool {
        let text = format!("create collection t ({name}{lines})");
        let mut asked = self.0.borrow_mut();
        if let Some(&reads) = asked.get(&text) {
            return reads;
        }
        if asked.len() == TRIES {
            return false;
        }
        let reads = fennec_ql::parse_listed(&text).is_ok();
        asked.insert(text, reads);
        reads
    }

    fn done(&self) -> bool {
        self.0.borrow().len() == TRIES
    }
}

/// The collection this library makes of a schema of `GET /collections`.
///
/// An app's replica is upgraded with the app, after its server, and one word
/// of a listing it did not read stopped every shape's stream and every write
/// for good. So the listing is read as it is ([`schema_ddl`]), whole, and
/// only where that is refused a piece at a time ([`ddl`]), [`TRIES`] of them.
pub fn read(schema: &Value) -> Result<Read> {
    let text = schema_ddl(schema)?;
    if let Ok(create) = fennec_ql::parse_listed(&text) {
        let unread = Vec::new();
        return Ok(Read {
            create,
            text,
            unread,
        });
    }
    let mut unread = Vec::new();
    let text = ddl(schema, Some(&Asked::default()), &mut unread)?;
    if let Some(more @ 1..) = unread.len().checked_sub(TOLD) {
        unread.truncate(TOLD);
        unread.push(format!("and {more} more"));
    }
    Ok(Read {
        create: fennec_ql::parse_listed(&text)?,
        text,
        unread,
    })
}

/// `create collection if not exists` text from a schema of `GET
/// /collections`, field order, types, collations and indexes as the server
/// has them: a document is its values in field order, and a replica whose
/// fields drifted would read rows wrong. `@unique` is a plain hash, as on a
/// replica: a batch lands rows' last states one at a time, and a value
/// moved between two collided -- and so is a unique index over several
/// fields an ordered one. A `required` field listed with a `default` is
/// asked for by no write here: its server fills it, and an app written
/// before the field had its own insert refused by its own replica.
pub fn schema_ddl(schema: &Value) -> Result<String> {
    ddl(schema, None, &mut Vec::new())
}

/// [`schema_ddl`]'s text, or, where the parser is `asked`, each piece of it kept
/// where its line reads with it, what does not in `unread`: a type is `json`
/// then, which holds a value as it came, a collation `und`, Unicode's order for
/// every language, and an index goes by [`index`]. A field's line is asked
/// alone, under one name for all, so a wide collection's are read in one pass
/// and those declared alike in one try; an index over several fields beside the
/// lines it needs ([`beside`]).
fn ddl(schema: &Value, asked: Option<&Asked>, unread: &mut Vec<String>) -> Result<String> {
    let name = match member(schema, "name") {
        Some(Value::Text(n)) => ident(n, "collection")?,
        _ => return Err(Error::Query("a schema with no name".into())),
    };
    let list = |of: &str| match member(schema, of) {
        Some(Value::List(l)) => l.as_slice(),
        _ => &[],
    };
    // Two expiries in one collection, as a later server may list: each an
    // ordered index then, as one [`index`] does not read whole.
    let ttl =
        |f: &&Value| matches!(member(f, "index"), Some(Value::Text(ix)) if ix.starts_with("ttl"));
    let two = list("fields").iter().filter(ttl).nth(1).is_some()
        && asked.is_some_and(|a| !a.reads("", "a timestamp @ttl(1h), b timestamp @ttl(1h)"));
    let alone = &|l: &str| asked.is_none_or(|a| !(two && l.contains("@ttl")) && a.reads("a ", l));
    let mut lines: Vec<String> = Vec::new();
    for f in list("fields") {
        let Some(Value::Text(n)) = member(f, "name") else {
            return Err(Error::Query(format!("a field of `{name}` with no name")));
        };
        let n = ident(n, "field")?;
        // One of no text is a form a later server gives it, held as json too.
        let ty = word(f, "type").unwrap_or("null".into());
        let mut line = ty.clone();
        if !alone(&line) {
            unread.push(format!("the type `{ty}` of `{n}`, held as json"));
            line = "json".into();
        }
        if let Some(c) = word(f, "collate") {
            if !add(&mut line, &format!("collate {c}"), alone) {
                unread.push(format!("the collation `{c}` of `{n}`"));
                add(&mut line, "collate und", alone);
            }
        }
        let is = |word: &str| matches!(member(f, word), Some(Value::Bool(true)));
        // The replica's `=` and its indexes compare as the server's.
        if is("nocase") && !add(&mut line, "nocase", alone) {
            unread.push(format!("the `nocase` of `{n}`"));
        }
        if is("required") && matches!(member(f, "default"), None | Some(Value::Null)) {
            add(&mut line, "required", alone);
        }
        // Its own, and the `@text` beside it: a replica's `match` finds
        // what the server's does.
        for ix in [word(f, "index"), word(f, "also")].iter().flatten() {
            index(&mut line, &n, ix, alone, unread);
        }
        lines.push(format!("{n} {line}"));
    }
    let named: HashMap<&str, &str> = (lines.iter())
        .filter_map(|l| Some((l.split(' ').next()?, l.as_str())))
        .collect();
    let mut over: Vec<String> = Vec::new();
    for ix in list("indexes") {
        let ix = index_text(ix);
        over.push(match ix.strip_prefix("unique(") {
            Some(keys) => format!("@sorted({keys}"),
            None => format!("@{ix}"),
        });
        if asked.is_some_and(|a| a.done() || !a.reads("", &beside(&named, &over))) {
            over.pop();
            unread.push(format!("the index `{ix}`"));
        }
    }
    let lines: Vec<&str> = lines.iter().chain(&over).map(String::as_str).collect();
    Ok(format!(
        "create collection if not exists {name} ({})",
        lines.join(", ")
    ))
}

/// What the last index of `over` several fields is asked with: those before it
/// and the lines of the fields they name.
fn beside(named: &HashMap<&str, &str>, over: &[String]) -> String {
    let over = over.join(", ");
    let names = over.split(|c: char| c != '_' && !c.is_alphanumeric());
    let mut lines: Vec<&str> = names.filter_map(|n| named.get(n).copied()).collect();
    lines.sort_unstable();
    lines.dedup();
    lines.push(&over);
    lines.join(", ")
}

/// An index as a server lists it: a text, or a form a later one gives it.
fn index_text(ix: &Value) -> String {
    match ix {
        Value::Text(ix) => ix.clone(),
        ix => json::to_string(ix),
    }
}

/// What a server lists of a field under `name`, in the same two forms; none
/// where it says there is none.
fn word(f: &Value, name: &str) -> Option<String> {
    match member(f, name)? {
        Value::Null | Value::Bool(false) => None,
        Value::Text(t) if t.is_empty() || t == "none" => None,
        v => Some(index_text(v)),
    }
}

/// ` more` added to a field's `line` where it reads with it, which it says.
fn add(line: &mut String, more: &str, reads: &dyn Fn(&str) -> bool) -> bool {
    let with = format!("{line} {more}");
    let read = reads(&with);
    if read {
        *line = with;
    }
    read
}

/// The index `ix` a server lists of field `n`, added to its `line`: as it is
/// listed, or without the settings that do not read, so `match` and `near`
/// go on. Left out where its kind does not, or a vector's metric, its first
/// word with no `=`: by another, `near` ranks wrong. An expiry with a
/// setting that does not is an ordered index alone, its rows going as the
/// server deletes them: without the setting it may hide a row the server
/// still has.
fn index(
    line: &mut String,
    n: &str,
    ix: &str,
    reads: &dyn Fn(&str) -> bool,
    unread: &mut Vec<String>,
) {
    // `unique` a plain hash, as [`schema_ddl`] says.
    let hashed = (ix.strip_prefix("unique")).map_or(ix.to_string(), |more| format!("hash{more}"));
    if add(line, &format!("@{hashed}"), reads) {
        return;
    }
    let (kind, given) = (hashed.strip_suffix(')'))
        .and_then(|ix| ix.split_once('('))
        .unwrap_or((&hashed, ""));
    let (mut kept, mut lost) = (Vec::new(), Vec::new());
    for s in given.split(", ").filter(|s| !s.is_empty()) {
        kept.push(s);
        if !reads(&format!("{line} @{kind}({})", kept.join(", "))) {
            kept.pop();
            lost.push(s);
        }
    }
    let by = given.split(", ").find(|s| !s.contains('='));
    let left = match kind {
        "ttl" => "@sorted".to_string(),
        "hnsw" if by.is_some_and(|by| lost.contains(&by)) => String::new(),
        _ if kept.is_empty() => format!("@{kind}"),
        _ => format!("@{kind}({})", kept.join(", ")),
    };
    if left.is_empty() || !add(line, &left, reads) || kind == "ttl" {
        unread.push(format!("the index `{ix}` of `{n}`"));
        return;
    }
    for s in lost {
        unread.push(format!("the setting `{s}` of `{n}`'s index"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(src: &str) -> Vec<(String, String)> {
        spec(&json::parse_json(src).unwrap()).unwrap().params
    }

    #[test]
    fn a_shape_condition_reads_as_the_js_one() {
        assert_eq!(
            params(
                r#"{"collection":"t","where":{"status":"open","p":{"gte":3,"lt":9},"x":null,"y":{"not":{"in":[1,2]}}}}"#
            ),
            [
                ("p".into(), "gte.3".into()),
                ("p".into(), "lt.9".into()),
                ("status".into(), "eq.open".into()),
                ("x".into(), "is.null".into()),
                ("y".into(), "not.in.(1,2)".into()),
            ]
        );
        for bad in [
            r#"{"collection":"t","where":{"a":{"nope":1}}}"#,
            r#"{"collection":"t","where":{"a":{"in":[]}}}"#,
            r#"{"collection":"t","where":{"a b":1}}"#,
            r#"{"collection":"t","where":{"a":{"eq":[1,"x"]}}}"#,
            r#"{"where":{}}"#,
        ] {
            assert!(spec(&json::parse_json(bad).unwrap()).is_err(), "{bad}");
        }
    }

    /// A listed text a server would read as another goes in quotes, by its
    /// place too, and no other: a server from before the quotes reads the
    /// rest as it did.
    #[test]
    fn a_listed_text_is_quoted_where_it_needs_it() {
        let sent = |texts: &[&str]| {
            let list = texts.iter().map(|t| Value::Text(t.to_string())).collect();
            let list = json::to_string(&Value::List(list));
            let shape = format!(
                r#"{{"collection":"t","where":{{"n":{{"not":{{"in":{list}}}}},"s":{{"in":{list}}}}}}}"#
            );
            let of = params(&shape);
            let sent = (of[1].1.strip_prefix("in.")).unwrap().to_string();
            assert_eq!(of[0].1, format!("not.in.{sent}"));
            sent
        };
        // Alone, before another and after one.
        for (text, alone, before, after) in [
            ("Doe, Jane", true, true, true),
            ("f(a,b)", true, true, true),
            (" padded", true, true, true),
            ("padded\u{85}", true, true, true),
            (r#""quoted""#, true, true, true),
            (r"C:\a,b", true, true, true),
            ("(one)", true, true, true),
            ("(one", true, true, false),
            ("one)", true, false, true),
            ("Smith (Jr)", true, false, true),
            ("", true, false, false),
            // A bracket of no pair is read as the text's own by every server.
            ("one (two", false, false, false),
            ("one) two", false, false, false),
            ("\u{feff}x", false, false, false),
            ("plain", false, false, false),
            ("two words", false, false, false),
            (r#"5" pipe"#, false, false, false),
            (r"C:\a", false, false, false),
            ("a.b", false, false, false),
        ] {
            let quotes = format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
            let held = |quoted: bool| if quoted { &quotes } else { text };
            assert_eq!(sent(&[text]), format!("({})", held(alone)));
            assert_eq!(sent(&[text, "x"]), format!("({},x)", held(before)));
            assert_eq!(sent(&["x", text]), format!("(x,{})", held(after)));
        }
        // Between two, brackets that pair are a text's own, and so is one of
        // no pair but where it reads two ways: a later text closes it, or a
        // list seems to end and another to begin.
        for (texts, held) in [
            (&["x", "(one)", "y"][..], "(x,(one),y)"),
            (&["x) a", "b (y", "(z)", "w"], "(x) a,b (y,(z),w)"),
            (&["f(a", "b)", "(z)", "w"], r#"("f(a","b)",(z),w)"#),
            (&["x)", "(z)", "(y", "w"], r#"("x)",(z),"(y",w)"#),
            (&["x", "b) (a", "w"], r#"(x,"b) (a",w)"#),
            (&["x)", "a,b", "(y", "w"], r#"(x),"a,b",(y,w)"#),
        ] {
            assert_eq!(sent(texts), held);
        }
    }

    /// `like` is SQL's pattern and `contains` what `~` is, as in FennecQL. A
    /// pattern goes with the query string's escape before what FennecQL's,
    /// which has none, reads as itself.
    #[test]
    fn a_shapes_like_is_a_pattern_and_contains_a_part() {
        for (op, text, sent) in [
            ("like", "old%", "like.old%"),
            ("like", "50*%", r"like.50\*%"),
            ("like", r"C:\%", r"like.C:\\%"),
            ("contains", r"50*%\", r"contains.50*%\"),
            ("~", "old", "contains.old"),
        ] {
            let text = json::to_string(&Value::Text(text.into()));
            let shape = format!(
                r#"{{"collection":"t","where":{{"a":{{"{op}":{text}}},"b":{{"not":{{"{op}":{text}}}}}}}}}"#
            );
            assert_eq!(
                params(&shape),
                [
                    ("a".to_string(), sent.to_string()),
                    ("b".to_string(), format!("not.{sent}")),
                ],
                "{op} {text}"
            );
        }
    }

    /// What a shape says is read whole or refused in the page's words: a
    /// member or a condition passed over put every row on the device, and a
    /// `select` of nothing rows of null.
    #[test]
    fn a_shape_is_read_whole() {
        let why = |src: &str| match spec(&json::parse_json(src).unwrap()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("{src}"),
        };
        for name in ["were", "Where", "filter", "fields"] {
            assert_eq!(
                why(&format!(r#"{{"collection":"t","{name}":{{"a":1}}}}"#)),
                format!(
                    "query error: a shape takes `collection`, `where`, `select` and `key`, not \
                     `{name}`"
                )
            );
        }
        for (src, says) in [
            (
                r#"{"collection":"t","where":{"a":{}}}"#,
                "empty condition object (field: a)",
            ),
            (
                r#"{"collection":"t","select":[]}"#,
                "a shape's `select` is a list of the fields it takes, one at least",
            ),
        ] {
            assert_eq!(why(src), format!("query error: {says}"));
        }
        let whole = r#"{"collection":"t","where":{},"select":null,"key":null}"#;
        assert!(params(whole).is_empty());
    }

    #[test]
    fn a_server_schema_is_made_as_it_is() {
        let s = json::parse_json(
            r#"{"name":"t","fields":[{"name":"k","type":"text","index":"unique","required":true,"nocase":true},{"name":"n","type":"text","index":null,"required":false,"collate":"tr"},{"name":"e","type":"vector<2>","index":"hnsw(cosine, m=16, ef_search=100)","required":false}]}"#,
        )
        .unwrap();
        let ddl = schema_ddl(&s).unwrap();
        assert_eq!(
            ddl,
            "create collection if not exists t (k text nocase required @hash, n text collate tr, e vector<2> @hnsw(cosine, m=16, ef_search=100))"
        );
        fennec_ql::parse(&ddl).unwrap();
        // The `@text` a field keeps beside its own: both made, the
        // `@unique` a hash as above.
        let s = json::parse_json(
            r#"{"name":"t","fields":[{"name":"email","type":"text","index":"unique","also":"text(k1=1.2, b=0.75)","required":false,"nocase":true}]}"#,
        )
        .unwrap();
        let ddl = schema_ddl(&s).unwrap();
        assert_eq!(
            ddl,
            "create collection if not exists t (email text nocase @hash @text(k1=1.2, b=0.75))"
        );
        let made = fennec_ql::parse_one(&ddl).unwrap();
        let Statement::CreateCollection { schema, .. } = made else {
            panic!("{made:?}");
        };
        let email = schema.field("email").unwrap();
        assert_eq!(email.index, fennec_core::schema::IndexKind::HASH);
        assert!(email.text_index().is_some(), "{email:?}");
        // An index over several fields, a unique one ordered.
        let s = json::parse_json(
            r#"{"name":"t","fields":[{"name":"k","type":"text","index":null},{"name":"at","type":"timestamp","index":null}],"indexes":["sorted(k, at desc)","unique(at, k)"]}"#,
        )
        .unwrap();
        let ddl = schema_ddl(&s).unwrap();
        assert_eq!(
            ddl,
            "create collection if not exists t (k text, at timestamp, @sorted(k, at desc), @sorted(at, k))"
        );
        fennec_ql::parse(&ddl).unwrap();
    }

    /// What `read` makes of a schema of `fields` and `indexes`, and what it
    /// leaves out, in words.
    fn made(fields: &str, indexes: &str) -> (String, Vec<String>) {
        let s = format!(r#"{{"name":"t","fields":[{fields}],"indexes":[{indexes}]}}"#);
        let read = read(&json::parse_json(&s).unwrap()).unwrap();
        let Statement::CreateCollection { schema, .. } = read.create else {
            panic!("{:?}", read.create);
        };
        let text = fennec_core::declared::create(&schema).join("; ");
        (text, read.unread)
    }

    /// A later server's listing is read a piece at a time, each kept that
    /// this library reads: refused whole, it stopped every shape of the
    /// replica for good.
    #[test]
    fn a_later_servers_schema_is_made_of_what_reads() {
        for (ty, more, want, unread) in [
            // Its own release's, and an older one's: nothing left out.
            (
                "text",
                r#","index":"text(k1=0.9, b=4, prefix=2)""#,
                "text @text(k1=0.9, b=1)",
                "",
            ),
            (
                "text",
                r#","index":"unique","required":true"#,
                "text required @hash",
                "",
            ),
            // A type is json, its index kept where one is over json.
            (
                "decimal(12, 2)",
                r#","index":"sorted","required":true"#,
                "json required @sorted",
                "the type `decimal(12, 2)` of `a`, held as json",
            ),
            (
                "richtext",
                r#","index":"text(k1=0.9, b=0.4)","nocase":true"#,
                "json",
                "the type `richtext` of `a`, held as json, the `nocase` of `a`, \
                 the index `text(k1=0.9, b=0.4)` of `a`",
            ),
            // A setting, a flag and a value of one, the rest kept.
            (
                "text",
                r#","index":"unique","also":"text(stem=en, k1=1.2, b=0.75, prefix=6, whole, accents)""#,
                "text @hash @text(k1=1.2, b=0.75, prefix=6, accents)",
                "the setting `stem=en` of `a`'s index, the setting `whole` of `a`'s index",
            ),
            (
                "vector<2>",
                r#","index":"hnsw(l2, m=16, ef_search=100, quant=int4)""#,
                "vector<2> @hnsw(l2, m=16, ef_construction=200, ef_search=100)",
                "the setting `quant=int4` of `a`'s index",
            ),
            // A kind, a metric, and an expiry read in part.
            (
                "text",
                r#","index":"trigram(n=3)""#,
                "text",
                "the index `trigram(n=3)` of `a`",
            ),
            (
                "text",
                r#","index":{"kind":"trigram"}"#,
                "text",
                r#"the index `{"kind":"trigram"}` of `a`"#,
            ),
            (
                "vector<2>",
                r#","index":"hnsw(hamming, m=16)""#,
                "vector<2>",
                "the index `hnsw(hamming, m=16)` of `a`",
            ),
            (
                "timestamp",
                r#","index":"ttl(1h, grace=5m)""#,
                "timestamp @sorted",
                "the index `ttl(1h, grace=5m)` of `a`",
            ),
            (
                "text",
                r#","index":"sorted","collate":"de","nocase":true"#,
                "text collate und nocase @sorted",
                "the collation `de` of `a`",
            ),
            // Filled by the server where it names a default, null none.
            (
                "text",
                r#","index":null,"required":true,"default":"open""#,
                "text",
                "",
            ),
            (
                "text",
                r#","index":null,"required":true,"default":null"#,
                "text required",
                "",
            ),
        ] {
            let (text, left) = made(&format!(r#"{{"name":"a","type":"{ty}"{more}}}"#), "");
            assert_eq!(text, format!("create collection t (a {want})"));
            assert_eq!(left.join(", "), unread, "{ty}{more}");
        }
        // Two read each alone and not together: a second expiry, and an
        // index over the fields of another.
        let fields = r#"{"name":"a","type":"timestamp","index":"ttl(1h)"},{"name":"b","type":"timestamp","index":"ttl(1d)"},{"name":"c","type":"decimal","index":"hash"}"#;
        let (text, unread) = made(
            fields,
            r#""sorted(a, c)","unique(b, a)","sorted(a, c desc)""#,
        );
        assert_eq!(
            text,
            "create collection t (a timestamp @sorted, b timestamp @sorted, c json @hash, \
             @sorted(a, c), @sorted(b, a))"
        );
        assert_eq!(
            unread,
            [
                "the index `ttl(1h)` of `a`",
                "the index `ttl(1d)` of `b`",
                "the type `decimal` of `c`, held as json",
                "the index `sorted(a, c desc)`",
            ]
        );
        // Pieces declared alike are one try, whatever the fields' names; past a
        // thousand that are not, what is left goes as what does not read, and
        // the app is told of the first and of how many more.
        let field = |i: usize, more: &str| {
            format!(r#"{{"name":"f{i}","type":"text","collate":"de"{more}}}"#)
        };
        let alike: Vec<String> = (0..1200).map(|i| field(i, "")).collect();
        let (text, unread) = made(&alike.join(","), "");
        assert!(text.ends_with("f1199 text collate und)"), "{text}");
        assert_eq!(unread.len(), 21);
        assert_eq!(
            unread[19..],
            ["the collation `de` of `f19`", "and 1180 more"]
        );
        let face = |i: usize| {
            format!(
                r#"{{"name":"f{i}","type":"vector<4>","index":"hnsw(l2, m=16, ef_search={}, prune={i})"}}"#,
                i + 1
            )
        };
        let apart: Vec<String> = (0..600).map(face).collect();
        let (text, unread) = made(&apart.join(","), "");
        assert!(text.contains("ef_search=10), f10 "), "{text}");
        assert!(text.contains("ef_search=498), f498 "), "{text}");
        assert!(text.ends_with("ef_search=100))"), "{text}");
        assert_eq!(unread[0], "the setting `prune=0` of `f0`'s index");
        assert_eq!(unread.last().unwrap(), "and 682 more");
        // What no text makes of it is refused, in the parser's words.
        let twice = r#"{"name":"t","fields":[{"name":"a","type":"text"},{"name":"a","type":"x"}]}"#;
        let e = read(&json::parse_json(twice).unwrap()).err().unwrap();
        assert!(e.to_string().contains("duplicate field `a`"), "{e}");
    }
}
