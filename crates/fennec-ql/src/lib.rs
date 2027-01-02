//! # FennecQL
//!
//! fennecdb's query language. Not SQL: vector search (`near`) and document
//! writes (`put`) sit at the core of the language, not bolted on afterwards.
//!
//! ```
//! use fennec_ql::parse_one;
//! let stmt = parse_one(r#"get docs where year >= 2020 near embed [0.1, 0.2] limit 5"#).unwrap();
//! ```

// No unsafe code, in the crate or its tests and examples: forbidden, so nothing allows it.
#![forbid(unsafe_code)]

mod join;
pub mod lexer;
mod lines;
pub mod parser;
pub mod sqltypes;

pub use join::by_item;
pub use lines::{held, to_spare, unnamed, Line};
#[cfg(not(target_arch = "wasm32"))]
pub use parser::{named, parse_one_listing, parse_one_naming, read_listed, Listing};
pub use parser::{
    no_column, parse, parse_exact, parse_facet_list, parse_for, parse_group_list, parse_naming,
    parse_one, parse_one_for, parse_select_list, places, reading, spans, Body, Reading, Refusal,
    Rest, SelectList, MAX_EXPR_DEPTH,
};

/// The grammar's epoch (`fennec_core::named::GRAMMAR_EPOCH`, beside the
/// encoder of the tree whose digest a stored statement is held to): raised
/// by every change that could read a text stored before it as another
/// tree.
#[cfg(feature = "statements")]
pub use fennec_core::named::GRAMMAR_EPOCH;

/// A named statement's text read into its tree, as [`parse_one`] reads
/// it: the tree whose digest its record holds.
#[cfg(feature = "statements")]
pub fn definition(text: &str) -> Result<fennec_core::named::Definition> {
    one_definition(parse_one(text)?)
}

#[cfg(feature = "statements")]
fn one_definition(stmt: Statement) -> Result<fennec_core::named::Definition> {
    match stmt {
        Statement::CreateStatement(d) => Ok(*d),
        _ => Err(fennec_core::error::Error::Query(
            "a named statement's text is its `create statement`".into(),
        )),
    }
}

/// A named statement's stored text read back into the tree it runs as --
/// every list of numbers in it as written, as [`parse_exact`] reads it --
/// and the digest of [`definition`]'s tree, which its record holds: what
/// every definition, open, adoption and replica's apply in a process that
/// [`install`]ed it reads a statement's record with
/// ([`recorded_definition`]), the digest then held to the stored one. Read
/// the quick way, a body's `[0.5, 2]` was a
/// vector's `f32`s, which a list of numbers or a json field it was handed
/// refused at every call, a binding's at every write it woke; read as
/// written, a vector field takes the list's `f32`s and `near` and a filter
/// read it as the vector it was (`value::compared_vector`), and the digest stays
/// the one every definition stored before holds. A text with no `[` reads
/// alike both ways, and is read once.
///
/// A number past a float's range, which every other reading refuses, reads
/// here as it read before it was refused -- `1e400` an infinity, `1e-400`
/// 0, a literal's and pgvector's text of a vector's alike
/// ([`stored_float`]) -- so a definition stored then reads to the tree its
/// digest was taken of, under the grammar epoch it was stored with, rather
/// than being marked broken; a new one holding one is refused at its
/// `create statement`. So does a clause, an option or a field written twice,
/// whose last stood ([`stored`]).
#[cfg(feature = "statements")]
pub fn stored_definition(text: &str) -> Result<(u64, fennec_core::named::Definition)> {
    read_back(text, true)
}

/// A record's `text` by the reading its `digest` is of: as a definition
/// stored before 1.0's last look at the language reads
/// ([`stored_definition`]), or, where that is another tree, as one defined
/// since does. The two part where a text says something else now -- JSON's
/// `\u00e9`, a `get`'s `order by 1`, a key of `order` named as a column of
/// the list, `order by 1` of one that renames a field, a subquery's
/// `distinct` beside a page
/// -- and one reading for both marked every definition made with one broken
/// as it was made, its calls refused and, bound, its collection's writes. A
/// record of neither is what it was, broken in the first reading's words.
#[cfg(feature = "statements")]
pub fn recorded_definition(
    text: &str,
    digest: u64,
) -> Result<(u64, fennec_core::named::Definition)> {
    let held = |r: &Result<(u64, fennec_core::named::Definition)>| matches!(r, Ok((read, _)) if *read == digest);
    let before = read_back(text, true);
    if held(&before) {
        return before;
    }
    let since = read_back(text, false);
    match held(&since) {
        true => since,
        false => before,
    }
}

/// The one statement of `text`, a collection's `create` made of a server's
/// listing: read as it reads in a definition stored before ([`stored`]),
/// since an older server lists settings no text may write now -- an
/// `@text`'s `b` past 1 -- and a replica is upgraded before its primary. The
/// schema holds them as they act (`TextIndexSpec::resolved`). The page's
/// replica, whose module has no such reading, writes them so
/// (`web/fennec.js`, `settled`).
#[cfg(feature = "statements")]
pub fn parse_listed(text: &str) -> Result<Statement> {
    let _reading = ReadAs::stored(true);
    parse_one(text)
}

/// A policy's rule as the `get` it is read as, `$1` and on the claims of the
/// caller's token it names: read the quick way, and answered as written
/// ([`parse_exact`]). A claim is told from a request's own parameter where SQL's
/// order would take a double-quoted text beside it for a column
/// (`Parser::alongside`): `id in (select note from shares where $jwt.role =
/// "admin")` is that text's.
#[cfg(feature = "statements")]
pub fn parse_claims(text: &str) -> Result<Vec<Statement>> {
    let _claims = ReadAs::begin(&CLAIMS, true);
    parse_one(text)?;
    parse_exact(text)
}

/// How this thread reads its texts while it is held: as a stored definition's
/// or afresh ([`stored`]), their parameters a token's claims or a request's
/// ([`claims`]). What it was is set back as it is let go, a panic's unwinding
/// too: a text read afresh after it is refused again, and one it was read
/// inside of reads on as it did.
#[cfg(feature = "statements")]
struct ReadAs(&'static std::thread::LocalKey<std::cell::Cell<bool>>, bool);

#[cfg(feature = "statements")]
impl ReadAs {
    fn begin(of: &'static std::thread::LocalKey<std::cell::Cell<bool>>, is: bool) -> ReadAs {
        ReadAs(of, of.with(|was| was.replace(is)))
    }

    fn stored(before: bool) -> ReadAs {
        ReadAs::begin(&STORED, before)
    }
}

#[cfg(feature = "statements")]
impl Drop for ReadAs {
    fn drop(&mut self) {
        self.0.with(|is| is.set(self.1));
    }
}

/// `text` read as [`stored_definition`] reads it, or, not `before`, as a
/// text is read afresh.
#[cfg(feature = "statements")]
fn read_back(text: &str, before: bool) -> Result<(u64, fennec_core::named::Definition)> {
    let _reading = ReadAs::stored(before);
    // The database's own text, read again at an open, an adoption or a
    // definition: never charged to a request it is read inside of, so no
    // read refuses what a write took (`fennec_core::engine::Values`).
    #[cfg(not(target_arch = "wasm32"))]
    let _own = fennec_core::engine::Values::unbounded();
    let quick = definition(text)?;
    let digest = quick.digest()?;
    if !text.contains('[') {
        return Ok((digest, quick));
    }
    let mut read = parse_exact(text)?;
    match read.len() {
        1 => Ok((digest, one_definition(read.remove(0))?)),
        _ => Ok((digest, quick)),
    }
}

#[cfg(feature = "statements")]
thread_local! {
    /// Whether this thread is reading a stored definition's text
    /// ([`stored_definition`]), which reads a number past a float's range as
    /// it read before one was refused ([`stored_float`]).
    pub(crate) static STORED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether this thread is reading a policy's rule ([`parse_claims`]).
    static CLAIMS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the parameters of the text being read are a token's claims
/// ([`parse_claims`]).
#[cfg(feature = "statements")]
pub(crate) fn claims() -> bool {
    CLAIMS.with(std::cell::Cell::get)
}

/// `n` steps of a walk beside the parse: back over the text, a list's names,
/// an operand's tree. A text's items each asked for one of its own, and
/// 512 KB of them was up to 43 s: the tests hold the steps to the text's
/// length, and a build counts nothing.
#[inline(always)]
pub(crate) fn walked(n: usize) {
    #[cfg(test)]
    WALKED.with(|w| w.set(w.get() + n));
    let _ = n;
}

#[cfg(test)]
thread_local! {
    pub(crate) static WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether a stored definition's text is being read ([`stored_definition`]):
/// it reads as it was defined, a word written twice in it too, whose last
/// stood before a second was refused (`parser::Parser::twice`).
pub(crate) fn stored() -> bool {
    #[cfg(feature = "statements")]
    return STORED.with(std::cell::Cell::get);
    #[cfg(not(feature = "statements"))]
    false
}

/// The number `text` past a float's range (`why`) as a stored definition's
/// text reads it: as it read before one was refused, `1e400` an infinity
/// and `1e-400` 0, each with its sign; `None` in a text read afresh, which
/// refuses it, and for a text that is no number. Every reader of a number
/// in FennecQL's text asks it -- a literal's token (`lexer::float_token`)
/// and pgvector's text of a vector (`parser::pgvector_text`) -- or a
/// definition stored before holding one is read as no tree, and marked
/// broken at the open. `near`'s text of a vector and a sparse vector's
/// stay texts in the tree, their digest the text's either way, and are read
/// as a call runs them, which refuses such a number then in the range's
/// words (`near_vector`, `sparse::parse`).
#[inline]
pub(crate) fn stored_float(text: &str, why: fennec_core::num::Unread) -> Option<f64> {
    if stored() {
        use fennec_core::num::Unread;
        let neg = text.starts_with('-');
        return match why {
            Unread::TooLarge if neg => Some(f64::NEG_INFINITY),
            Unread::TooLarge => Some(f64::INFINITY),
            Unread::TooSmall if neg => Some(-0.0),
            Unread::TooSmall => Some(0.0),
            Unread::Malformed => None,
        };
    }
    let _ = (text, why);
    None
}

/// Installs [`recorded_definition`] as the process's reader of stored named
/// statements (`fennec_core::named::read_with`): a server's, the shell's
/// and the native library's first call. Without named statements it does
/// nothing, so every binary calls it alike.
pub fn install() {
    #[cfg(feature = "statements")]
    fennec_core::named::read_with(recorded_definition);
}

use fennec_core::error::Result;
use fennec_core::query::Statement;
use fennec_core::schema::{Field, Schema};
use fennec_core::value::DataType;

/// A second index on a field or a path that cannot stand beside its first
/// (`Field::add_index`), as a description refuses it.
const TWO_INDEXES: &str =
    "has two indexes: a field keeps one, and a text field @text beside a @hash, @unique or @sorted";

/// A schema written as FennecQL -- a `schema.fennecql` file: `create
/// collection` statements, and `create index` over their fields and the
/// paths into their json fields -- as the collections it declares, what a
/// description's `fennecql` holds (`fennec_core::declared`). The language
/// every SDK already speaks, so each manages its schema with this text and
/// no builder of its own; and what the browser module reads a schema in,
/// since it carries the parser and not the reader of a description's JSON
/// collections.
pub fn schema_text(src: &str) -> Result<Vec<Schema>> {
    schema_read(
        src,
        #[cfg(feature = "statements")]
        &mut Vec::new(),
        #[cfg(feature = "statements")]
        NONE_HELD,
    )
}

/// Whether the database a description is read for holds the named statement of
/// a name under a digest: [`schema_held`]'s and [`bound_held`]'s.
#[cfg(feature = "statements")]
pub type Held<'a> = &'a dyn Fn(&str, u64) -> bool;

/// No database's: every text of a description is read afresh.
#[cfg(feature = "statements")]
pub const NONE_HELD: Held<'static> = &|_, _| false;

/// `text` as the definition a database holds, where it holds that very one: a
/// text refused now stays, where it was defined before, the statement it was
/// ([`stored_definition`]). The server's own `GET /_schema` and the schema an
/// app has declared since then both say it, and sent back they were refused
/// whole. Held under its digest, it is planned as nothing to do; a text no
/// database holds would be defined anew, and is refused.
#[cfg(feature = "statements")]
fn held_definition(text: &str, held: Held) -> Option<fennec_core::named::Definition> {
    let _reading = ReadAs::stored(true);
    let def = definition(text).ok()?;
    let digest = def.digest().ok()?;
    held(&def.name, digest).then_some(def)
}

/// A schema text's collections and the named statements it declares after
/// them, read as [`schema_into`] reads them, in the order written: what
/// `fennec types` writes each statement's arguments and answer from.
/// [`schema_text`] answers the collections alone, as it did before
/// statements were declared.
#[cfg(feature = "statements")]
pub fn schema_statements(src: &str) -> Result<(Vec<Schema>, Vec<fennec_core::named::Definition>)> {
    let mut statements = Vec::new();
    let schemas = schema_read(src, &mut statements, NONE_HELD)?;
    Ok((schemas, statements))
}

/// A description's FennecQL text, `text`, read into its collections and,
/// with named statements, the `create statement`s it holds after the
/// collections each names: what `declared::plan_statements` plans.
pub fn schema_into(d: &mut fennec_core::declared::Declared, text: &str) -> Result<()> {
    d.collections = schema_read(
        text,
        #[cfg(feature = "statements")]
        &mut d.statements,
        #[cfg(feature = "statements")]
        NONE_HELD,
    )?;
    Ok(())
}

/// [`schema_into`], a definition refused now taken where the description's
/// database holds it (`held_definition`).
#[cfg(feature = "statements")]
pub fn schema_held(d: &mut fennec_core::declared::Declared, text: &str, held: Held) -> Result<()> {
    d.collections = schema_read(text, &mut d.statements, held)?;
    Ok(())
}

/// A description's bindings listed beside the collections they bind
/// (`Declared::bound`, the JSON `GET /_schema` answers the server's token),
/// read into its statements as [`schema_into`] reads a `create statement`
/// after the collections: each text one bound definition, of the name it
/// is listed by and bound to the collection it is listed beside, and to
/// the events listed beside it where they are -- the text's are the
/// binding's, so a description claiming others is refused, never taken --
/// held to the collections declared. And its scheduled statements listed
/// after the collections (`Declared::scheduled`) alike: each text one
/// scheduled definition of the name it is listed by, run at the schedule
/// it is listed with where it is -- as the text writes it, the clause
/// `GET /_schema` lists, so a description claiming another is refused.
/// And its webhook consumers (`Declared::hooked`) alike, each held to the
/// hook it is listed with where it is.
/// One listed `broken` (`Declared::broken`) is held to no dependency: the
/// server describes what it holds, a statement whose collection or field
/// the schema lost among it, and its description plans nothing for it. A
/// build without named statements refuses a description listing one, as
/// it refuses one written in FennecQL.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
pub fn bound_into(d: &mut fennec_core::declared::Declared) -> Result<()> {
    #[cfg(feature = "statements")]
    return bound_held(d, NONE_HELD);
    #[cfg(not(feature = "statements"))]
    match (d.bound.first().map(|b| &b.1))
        .or(d.scheduled.first().map(|s| &s.0))
        .or(d.hooked.first().map(|s| &s.0))
    {
        Some(name) => Err(fennec_core::declared::bad(
            name,
            "is a named statement, which this build does not read",
        )),
        None => Ok(()),
    }
}

/// [`bound_into`], a definition refused now taken where the description's
/// database holds it (`held_definition`).
#[cfg(feature = "statements")]
pub fn bound_held(d: &mut fennec_core::declared::Declared, held: Held) -> Result<()> {
    use fennec_core::declared::bad;
    for (collection, name, events, text) in std::mem::take(&mut d.bound) {
        {
            let def = declared_def(&name, &text, held)?;
            let binds = def.after.as_ref().map(|b| b.collection.as_str());
            if def.name != name || binds != Some(collection.as_str()) {
                return Err(bad(
                    &name,
                    &fennec_core::declared::cat(&[
                        "is listed beside `",
                        &collection,
                        "` with the text of another statement than one bound to it",
                    ]),
                ));
            }
            let binds = def.after.as_ref().map_or(0, |b| b.events);
            if let Some(listed) = events {
                use fennec_core::named::Binding;
                if Binding::events_read(&listed) != Some(binds) {
                    return Err(bad(
                        &name,
                        &fennec_core::declared::cat(&[
                            "is listed with the events `",
                            &listed,
                            "`, and its text binds `",
                            &Binding::events_named(binds),
                            "`",
                        ]),
                    ));
                }
            }
            held_to(d, def)?;
        }
    }
    for (name, schedule, text) in std::mem::take(&mut d.scheduled) {
        let def = declared_def(&name, &text, held)?;
        if def.name != name || def.schedule.is_none() {
            return Err(bad(
                &name,
                "is listed among the schedules with the text of another statement than a \
                 scheduled one of its name",
            ));
        }
        let written = fennec_core::named::schedule_text(&text);
        if let Some(listed) = schedule.filter(|l| Some(l.trim()) != written) {
            return Err(bad(
                &name,
                &fennec_core::declared::cat(&[
                    "is listed with the schedule `",
                    &listed,
                    "`, and its text runs `",
                    written.unwrap_or_default(),
                    "`",
                ]),
            ));
        }
        held_to(d, def)?;
    }
    for (name, hook, text) in std::mem::take(&mut d.hooked) {
        let def = declared_def(&name, &text, held)?;
        let takes = def.hook.as_ref().map(|h| h.name.clone());
        if def.name != name || takes.is_none() {
            return Err(bad(
                &name,
                "is listed among the hooks with the text of another statement than a webhook \
                 consumer of its name",
            ));
        }
        if let Some(listed) = hook.filter(|l| Some(l) != takes.as_ref()) {
            return Err(bad(
                &name,
                &fennec_core::declared::cat(&[
                    "is listed with the hook `",
                    &listed,
                    "`, and its text takes `",
                    takes.as_deref().unwrap_or_default(),
                    "`'s events",
                ]),
            ));
        }
        held_to(d, def)?;
    }
    Ok(())
}

/// A listed text read as the one definition it must be, or as the one the
/// database holds ([`held_definition`]).
#[cfg(feature = "statements")]
fn declared_def(name: &str, text: &str, held: Held) -> Result<fennec_core::named::Definition> {
    use fennec_core::declared::{bad, cat};
    let mut read = match parse(text) {
        Ok(read) => read,
        // Its name goes with the reason: a description lists many.
        Err(e) => {
            return held_definition(text, held)
                .ok_or_else(|| bad(name, &cat(&["does not read: ", &e.to_string()])))
        }
    };
    match (read.len(), read.pop()) {
        (1, Some(Statement::CreateStatement(def))) => Ok(*def),
        _ => Err(bad(
            name,
            "is listed with a text that is not its definition",
        )),
    }
}

/// `def` among `d`'s statements: declared once, naming only what `d`
/// declares -- unless listed broken, which names what it lost.
#[cfg(feature = "statements")]
fn held_to(
    d: &mut fennec_core::declared::Declared,
    def: fennec_core::named::Definition,
) -> Result<()> {
    use fennec_core::declared::bad;
    if d.statements.iter().any(|s| s.name == def.name) {
        return Err(bad(&def.name, "is declared twice"));
    }
    let collections = &d.collections;
    if !d.broken.contains(&def.name) {
        if let Err(e) = def.depends(&|c| collections.iter().find(|s| s.name == c)) {
            let why = fennec_core::declared::cat(&["names what is not declared: ", &e.to_string()]);
            return Err(bad(&def.name, &why));
        }
    }
    d.statements.push(def);
    Ok(())
}

/// The statements of `src`, a schema's text refused afresh with `why`, where
/// what is refused is what the database holds ([`held_definition`]): each such
/// definition last, after every collection, and the rest read with blanks in
/// their place, so that what else is refused is told where it stands.
#[cfg(feature = "statements")]
fn read_apart(src: &str, held: Held, why: fennec_core::error::Error) -> Result<Vec<Statement>> {
    let read = {
        let _reading = ReadAs::stored(true);
        reading(src)
    };
    let last = match read.rest {
        Rest::Last(at, _) => Some((at, src.len())),
        _ => None,
    };
    let (mut rest, mut done) = (String::new(), 0);
    let mut found = Vec::new();
    for (from, to) in read.whole.into_iter().chain(last) {
        let text = src.get(from..to).unwrap_or_default();
        if parse(text).is_ok() {
            continue;
        }
        if let Some(def) = held_definition(text, held) {
            rest.push_str(src.get(done..from).unwrap_or_default());
            rest.extend(text.chars().map(|_| ' '));
            done = to;
            found.push(Statement::CreateStatement(Box::new(def)));
        }
    }
    if found.is_empty() {
        return Err(why);
    }
    rest.push_str(src.get(done..).unwrap_or_default());
    let mut read = parse(&rest)?;
    read.append(&mut found);
    Ok(read)
}

fn schema_read(
    src: &str,
    #[cfg(feature = "statements")] statements: &mut Vec<fennec_core::named::Definition>,
    #[cfg(feature = "statements")] held: Held,
) -> Result<Vec<Schema>> {
    // The description's own refusals and words (`declared::bad`): one place
    // for both forms, and fewer texts in the browser module.
    use fennec_core::declared::{bad, cat};
    let mut out: Vec<Schema> = Vec::new();
    #[cfg(feature = "statements")]
    let read = parse(src).or_else(|why| read_apart(src, held, why))?;
    #[cfg(not(feature = "statements"))]
    let read = parse(src)?;
    for s in read {
        match s {
            // After the collections it names, which it is checked against
            // as a definition is against a database's.
            #[cfg(feature = "statements")]
            Statement::CreateStatement(def) => {
                if statements.iter().any(|s| s.name == def.name) {
                    return Err(bad(&def.name, "is declared twice"));
                }
                if let Err(e) = def.depends(&|c| out.iter().find(|s| s.name == c)) {
                    let why = cat(&["names what is not declared before it: ", &e.to_string()]);
                    return Err(bad(&def.name, &why));
                }
                statements.push(*def);
            }
            Statement::CreateCollection { schema, .. } => {
                if out.iter().any(|o| o.name == schema.name) {
                    return Err(bad(&schema.name, "is declared twice"));
                }
                out.push(schema);
            }
            Statement::CreateIndex {
                collection,
                field,
                kind,
                ..
            } => {
                let at = cat(&[&collection, ".", &field]);
                let Some(s) = out.iter_mut().find(|s| s.name == collection) else {
                    return Err(bad(&at, "is indexed before its collection is declared"));
                };
                let path = s.path_of(&field)?.is_some();
                let f = match path {
                    true => s.path(&field),
                    false => s.field(&field),
                };
                match f {
                    None if !path => return Err(bad(&at, "is indexed and not declared")),
                    Some(_) if path => return Err(bad(&at, TWO_INDEXES)),
                    _ => {}
                }
                match path {
                    true => {
                        kind.check(&field, &DataType::Json)?;
                        s.add_path(Field::new(field, DataType::Json).indexed(kind));
                    }
                    // A field's own, or `@text` beside it, as `create
                    // collection` takes the two.
                    false => {
                        let pos = s.field_pos(&field).unwrap_or_default();
                        kind.check(&field, &s.fields[pos].ty)?;
                        if s.fields[pos].add_index(kind).is_err() {
                            return Err(bad(&at, TWO_INDEXES));
                        }
                    }
                }
            }
            // An index over several fields, made after its collection.
            Statement::CreateComposite {
                collection, index, ..
            } => {
                let Some(s) = out.iter_mut().find(|s| s.name == collection) else {
                    return Err(bad(&collection, "is indexed before it is declared"));
                };
                s.add_composite(index)?;
            }
            _ => {
                return Err(bad(
                    "a schema",
                    "is `create collection` and `create index` statements",
                ))
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennec_core::query::*;
    use fennec_core::schema::{IndexKind, Metric};
    use fennec_core::value::{DataType, Value};

    #[test]
    fn create_with_vector_index() {
        let s = parse_one(
            "create collection docs (
               title text,
               tags [text],
               year int @hash,
               embed vector<384> @hnsw(cosine, m=32, ef_search=100)
             )",
        )
        .unwrap();
        let Statement::CreateCollection { schema, .. } = s else {
            panic!()
        };
        assert_eq!(schema.fields.len(), 4);
        assert_eq!(
            schema.field("embed").unwrap().ty,
            DataType::Vector(384, fennec_core::value::VecPrec::F32)
        );
        assert_eq!(
            schema.field("tags").unwrap().ty,
            DataType::List(Box::new(DataType::Text))
        );
        assert_eq!(schema.field("year").unwrap().index, IndexKind::HASH);
        let IndexKind::Vector(spec) = schema.field("embed").unwrap().index else {
            panic!()
        };
        assert_eq!(spec.metric, Metric::Cosine);
        assert_eq!(spec.m, 32);
        assert_eq!(spec.ef_search, 100);
    }

    #[test]
    fn unique_is_a_field_index_and_a_create_index() {
        let s =
            parse_one("create collection u (email text @unique, n int required @hash)").unwrap();
        let Statement::CreateCollection { schema, .. } = s else {
            panic!()
        };
        assert_eq!(schema.field("email").unwrap().index, IndexKind::UNIQUE);
        assert_eq!(schema.field("n").unwrap().index, IndexKind::HASH);
        let Statement::CreateIndex { kind, .. } =
            parse_one("create index on u (email) @UNIQUE").unwrap()
        else {
            panic!()
        };
        assert!(kind.is_unique());
    }

    #[test]
    fn alter_adds_drops_and_renames() {
        use fennec_core::query::Alter;
        let alter = |q: &str| match parse_one(q).unwrap() {
            Statement::AlterCollection { collection, change } => (collection, change),
            s => panic!("{s:?}"),
        };
        let (c, change) = alter("alter collection orders add field note text @hash");
        assert_eq!(c, "orders");
        let Alter::AddField(f) = change else { panic!() };
        assert_eq!((f.name.as_str(), f.index), ("note", IndexKind::HASH));
        assert_eq!(
            alter("ALTER COLLECTION orders ADD n int").1,
            Alter::AddField(fennec_core::schema::Field::new("n", DataType::Int))
        );
        assert_eq!(
            alter("alter collection orders drop field note").1,
            Alter::DropField("note".into())
        );
        assert_eq!(
            alter("alter collection orders rename field total to amount").1,
            Alter::RenameField("total".into(), "amount".into())
        );
        assert!(parse_one("alter collection orders rename total amount").is_err());
        assert!(parse_one("alter table orders add field x int").is_err());
    }

    /// An index over several fields, as a line of `create collection` and
    /// as `create index`, written out as FennecQL and as a description and
    /// read back as the same schema; and the plan that brings a database to
    /// a declaration of one.
    #[test]
    fn an_index_over_several_fields_reads_back_and_plans() {
        use fennec_core::declared::{self, Mode};
        use fennec_core::schema::Composite;
        let stmt = parse_one(
            "create collection posts (owner text, at timestamp, slug text, meta json, \
             @sorted(owner, at desc), @unique(owner, slug))",
        )
        .unwrap();
        let Statement::CreateCollection { schema, .. } = stmt else {
            panic!()
        };
        assert_eq!(
            schema.composites,
            vec![
                Composite {
                    keys: vec![("owner".into(), false), ("at".into(), true)],
                    unique: false
                },
                Composite {
                    keys: vec![("owner".into(), false), ("slug".into(), false)],
                    unique: true
                },
            ]
        );
        let text = declared::fennecql(&[&schema]);
        assert!(
            text.contains("@sorted(owner, at desc), @unique(owner, slug))"),
            "{text}"
        );
        assert_eq!(schema_text(&text).unwrap(), vec![schema.clone()]);
        let described = declared::describe(&[&schema]);
        assert!(
            described.contains(
                r#""indexes":[{"kind":"sorted","keys":[{"field":"owner"},{"field":"at","desc":true}]}"#
            ),
            "{described}"
        );
        assert_eq!(
            declared::parse(&described).unwrap().collections,
            vec![schema.clone()]
        );
        // In the binary schema too.
        let encoded = schema.encode();
        assert_eq!(Schema::decode(&encoded, &mut 0).unwrap(), schema);
        // Made by `create index` after its collection, in a schema text.
        let later = schema_text(
            "create collection posts (owner text, at timestamp, slug text, meta json)\n\
             create index on posts (owner, at desc) @sorted\n\
             create index on posts (owner, slug) @unique",
        )
        .unwrap();
        assert_eq!(later, vec![schema.clone()]);

        // Against a database with none: made. With other directions, and
        // with one the code lacks: refused, the fix a migration dropping it.
        let plain =
            parse_one("create collection posts (owner text, at timestamp, slug text, meta json)")
                .unwrap();
        let Statement::CreateCollection { schema: bare, .. } = plain else {
            panic!()
        };
        let p = declared::plan(&[&bare], std::slice::from_ref(&schema), Mode::Apply);
        assert_eq!(
            p.statements,
            vec![
                "create index on posts (owner, at desc) @sorted",
                "create index on posts (owner, slug) @unique"
            ]
        );
        assert!(p.refusals.is_empty());
        let mut other = schema.clone();
        other.composites[0].keys[1].1 = false;
        other.composites.push(Composite {
            keys: vec![("slug".into(), false), ("at".into(), false)],
            unique: false,
        });
        let p = declared::plan(&[&other], std::slice::from_ref(&schema), Mode::Apply);
        let kinds: Vec<_> = p.refusals.iter().map(|r| (r.kind, r.fix.clone())).collect();
        assert_eq!(
            kinds,
            vec![
                (
                    "index_changed",
                    "the migration `drop index on posts (owner, at)`, after which the plan makes \
                     the one declared"
                        .to_string()
                ),
                (
                    "index_removed",
                    "the migration `drop index on posts (slug, at)`".to_string()
                ),
            ]
        );
        // Following, the database's own extra one is its owner's; a missing
        // one is refused.
        let p = declared::plan(&[&other], std::slice::from_ref(&schema), Mode::Follow);
        assert_eq!(p.refusals.len(), 1, "{:?}", p.refusals);
        let p = declared::plan(&[&bare], std::slice::from_ref(&schema), Mode::Follow);
        assert_eq!(p.refusals[0].kind, "index_missing");
        assert!(p.statements.is_empty());

        let Statement::DropComposite { keys, .. } =
            parse_one("drop index if exists on posts (owner, at)").unwrap()
        else {
            panic!()
        };
        assert_eq!(keys, ["owner", "at"]);
    }

    /// A point field and its index, written out and read back as the same
    /// schema.
    #[test]
    fn a_point_field_takes_geo() {
        let stmt = parse_one("create collection p (name text, loc geo @geo)").unwrap();
        let Statement::CreateCollection { schema, .. } = stmt else {
            panic!()
        };
        assert_eq!(schema.fields[1].ty, DataType::Geo);
        assert_eq!(schema.fields[1].index, IndexKind::Geo);
        let text = fennec_core::declared::fennecql(&[&schema]);
        assert!(text.contains("loc geo @geo"), "{text}");
        assert_eq!(schema_text(&text).unwrap(), vec![schema]);
        let Statement::CreateIndex { kind, .. } =
            parse_one("create index on p (loc) @geo").unwrap()
        else {
            panic!()
        };
        assert_eq!(kind, IndexKind::Geo);
        assert!(parse_one("create collection p (loc geo @hash)").is_err());
        assert!(parse_one("create collection p (n int @geo)").is_err());
        // The functions are calls, and `near` takes a point as it takes a
        // vector.
        let Statement::Select(s) =
            parse_one("get p where distance(loc, $1) <= 500 near loc $1 limit 10").unwrap()
        else {
            panic!()
        };
        assert_eq!(s.near.unwrap().field, "loc");
        assert!(matches!(s.filter, Some(Expr::Cmp(CmpOp::Le, ..))));
    }

    #[test]
    fn put_batch() {
        let s = parse_one(r#"put docs [ {title: "a"}, {title: "b", embed: [0.1, 0.2]} ]"#).unwrap();
        let Statement::Put { docs, .. } = s else {
            panic!()
        };
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[1][1].1, Expr::Lit(Value::Vector(vec![0.1, 0.2])));
    }

    #[test]
    fn select_full() {
        let s = parse_one(
            r#"get docs select id, title
                 where year >= 2020 and (tags has "ai" or title ~ "rust")
                 near embed $1 ef 128
                 limit 10 offset 5"#,
        )
        .unwrap();
        let Statement::Select(sel) = s else { panic!() };
        assert_eq!(sel.project, Some(vec!["id".into(), "title".into()]));
        assert_eq!(sel.limit, Some(Count::N(10)));
        assert_eq!(sel.offset, Count::N(5));
        let near = sel.near.unwrap();
        assert_eq!(near.field, "embed");
        assert_eq!(near.ef, Some(128));
        assert_eq!(near.vector, Expr::Param(0));
        assert!(sel.filter.is_some());
    }

    /// The parameter count in the `Describe` response comes from here; since
    /// `$n` is stored zero-based, it was once reported one too low. The
    /// text's own count, off its tokens, is the tree's.
    #[test]
    fn param_count_is_highest_dollar_number() {
        let n = |q: &str| {
            let (stmts, named) = parse_naming(q).unwrap();
            let walked = stmts.iter().map(Statement::max_param).max();
            assert_eq!(walked, Some(named.highest as usize), "{q}");
            named.highest
        };
        assert_eq!(n("get t select a"), 0);
        assert_eq!(n("get t where y >= $1"), 1);
        assert_eq!(n("get t where y >= $1 and a ~ $2"), 2);
        // Out-of-order use: the largest one decides.
        assert_eq!(n("get t where a = $3 and b = $1"), 3);
        assert_eq!(n("get t near e $1 limit 3"), 1);
        assert_eq!(n("get t where y >= $2 near e $1"), 2);
        assert_eq!(n("put t {a: $1, b: $2}"), 2);
        assert_eq!(n("set t {a: $1} where b = $2"), 2);
        assert_eq!(n("del t where a = $1"), 1);
        assert_eq!(n("get t where a in [$1, $2, $3]"), 3);
        // A `lookup`'s own `where` is part of the same statement, so its
        // parameters have to be counted too: `Describe` answers with this
        // number before the query runs, and a client that is told there are
        // none will not send any.
        assert_eq!(n("get t lookup c on k where s >= $1"), 1);
        assert_eq!(n("get t where y >= $1 lookup c on k where s >= $2"), 2);
        assert_eq!(n("get t where cosine(e, $1) > 0.5"), 1);
        assert_eq!(n("collections"), 0);
        // A count's parameter is one of the statement's, wherever it is.
        assert_eq!(n("get t where a = $1 limit $2 offset $3"), 3);
        assert_eq!(n("get t limit $2"), 2);
        assert_eq!(n("get t facet b top $4"), 4);
        assert_eq!(n("get t lookup c on k limit $1 offset $5"), 5);
        assert_eq!(n("get t lookup c on k lookup d on j limit $6"), 6);
        assert_eq!(n("set t {a: 1} order a limit $3"), 3);
        assert_eq!(n("del t where a = $1 order a limit $2"), 2);
        assert_eq!(n("get t where a in (get u select b limit $7)"), 7);
        assert_eq!(n("put t $1 if absent; set t {a: $3}; get t limit $2"), 3);
        // A text in quotes is one, and a comment none.
        assert_eq!(n("get t where a = '$1' -- as $2"), 0);
    }

    /// A text's places are counted one by one from `$1` on: counted by the
    /// highest alone, one it leaves out was hidden by the next.
    #[test]
    fn a_place_a_text_leaves_out_is_counted() {
        for (q, run, highest) in [
            ("get t", 0, 0),
            ("get t where a = $1 and b = $1", 1, 1),
            ("del t where s != '$1' and a > $2", 0, 2),
            (r#"get t where s = "a\"$7" or a = $1 -- $2"#, 1, 1),
            ("insert t {a: $1, b: $3}", 1, 3),
            // In any order, and one named twice.
            ("get t where a = $3 and b = $1 and c = $2", 3, 3),
            ("get t where a = $4 and b = $2 and c = $2 and d = $1", 2, 4),
            ("get t where a = $5 and b = $4 and c = $2 and d = $1", 2, 5),
            // Between them, a text's statements name its list.
            (
                "set t {a: $1} where b = $3; set t {a: $1} where b = $2",
                3,
                3,
            ),
            ("get t where a = $32 and b = $1 and c = $33", 1, 33),
            // One no list holds asks no room of its own.
            ("get t where a = $1 and b = $4294967297", 1, u32::MAX),
        ] {
            let (stmts, named) = parse_naming(q).unwrap();
            assert_eq!((named.run, named.highest), (run, highest), "{q}");
            // Which of the first 32, as its tokens say.
            let first = (places(q, &stmts).unwrap().iter())
                .filter(|i| **i < 32)
                .fold(0, |first, i| first | 1u32 << i);
            assert_eq!(named.first, first, "{q}");
        }
    }

    /// `limit`, `offset` and a facet's `top` take a parameter wherever they
    /// take a number, and the number written is held to what a parameter's
    /// value is held to, in the same words.
    #[test]
    fn counts_take_a_parameter() {
        let sel = |q: &str| match parse_one(q).unwrap() {
            Statement::Select(s) => s,
            other => panic!("{other:?}"),
        };
        let s = sel("get t where a = $1 limit $2 offset $3 facet b top $4");
        assert_eq!(s.limit, Some(Count::Param(1)));
        assert_eq!(s.offset, Count::Param(2));
        assert_eq!(s.facets[0].top, Some(Count::Param(3)));
        let s = sel("get t near e $1 limit $2");
        assert_eq!(s.limit, Some(Count::Param(1)));
        let s = sel("get t lookup c on k limit $1 offset $2 lookup d on j limit $3");
        let l = s.lookup.unwrap();
        assert_eq!(
            (l.limit, l.offset),
            (Some(Count::Param(0)), Count::Param(1))
        );
        assert_eq!(l.next.unwrap().limit, Some(Count::Param(2)));
        let Statement::Update { pick, .. } = parse_one("set t {a: 1} order a limit $1").unwrap()
        else {
            panic!()
        };
        assert_eq!(pick.unwrap().limit, Some(Count::Param(0)));
        let Statement::Delete { pick, .. } = parse_one("del t limit $2").unwrap() else {
            panic!()
        };
        assert_eq!(pick.unwrap().limit, Some(Count::Param(1)));
        // A float with no fraction is the number it is, as a parameter's.
        assert_eq!(sel("get t limit 20.0").limit, Some(Count::N(20)));
        // `offset $1` is an offset whatever it is handed, so `count` refuses
        // it, as it refuses `offset 5`; an aggregate without `group` picks
        // the rows it folds with it, as with `limit 5`.
        assert!(parse_one("get t offset $1 count").is_err());
        let s = sel("get t select count(*) limit $1 offset $2");
        assert_eq!(
            (s.limit, s.offset),
            (Some(Count::Param(0)), Count::Param(1))
        );
        let refused = |q: &str| parse_one(q).unwrap_err().to_string();
        for (q, says) in [
            (
                "get t limit -1",
                "`limit` takes a whole number from 0, not -1",
            ),
            (
                "get t offset 2.5",
                "`offset` takes a whole number from 0, not 2.5",
            ),
            (
                "get t limit \"ten\"",
                "`limit` takes a whole number from 0, not \"ten\"",
            ),
            (
                "get t limit x",
                "`limit` takes a whole number from 0, or a parameter",
            ),
            (
                "get t facet b top -2",
                "`top` takes a whole number from 0, not -2",
            ),
            (
                "get t lookup c on k offset -1",
                "`offset` takes a whole number from 0, not -1",
            ),
            (
                "del t order a limit 1.5",
                "`limit` takes a whole number from 0, not 1.5",
            ),
        ] {
            let e = refused(q);
            assert!(e.contains(says), "{q}: {e}");
        }
    }

    #[test]
    fn precedence_and_over_or() {
        let s = parse_one("get t where a = 1 or b = 2 and c = 3").unwrap();
        let Statement::Select(sel) = s else { panic!() };
        // must be or(a=1, and(b=2, c=3))
        match sel.filter.unwrap() {
            Expr::Or(_, right) => assert!(matches!(*right, Expr::And(_, _))),
            other => panic!("expected Or, found {other:?}"),
        }
    }

    #[test]
    fn functions_and_is_null() {
        let s = parse_one("get t where lower(title) = \"x\" and body is not null").unwrap();
        let Statement::Select(sel) = s else { panic!() };
        let Expr::And(l, r) = sel.filter.unwrap() else {
            panic!()
        };
        assert!(matches!(*l, Expr::Cmp(CmpOp::Eq, _, _)));
        assert!(matches!(*r, Expr::Not(_)));
    }

    #[test]
    fn errors_are_positional() {
        let e = parse_one("get docs where").unwrap_err().to_string();
        assert!(e.contains("position"), "{e}");
    }

    /// A stored definition's reading sets back what the thread's reading
    /// was: a text read afresh after it is refused again, after a reading
    /// that failed too, and one read inside another reads on as it did.
    #[cfg(feature = "statements")]
    #[test]
    fn a_stored_reading_sets_back_what_the_thread_read() {
        use std::cell::Cell;
        let big = "create statement big() as get t where x < 1e400 select id";
        let stored = || STORED.with(Cell::get);
        assert!(stored_definition(big).is_ok() && !stored());
        assert!(stored_definition("create statement").is_err() && !stored());
        assert!(parse_one(big).is_err());
        STORED.with(|s| s.set(true));
        assert!(stored_definition(big).is_ok() && stored());
        assert!(parse_one(big).is_ok());
        STORED.with(|s| s.set(false));
        assert!(parse_one(big).is_err());
    }

    /// Recursive descent used to overflow the stack on a deep expression. A
    /// stack overflow is not a catchable panic but an `abort` of the process:
    /// in `fennec-server` a single query would take the whole server down. The limit
    /// is applied at parse time.
    #[test]
    fn expression_depth_is_bounded() {
        // libtest runs tests on 2 MiB threads and frames are ~10x larger in a
        // debug build: this test would `abort` on that stack -- not a
        // catchable panic but a stack overflow that kills the process. The
        // budget matches the stack `fennec-server` gives its sessions (see
        // MAX_EXPR_DEPTH).
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(deep_expression_cases)
            .unwrap()
            .join()
            .unwrap();
    }

    fn deep_expression_cases() {
        let deep = format!(
            "get t where {}n = 1{}",
            "(".repeat(MAX_EXPR_DEPTH),
            ")".repeat(MAX_EXPR_DEPTH)
        );
        let e = parse_one(&deep).unwrap_err().to_string();
        assert!(e.contains("too deep"), "{e}");

        // A chain is depth too: `a or b or c` is a left-leaning tree, and
        // even though parsing is a loop, evaluation recurses to that depth.
        let chain: Vec<String> = (0..MAX_EXPR_DEPTH * 2)
            .map(|i| format!("n = {i}"))
            .collect();
        let e = parse_one(&format!("get t where {}", chain.join(" or ")))
            .unwrap_err()
            .to_string();
        assert!(e.contains("too deep"), "{e}");

        // Arithmetic is depth too: a chain of `+`, a run of `-`, and
        // parentheses around sums, which take two levels each.
        let sum = vec!["1"; MAX_EXPR_DEPTH * 2].join(" + ");
        let e = parse_one(&format!("get t where n = {sum}"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("too deep"), "{e}");
        let minus = "- ".repeat(MAX_EXPR_DEPTH * 2);
        let e = parse_one(&format!("get t where n = {minus}1"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("too deep"), "{e}");
        let half = MAX_EXPR_DEPTH / 2 - 2;
        let nested = format!("set t {{n: {}n{}}}", "(1 + ".repeat(half), ")".repeat(half));
        let st = parse_one(&nested).unwrap();
        let mut db = fennec_core::engine::Database::new();
        db.execute(&parse_one("create collection t (n int)").unwrap())
            .unwrap();
        db.execute(&parse_one("put t {n: 0}").unwrap()).unwrap();
        db.execute(&st).unwrap();
        let Ok(Response::Rows(rs)) = db.query(&parse_one("get t select n").unwrap(), &[]) else {
            panic!("rows")
        };
        assert_eq!(rs.rows[0].values[0], Value::Int(half as i64));

        // An expression below the limit parses normally.
        let ok = format!(
            "get t where {}n = 1{}",
            "(".repeat(MAX_EXPR_DEPTH - 1),
            ")".repeat(MAX_EXPR_DEPTH - 1)
        );
        assert!(parse_one(&ok).is_ok());

        // In a named statement's body and its `check`, the same bound: a
        // definition's frames above the body's statement are a few: 511
        // parentheses in a body took 1 011 KiB in release, as at the top,
        // and 7 282 KiB in a debug build against 7 266.
        #[cfg(feature = "statements")]
        for depth in [MAX_EXPR_DEPTH - 1, MAX_EXPR_DEPTH] {
            let (open, close) = ("(".repeat(depth), ")".repeat(depth));
            for text in [
                format!("create statement s() as get t select a where {open}n = 1{close}"),
                format!(
                    "create statement s() as begin get t select a where n = 1; get t select a \
                     where {open}n = 1{close} end"
                ),
                format!("create statement s($n int) check {open}$n = 1{close} as get t select a"),
            ] {
                match parse_one(&text) {
                    Ok(_) => assert!(depth < MAX_EXPR_DEPTH),
                    Err(e) => {
                        let deep = e.to_string().contains("too deep");
                        assert!(depth == MAX_EXPR_DEPTH && deep, "{e}");
                    }
                }
            }
        }
    }

    /// `f` on a thread of a connection's 8 MiB (`CONNECTION_STACK`): a
    /// tree past what a stack holds aborts the process, no panic.
    fn on_stack(stack: usize, f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(stack)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap();
    }

    /// `level(b) = "(" + level(b - 1) + ")" + op * b` from `from` to 511,
    /// `level(from - 1)` the text `first`: parentheses around a chain around
    /// parentheses, as the reader of #780 built them.
    fn staircase(first: &str, from: usize, ops: &[&str]) -> String {
        let mut s = String::from(first);
        for b in from..=511 {
            let mut n = format!("({s})");
            for op in ops {
                n.push_str(&op.repeat(b));
            }
            s = n;
        }
        s
    }

    /// The refusal of `text`, read as a server reads one.
    fn refusal(text: &str) -> String {
        match parse_one_listing(text) {
            Ok(_) => panic!(
                "read, {} bytes: {}",
                text.len(),
                &text[..text.len().min(80)]
            ),
            Err(e) => e.to_string(),
        }
    }

    /// A chain's operators are stacked over what was read before them,
    /// whatever that held: the depth of a chain was given back where it
    /// ended, so `(a + ...) + ...` counted its two chains apart, and
    /// parentheses around a chain around parentheses made a tree of their
    /// sum, 130 816 levels of `+`, which every reader past the parser
    /// ended a connection's 8 MiB on. Refused at the operator that takes
    /// the tree past the limit, where it stands.
    #[test]
    fn a_chain_stacks_over_what_came_before_it() {
        on_stack(8 << 20, || {
            // 300 `+`s in parentheses are 300 levels, the `(` none, so
            // the 213th after them is the 513th.
            let text = format!(
                "get t where (1{}){} + 7{} = 1",
                " + 1".repeat(300),
                " + 1".repeat(212),
                " + 1".repeat(10)
            );
            let at = text.find(" + 7").unwrap() + 3;
            assert_eq!(
                refusal(&text),
                format!("query error: position {at}: {TOO_DEEP}")
            );
            // One fewer, and the comparison over it, is 512.
            let text = format!(
                "get t where (1{}){} = 1",
                " + 1".repeat(300),
                " + 1".repeat(211)
            );
            assert!(parse_one_listing(&text).is_ok());
            // So for `or` over `and` in parentheses, and `not`s over a
            // chain: each node a level wherever it was read.
            for text in [
                format!(
                    "get t where ({}) or n = 1{}",
                    vec!["n = 1"; 300].join(" and "),
                    " or n = 1".repeat(213)
                ),
                format!(
                    "get t where {}({})",
                    "not ".repeat(213),
                    vec!["n = 1"; 300].join(" or ")
                ),
                format!(
                    "get t where n = {}1{}{}",
                    "f(".repeat(300),
                    " + 1".repeat(212),
                    ")".repeat(300)
                ),
            ] {
                assert!(refusal(&text).ends_with(TOO_DEEP), "{}", &text[..60]);
            }
        });
    }

    /// The texts #780's reader ended a release server's 8 MiB with, built
    /// as it built them, each through the entry it went in by: refused in
    /// the limit's words before a reader past the parser meets them.
    #[test]
    fn the_staircases_are_refused_where_they_are_read() {
        on_stack(8 << 20, || {
            // `using` is a level a name: 512 are a chain of 512 levels.
            // Asked first, so that a `using` uncounted again fails here
            // rather than end the test binary on the 150 000 names below.
            let using =
                |n: usize| format!("select * from a join b using ({}c)", "c,".repeat(n - 1));
            assert!(parse_one_listing(&using(512)).is_ok());
            assert!(refusal(&using(513)).ends_with(TOO_DEEP));
            let reads = [
                // 27 933 bytes: read, and `Database::query` aborted.
                format!("get a where {} = 1", staircase("1", 484, &["+1"])),
                // 16 187 bytes, an inner `get` beside it: the same.
                format!(
                    "get a where {} = 1 and n in (get a select n)",
                    staircase("1", 496, &["+1"])
                ),
                // 114 861 bytes: the parser aborted inside the `having`.
                format!(
                    "get a select n, count(*) group n having {} = 1",
                    staircase("1", 384, &["+1"])
                ),
                // 196 921 bytes: inside a join's `where`.
                format!(
                    "select x.n from a x join b y on x.id = y.id where x.n = {}",
                    staircase("1", 256, &["+1"])
                ),
                // 916 747 bytes: read, and its tree's drop aborted. Of `+1`
                // and ` or 1` then, which is no test since.
                format!("get a where {}", staircase("n", 1, &[" and n", " or n"])),
                // 300 036 bytes: `using`'s chain, dropped as the refusal
                // after it went out.
                format!(
                    "select * from a join b using ({}c) where",
                    "c,".repeat(149_999)
                ),
            ];
            for text in reads {
                let e = refusal(&text);
                assert!(
                    e.starts_with("query error: position ") && e.ends_with(TOO_DEEP),
                    "{e}"
                );
            }
        });
    }

    /// Each tree of a statement at most [`MAX_EXPR_DEPTH`] deep.
    fn held(stmt: &Statement) {
        if let Statement::Select(sel) = stmt {
            sel.each_tree(&mut |e| assert!(e.depth() <= MAX_EXPR_DEPTH, "{}", e.depth()));
        }
    }

    /// A join's terms laid out again are held to the levels left under
    /// where its `get` stands -- an inner one's under its `in` -- and
    /// counted there, a table's terms a chain where it fits and paired
    /// level by level past it. Held to 512 on their own and counted by
    /// nobody, 511 terms under 492 `not`s and an `in` were a tree of
    /// 1 005 levels, and a debug build's parser panicked on 8 terms ("a
    /// tree 10 deep counted 8"); laid out as a chain alone, 257 pairs in a
    /// join's `where`, which the base took, were refused.
    #[test]
    fn a_joins_terms_are_laid_out_in_the_room_left_under_it() {
        const HALF: usize = if cfg!(debug_assertions) {
            16 << 20
        } else {
            4 << 20
        };
        on_stack(HALF, || {
            let mut db = fennec_core::engine::Database::new();
            let mut setup = String::new();
            for t in ["a", "b", "c"]
                .into_iter()
                .map(String::from)
                .chain((0..9).map(|i| format!("a{i}")))
            {
                setup += &format!(
                    "create collection {t} (n int @hash, k int @hash); put {t} {{n: 1, k: 1}}; "
                );
            }
            for st in parse(&setup).unwrap() {
                db.execute(&st).unwrap();
            }
            let answered = |db: &fennec_core::engine::Database, text: &str| {
                let (stmt, _) = parse_one_listing(text)
                    .unwrap_or_else(|e| panic!("{}: {e}", &text[..text.len().min(70)]));
                held(&stmt);
                if let Err(e) = db.query(&stmt, &[]) {
                    panic!("{}: {e}", &text[..text.len().min(70)]);
                }
                drop(stmt.clone());
            };
            // `b.n = 1` 2^k times in pairs of pairs: k + 1 levels.
            let balanced =
                |k: u32| (0..k).fold("b.n = 1".to_string(), |s, _| format!("({s} and {s})"));
            let inner = |nots: usize, k: u32| {
                format!(
                    "get a where {}n in (select b.n from b join c on b.k = c.id where {})",
                    "not ".repeat(nots),
                    balanced(k)
                )
            };
            answered(&db, &inner(0, 3));
            // 128 terms, a chain that fits 512 levels and not the 19 left
            // under 492 `not`s and an `in`; 512 terms, one that fits neither.
            answered(&db, &inner(492, 7));
            answered(&db, &inner(492, 9));
            // Under more `not`s, read or refused in the limit's words.
            for (nots, k) in (480..=510).flat_map(|n| [(n, 7), (n, 9)]) {
                match parse_one_listing(&inner(nots, k)) {
                    Ok((stmt, _)) => held(&stmt),
                    Err(e) => assert!(e.to_string().ends_with(TOO_DEEP), "{nots}: {e}"),
                }
            }
            // 257 pairs, 258 levels as written: 514 terms of one table.
            let pairs = vec!["(a.n = 1 and a.k = 1)"; 257].join(" and ");
            answered(
                &db,
                &format!("select a.n from a join b on a.n = b.k where {pairs}"),
            );
            // Nine tables, 510 terms more in each `on` and the `where`, all
            // of the first table's: 4 590 terms, 4 591 levels as a chain.
            let terms = " and x0.n = 1".repeat(510);
            let mut text = String::from("select x0.n as n0, x8.n as n8 from a0 x0");
            for i in 1..9 {
                text += &format!(" join a{i} x{i} on x{i}.k = x{}.n{terms}", i - 1);
            }
            text += &format!(" where x0.n = 1{terms}");
            answered(&db, &text);
        });
    }

    /// A named statement holding a staircase is refused at its `create
    /// statement`: its `check`, whose walk asked each node of all under it
    /// (30 688 levels, 7.4 s), and its body, which was stored, and then
    /// answered "statement `s` is broken" at every call.
    #[cfg(feature = "statements")]
    #[test]
    fn a_named_statement_holding_a_staircase_is_never_stored() {
        on_stack(8 << 20, || {
            let mut db = fennec_core::engine::Database::new();
            db.execute(&parse_one("create collection a (n int)").unwrap())
                .unwrap();
            // 3 000 levels from 505, then the 262 KB of 130 816.
            for deep in [staircase("1", 505, &["+1"]), staircase("1", 1, &["+1"])] {
                for text in [
                    format!("create statement s($n int) check {deep} = 1 as get a select n"),
                    format!("create statement s() as get a select n where {deep} = 1"),
                ] {
                    assert!(refusal(&text).ends_with(TOO_DEEP));
                }
            }
            let Ok(Response::Rows(rs)) = db.query(&parse_one("statements").unwrap(), &[]) else {
                panic!("rows")
            };
            assert!(rs.rows.is_empty());
        });
    }

    /// The deepest tree of each shape the parser takes is read and
    /// answered on half a connection's stack, one level more refused. In a
    /// release build half is 4 MiB, the property; a debug build's frames
    /// are about five times as large, and it is held to 16 MiB, so that a
    /// frame grown a level is seen there too (`cargo test --release -p
    /// fennec-ql deepest` holds the release's).
    #[test]
    fn the_deepest_trees_are_answered_on_half_a_connections_stack() {
        const HALF: usize = if cfg!(debug_assertions) {
            16 << 20
        } else {
            4 << 20
        };
        let shape = |open: &str, close: &str, n: usize, leaf: &str| {
            format!("{}{leaf}{}", open.repeat(n), close.repeat(n))
        };
        let lookups: String = (1..=8).map(|i| format!(" lookup b{i} on k")).collect();
        // A `(` is no level of the tree: 511 terms in one pair, a tree of
        // 512; each operator in a pair of its own, as a serializer writes
        // them, `((n = 1 or n = 2) or n = 2)`; `((n = 1) = 1) = 1`.
        let chain_in =
            |n: usize| format!("get a where ({})", vec!["n is not null"; n].join(" or "));
        let wrapped = |n: usize| {
            let s = (1..n).fold("n = 1".to_string(), |s, _| format!("({s} or n = 2)"));
            format!("get a where {s}")
        };
        let compared = |n: usize| {
            let s = (1..n).fold("n = 1".to_string(), |s, _| format!("({s}) = 1"));
            format!("get a where {s}")
        };
        // Over a `nocase` field a side of a comparison, a `greatest` and a
        // list's left are told how their texts compare, each a node more
        // (`Expr::By`) that the depth does not count.
        let told = |n: usize, test: &str| {
            (0..n).fold("s".to_string(), |s, _| {
                format!("case when {} then s end", test.replace('E', &s))
            })
        };
        let deepest = vec![
            format!("get c where {} = 'b'", told(255, "E = 'b'")),
            format!("get c where {} = 'b'", told(255, "'b' in (E)")),
            format!("get c where {} = 'b'", told(255, "E like 'b'")),
            format!("get c where {} = 'b'", shape("greatest(", ")", 510, "s")),
            format!("get c select {} as x", told(255, "E = 'b'")),
            format!("get c select {} as x", shape("least(", ")", 511, "s")),
            format!(
                "get c select count(*) filter (where {} = 'b') as x",
                told(254, "E = 'b'")
            ),
            format!("get c order {}", told(255, "E = 'b'")),
            format!("set c {{s: {}}}", told(255, "E = 'b'")),
            chain_in(511),
            wrapped(512),
            compared(512),
            format!("get a where {}", shape("(", ")", 511, "n = 1")),
            format!("get a where {} = 1", shape("coalesce(", ")", 511, "1")),
            format!(
                "get a where n = {}",
                shape("case when n = 1 then ", " end", 510, "1")
            ),
            format!("get a where {}", shape("n in (", ")", 511, "1")),
            format!("get a where {}n = 1", "not ".repeat(511)),
            format!("get a where n = {}n", "- ".repeat(511)),
            format!(
                "get a where {}",
                shape("n between coalesce(", ") and 1", 170, "1")
            ),
            format!("put a {{j: {}}}", shape("{a: ", "}", 511, "1")),
            // Looked through for the key, which one may write again.
            format!(
                "get a select n + 1 as k, count(*) as c group k having {} = 1",
                shape("coalesce(", ")", 511, "1")
            ),
            format!(
                "get a select n{lookups} where {}{} = 1{}",
                "n in (get a select n where ".repeat(4),
                shape("coalesce(", ")", 507, "1"),
                ")".repeat(4)
            ),
        ];
        // One level more, each refused.
        let deeper = [
            chain_in(512),
            wrapped(513),
            compared(513),
            // 511 `(`s and a call in them: the parser's own recursion, the
            // levels and the `(`s together, is held to the limit as the
            // base held it.
            format!("get a where {}", shape("(", ")", 511, "f(n) = 1")),
            format!("get a where {}", shape("(", ")", 512, "n = 1")),
            format!("get a where {} = 1", shape("coalesce(", ")", 512, "1")),
            format!(
                "get a where n = {}",
                shape("case when n = 1 then ", " end", 511, "1")
            ),
            format!("get a where {}", shape("n in (", ")", 512, "1")),
            format!("get a where {}n = 1", "not ".repeat(512)),
            format!("get a where n = {}n", "- ".repeat(512)),
            format!("get a where n = {}(n)", "- ".repeat(511)),
            format!("get a where n = {}f(1)", "- ".repeat(511)),
            format!(
                "get a where {}",
                shape("n between coalesce(", ") and 1", 171, "1")
            ),
            format!(
                "get a select n{lookups} where {}{} = 1{}",
                "n in (get a select n where ".repeat(4),
                shape("coalesce(", ")", 508, "1"),
                ")".repeat(4)
            ),
        ];
        let setup = "create collection a (n int @hash, j json, k int @hash); put a {n: 1, k: 1}; \
                     create collection c (s text nocase); put c {s: 'B'}"
            .to_string()
            + &(1..=8)
                .map(|i| format!("; create collection b{i} (n int, k int @hash)"))
                .collect::<String>();
        on_stack(HALF, move || {
            let mut db = fennec_core::engine::Database::new();
            for s in parse(&setup).unwrap() {
                db.execute(&s).unwrap();
            }
            for text in &deepest {
                let (stmt, _) =
                    parse_one_listing(text).unwrap_or_else(|e| panic!("{}: {e}", &text[..60]));
                if let Statement::Select(sel) = &stmt {
                    sel.each_tree(&mut |e| assert!(e.depth() <= MAX_EXPR_DEPTH));
                }
                let out = match stmt.is_read_only() {
                    true => db.query(&stmt, &[]).map(|_| ()),
                    false => db.execute_with(&stmt, &[]).map(|_| ()),
                };
                // Answered, or refused for what it is, never for its depth.
                if let Err(e) = out {
                    assert!(!e.to_string().contains(TOO_DEEP), "{e}");
                }
                drop(stmt.clone());
            }
            for text in deeper {
                assert!(refusal(&text).ends_with(TOO_DEEP), "{}", &text[..60]);
            }
            // A `check` whose text may stand beside a time is walked as it is
            // worked out, a term of it worked out more than once.
            install();
            for check in [
                format!("{}$s > now()", "$s = '' or ".repeat(509)),
                format!("{}$s <= now()", "not ".repeat(509)),
                shape(
                    "case when $s = '' then false else ",
                    " end",
                    509,
                    "$s > now()",
                ),
            ] {
                let def = format!(
                    "create or replace statement c($s text) public check {check} as get a count"
                );
                db.execute(&parse_one(&def).unwrap()).unwrap();
                let call = |s: &str| parse_one(&format!("call c('{s}')")).unwrap();
                db.query(&call("2999-01-01"), &[]).unwrap();
                let e = db.query(&call("forever"), &[]).unwrap_err().to_string();
                assert!(e.contains("names no time"), "{}: {e}", &check[..30]);
            }
        });
    }
}
