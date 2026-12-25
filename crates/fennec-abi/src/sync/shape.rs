//! A shape -- the rows of one collection a replica keeps -- as a binding
//! hands it over, and what is made of it: the subscription's query string
//! and the local collection's text. `web/fennec.js`'s `normalizeShape`,
//! `shapeParams` and `schemaDDL`, written once for every native binding.

use fennec_core::error::{Error, Result};
use fennec_core::json;
use fennec_core::value::Value;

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

/// `create collection if not exists` text from a schema of `GET
/// /collections`, field order, types, collations and indexes as the server
/// has them: a document is its values in field order, and a replica whose
/// fields drifted would read rows wrong. `@unique` is a plain hash, as on a
/// replica: a batch lands rows' last states one at a time, and a value
/// moved between two collided -- and so is a unique index over several
/// fields an ordered one.
pub fn schema_ddl(schema: &Value) -> Result<String> {
    let name = match member(schema, "name") {
        Some(Value::Text(n)) => ident(n, "collection")?,
        _ => return Err(Error::Query("a schema with no name".into())),
    };
    let mut fields = Vec::new();
    if let Some(Value::List(list)) = member(schema, "fields") {
        for f in list {
            let (Some(Value::Text(n)), Some(Value::Text(ty))) =
                (member(f, "name"), member(f, "type"))
            else {
                return Err(Error::Query(format!(
                    "a field of `{name}` with no name or type"
                )));
            };
            let mut text = format!("{} {ty}", ident(n, "field")?);
            if let Some(Value::Text(c)) = member(f, "collate") {
                text.push_str(&format!(" collate {c}"));
            }
            // The replica's `=` and its indexes compare as the server's.
            if let Some(Value::Bool(true)) = member(f, "nocase") {
                text.push_str(" nocase");
            }
            if let Some(Value::Bool(true)) = member(f, "required") {
                text.push_str(" required");
            }
            if let Some(Value::Text(ix)) = member(f, "index") {
                let ix = if ix == "unique" { "hash" } else { ix };
                if ix != "none" {
                    text.push_str(&format!(" @{ix}"));
                }
            }
            // The `@text` beside its own index: a replica's `match` finds
            // what the server's does.
            if let Some(Value::Text(ix)) = member(f, "also") {
                text.push_str(&format!(" @{ix}"));
            }
            fields.push(text);
        }
    }
    if let Some(Value::List(list)) = member(schema, "indexes") {
        for ix in list {
            let Some(Value::Text(ix)) = Some(ix) else {
                continue;
            };
            match ix.strip_prefix("unique(") {
                Some(keys) => fields.push(format!("@sorted({keys}")),
                None => fields.push(format!("@{ix}")),
            }
        }
    }
    Ok(format!(
        "create collection if not exists {name} ({})",
        fields.join(", ")
    ))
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
        let fennec_core::query::Statement::CreateCollection { schema, .. } = made else {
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
}
