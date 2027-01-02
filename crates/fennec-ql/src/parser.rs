//! FennecQL parser: token stream -> `fennec_core::query::Statement`.
//!
//! Language summary
//! ```text
//! create collection [if not exists] <name> ( <field> <type> [required] [collate und|tr] [nocase] [@index], ... )
//!        type:  bool int float text bytes timestamp vector<N[, f16]> sparse<N> [type] json
//!        index: @hash @unique @sorted @ttl(30m) @hnsw(..) @text(..) @inverted (a sparse<N> field's)
//!        and among the fields: @sorted(<field> [desc], ...) | @unique(<field>, ...)
//! create index [if not exists] on <name> (<field> [desc], <field> [desc], ...) @sorted | @unique
//! drop   index [if exists] on <name> (<field>, <field>, ...)
//! drop   collection [if exists] <name>
//! put    <name> { k: v, ... }            -- or [ {...}, {...} ]; v may be {..}, a json value
//! a.b.c                                  -- a path into a json field, where a field goes
//! get    <name> [select a, b] [where <expr>] [near <field> <vector> [ef N] [exact]]
//!            [match <field> <text>] [rerank <field> <vector> [candidates N]]
//!            [fuse [k N] [candidates N]]     -- match and near, by reciprocal rank
//!            [order <key> [collate und|tr] [asc|desc], ...] [limit N] [offset N] [count]
//!            -- a key: a field, or any expression over the row, `distance(loc, $1)`, `a * b`
//!            [facet <field> [top N], ...]   -- value counts over every matched row
//!            [lookup <name> on <child> [= <parent>] [required] <clauses...>]
//!            [lookup <name> on (<child>, ...) = (<parent>, ...) [required] <clauses...>]
//! get    <name> select a, highlight(f [, pre, post]), snippet(f, N [, ellipsis [, pre, post]])
//!            match <field> <text> ...       -- the spans the match's terms were read from
//! where  <field> in (get <name> select <field> ...)  -- the inner get's one column, run once
//! alter  collection <name> alter field <field> @ttl(<duration>) | @sorted
//! get    <name> select [<key>,] count(*) | count(distinct e) | sum(e) | avg(e) | min(e)
//!            | max(e) | first(e [by k]) | last(e [by k]) [as <name>], ...
//!            [where <expr>] [group <key>, ... [having <expr>] [order <column> [desc]] [limit N] [offset N] [count]]
//!            -- also approx_count_distinct(e), hll_accumulate(e), hll_combine(sketch)
//! get    <name> select a, <expr> as <name>   -- a column worked out over each row
//! bucket(at, 15m) | greatest(a, b) | least(a, b) | case when <c> then <v> ... [else <v>] end
//! select a, b from <name> ...            -- the classic SQL order works too
//! select o.id, c.name from orders o join customers c on c.id = o.customer_id
//!                                        -- a JOIN on a key, read as a lookup (`join.rs`)
//! put    <name> { ... } if absent        -- a document whose id or @unique value is held is passed over
//! put    <name> { ... } if absent else set { n: n + new.n }   -- or sets the row holding it
//! put    <name> $1                       -- the documents a parameter holds: an object or a list
//! put | insert ... [returning * | a, b]  -- the rows written, ids and all, in the documents' order
//! set    <name> { k: v, ... } [where <expr>] -- v may read the row: {n: n + 1, at: now()}
//! <expr> + - * / <expr>                  -- numbers, or a timestamp and milliseconds
//! del    <name> [where <expr>]
//! set | del ... [order <key> [desc], ...] [limit N] [returning * | a, b]
//!                                        -- the rows a get would page to, answered as written
//! put | set | del | get ... require N [else '<reason>']
//!                                        -- N rows written or answered, or refused (412), saying why
//! collections | describe <name> | compact [<name>]
//! create [or replace] statement <name>($p <type> [= <literal>], ...) [claims (<c> <type> [from "<claim>"], ...)]
//!        [public] [scans] [comment '<text>'] [check <expr>] as <statement> | as begin <statement>; ... end
//!                                        -- a named statement: `$p` and `$jwt.<c>` in its body, parsed, not yet run
//! drop statement [if exists] <name> | statements | describe statement <name>
//! call <name> [{p: v, ...} | $1] [as {c: v, ...} | as $2]   -- and SQL's CALL <name>(v, ..., p => v)
//! ```
//!
//! A text is counted with no sum that can wrap. A place among the tokens
//! is below their count -- the last is `Eof`, which `Parser::skip` never
//! steps past -- and a sum reading or stepping from it is a few tokens on
//! at most, or back over tokens just stepped past, which `isize::MAX`
//! bounds. A level of the tree (`depth`, `parens`, `peak`) is a few past
//! `MAX_EXPR_DEPTH` at most, every step down checked against it first
//! (`Parser::deepen`, `sink`, `stand`); a `lookup` chain is held to
//! `MAX_LOOKUP_DEPTH`, subqueries to `MAX_SUBQUERY_DEPTH`; and a count --
//! of brackets, `-`s, keys, vectors -- is of tokens the text holds. Each
//! bound is said beside its sum (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use crate::join::{From, Join, Refused, Table};
use crate::lexer::{tokenize_vectors as tokenize, Tok, Token};
use fennec_core::collate::Collation;
use fennec_core::engine::Database;
use fennec_core::error::{Error, Result};
#[cfg(feature = "statements")]
use fennec_core::maps::Places;
use fennec_core::query::*;
use fennec_core::schema::{
    Composite, Field, IndexKind, Metric, Quant, Schema, TextIndexSpec, VectorIndexSpec, MAX_DIM,
    MAX_M,
};
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
use fennec_core::value::MAX_PATH_KEYS;
use fennec_core::value::{DataType, Value, VecPrec};

/// The deepest an expression tree is, held where every tree is made: here
/// as the parser builds it ([`Parser::sink`]), and the stack its readers
/// take with it, in its comment.
pub use fennec_core::query::MAX_EXPR_DEPTH;

/// What `explain` refuses whatever else follows it.
const EXPLAINS: &str = "`explain` takes a `get` or `select`";

/// What an index is written as, said where SQL's `create index` is not it.
const INDEX_FORM: &str = "an index is `create index on <collection> (<field>, ...) @hash`, \
                          `@sorted` or `@unique`, with no name";

/// What SQL's `join` is answered with: both ways a key runs, and the
/// filter by another collection's rows.
const JOIN: &str = "FennecQL has no `join`: `get orders where ... lookup items on order_id` \
                    attaches each order's items, `get items ... lookup orders on id = order_id` \
                    each item's order (the clauses after `lookup` are its collection's), and \
                    `where order_id in (get orders select id ...)` filters by another \
                    collection";

/// What a column's or a table's rule fennecdb holds no rule of is refused
/// with: dropped, the collection would take writes SQL refuses.
const NO_RULE: &str = "a field holds its type, `not null` (`required`) and `unique` \
                       (`@unique`), and no `default`, `references`, `check` or computed value: \
                       a write names its values";

/// How many fields of a document are held to be written once as each is
/// read, one by one ([`Parser::field_once`]): past them a set is asked for
/// all ([`Parser::fields_once`]). The page's module reads every one so: the
/// set was 4.1 KB of it, 1.4 KB by brotli, and a text of 10 000 fields takes
/// it a third of a second without. A Durable Object's asks the set: any
/// caller's text is read before it is judged, and one of 130 992 fields, a
/// megabyte, held it 41 s.
const FIELDS_SCANNED: usize = if cfg!(all(target_arch = "wasm32", not(feature = "statements"))) {
    usize::MAX
} else {
    16
};

/// What an insert that names no fields is answered with.
const NAMED: &str = "an insert names its fields: `insert into <collection> (<field>, ...) values \
                     (...)`, or `insert <collection> {<field>: <value>}`";

/// How a `require`'s reason is written, which each refusal of one shows.
const REASON_EMPTY: &str = "a `require`'s reason is empty: say why, \
                            `require 1 else 'no such account'`";
const REASON: &str = "`else` after `require <n>` takes its reason in quotes: \
                      `require 1 else 'no such account'`";
const REASON_PARAM: &str = "a `require`'s reason is written in the statement, never a \
                            parameter: `require 1 else 'no such account'`";
const REASON_TICK: &str = "a `require`'s reason holds no backtick: `require 1 else 'no such \
                           account'`";

/// The words a clause of a `get` or a join begins with, which no alias SQL
/// writes without `as` is.
pub(crate) const TAKEN: [&str; 27] = [
    "select",
    "facet",
    "group",
    "having",
    "where",
    "near",
    "match",
    "fuse",
    "rerank",
    "order",
    "count",
    "limit",
    "offset",
    "require",
    "lookup",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "natural",
    "on",
    "using",
    "union",
    "returning",
    "from",
];

/// A clause of a statement, an option of one or a field's word: each
/// written once where it stands, and a bit of what the loop reading it has
/// met ([`Parser::clause`]).
#[derive(Clone, Copy)]
enum Clause {
    Select = 1,
    Facet = 1 << 1,
    Group = 1 << 2,
    Having = 1 << 3,
    Where = 1 << 4,
    Near = 1 << 5,
    Match = 1 << 6,
    Fuse = 1 << 7,
    Rerank = 1 << 8,
    Order = 1 << 9,
    Count = 1 << 10,
    Limit = 1 << 11,
    Offset = 1 << 12,
    Require = 1 << 13,
    Lookup = 1 << 14,
    Returning = 1 << 15,
    Required = 1 << 16,
    Ef = 1 << 17,
    Exact = 1 << 18,
    Fuzzy = 1 << 19,
    Prefix = 1 << 20,
    K = 1 << 21,
    Candidates = 1 << 22,
    Collate = 1 << 23,
    Nocase = 1 << 24,
}

/// Each one's word.
const CLAUSES: [(&str, Clause); 25] = [
    ("select", Clause::Select),
    ("where", Clause::Where),
    ("order", Clause::Order),
    ("limit", Clause::Limit),
    ("offset", Clause::Offset),
    ("count", Clause::Count),
    ("group", Clause::Group),
    ("having", Clause::Having),
    ("near", Clause::Near),
    ("match", Clause::Match),
    ("fuse", Clause::Fuse),
    ("rerank", Clause::Rerank),
    ("facet", Clause::Facet),
    ("lookup", Clause::Lookup),
    ("require", Clause::Require),
    ("returning", Clause::Returning),
    ("required", Clause::Required),
    ("ef", Clause::Ef),
    ("exact", Clause::Exact),
    ("fuzzy", Clause::Fuzzy),
    ("prefix", Clause::Prefix),
    ("k", Clause::K),
    ("candidates", Clause::Candidates),
    ("collate", Clause::Collate),
    ("nocase", Clause::Nocase),
];

/// What each word is looked for by ([`clause_key`]).
const CLAUSE_KEYS: [u32; CLAUSES.len()] = {
    let mut keys = [0; CLAUSES.len()];
    let mut i = 0;
    while i < keys.len() {
        keys[i] = clause_key(CLAUSES[i].0.as_bytes());
        // Below the array's length, the loop's test.
        #[allow(clippy::arithmetic_side_effects)]
        {
            i += 1;
        }
    }
    keys
};

/// A word's length and its first two letters in lower case, which no two
/// of [`CLAUSES`] share: compared letter by letter with each of them, a
/// clause's word took 250 instructions to find.
const fn clause_key(w: &[u8]) -> u32 {
    let (a, b) = match w {
        [a, b, ..] => (*a, *b),
        [a] => (*a, 0),
        [] => (0, 0),
    };
    (w.len() as u32) << 16 | ((a | 0x20) as u32) << 8 | (b | 0x20) as u32
}

/// The clauses a `get`, a `lookup` level and a write each have.
const ROWS: u32 = Clause::Where as u32 | Clause::Order as u32 | Clause::Limit as u32;
/// A `lookup` level's, over its own collection.
const LOOKUPS: u32 = ROWS
    | Clause::Select as u32
    | Clause::Group as u32
    | Clause::Having as u32
    | Clause::Offset as u32
    | Clause::Required as u32
    | Clause::Lookup as u32;
/// A `get`'s, in any order but `lookup`, which ends them.
const GETS: u32 = ROWS
    | Clause::Select as u32
    | Clause::Group as u32
    | Clause::Having as u32
    | Clause::Offset as u32
    | Clause::Lookup as u32
    | Clause::Facet as u32
    | Clause::Near as u32
    | Clause::Match as u32
    | Clause::Fuse as u32
    | Clause::Rerank as u32
    | Clause::Count as u32
    | Clause::Require as u32;
/// A `put`'s, after its documents and its `if absent`.
const PUTS: u32 = Clause::Require as u32 | Clause::Returning as u32;
/// A `set`'s and a `del`'s.
const WRITES: u32 = ROWS | PUTS;

/// The words a statement begins with, and SQL's that `Parser::statement`
/// answers: one a `get` stops at is the next statement's, any other an
/// alias or a mistake. Named statements' `call` and `statements` are not
/// among them ([`NAMED_COMMANDS`]): reserved, they took `select a from t
/// call` and `count(*) statements` from SQL, which reserves neither
/// (PostgreSQL's `CALL` is a word any alias takes).
const COMMANDS: [&str; 20] = [
    "get",
    "select",
    "put",
    "insert",
    "set",
    "update",
    "del",
    "delete",
    "create",
    "drop",
    "alter",
    "explain",
    "collections",
    "describe",
    "compact",
    "truncate",
    "begin",
    "start",
    "commit",
    "rollback",
];

/// The words named statements begin with, which an alias still takes: a
/// text reads `call` and `statements` as a statement only where one may
/// begin, and a statement's name is neither.
#[cfg(feature = "statements")]
const NAMED_COMMANDS: [&str; 2] = ["call", "statements"];

/// What a definition or a call is refused with where this build has no
/// named statements (fennec-ql's `statements` feature): the browser module.
#[cfg(not(feature = "statements"))]
pub(crate) const UNBUILT: &str =
    "named statements are a server's; this module is built without them";

/// What SQL's routine, `create function` or `create procedure`, is refused
/// with: run as its caller unless told, it would change who may do what
/// read as a named statement, which runs with its own text's authority.
#[cfg(feature = "statements")]
const ROUTINE: &str = "a routine here is a named statement, `create statement <name>($a int) as \
                       <statement>`, called with `call <name> {a: 1}`: it runs with its own \
                       text's authority, where SQL's function runs as its caller unless told";

/// What SQL's `create trigger` is refused with: PostgreSQL's runs a
/// function as whoever fired it, before, after or instead of the write,
/// and fires the triggers its own writes wake -- read as a bound
/// statement, each would mean something else.
#[cfg(feature = "statements")]
const TRIGGER: &str = "a trigger here is a statement bound to a collection's writes, `create \
                       statement <name> after insert|set|del <collection> [where new.<field> \
                       ...] as <statement>`: it runs in the write's block, once a row, with its \
                       own text's authority";

/// What `before` where `after` binds a statement is refused with: a
/// document is encoded, and judged by a token's rules, as its writer wrote
/// it.
#[cfg(feature = "statements")]
const BEFORE: &str = "a bound statement runs after the write that wakes it, in its block, and \
                      changes no row as it is written: `create statement <name> after set \
                      <collection> ... as ...`";

/// What a parameter, a claim or parentheses in a bound statement are
/// refused with.
#[cfg(feature = "statements")]
const BOUND_VALUES: &str = "a bound statement takes no parameters and reads no claim: its \
                            values are the row's, `new.<field>` as written and `old.<field>` \
                            as it stood, and it writes on behalf of whoever wrote the row";

/// What a parameter's `from` on a statement taking no hook is refused
/// with: a webhook consumer's parameters read its event, and a callable
/// statement's are handed to it.
#[cfg(feature = "statements")]
const FROM_UNHOOKED: &str = "`from` reads a webhook's event, and the statement takes none: `on \
                             hook <name>` follows its parameters -- `create statement \
                             paid($intent text from event.data.object.id) on hook stripe as ...`";

/// What `on hook` past another clause is refused with.
#[cfg(feature = "statements")]
const HOOK_PLACE: &str = "`on hook <name>` follows the statement's parameters, before its other \
                          clauses: `create statement <n>($p text from event.id) on hook stripe \
                          comment '...' as ...`";

/// What `from` and a word that is no part of an event are refused with.
#[cfg(feature = "statements")]
const FROM_FORMS: &str = "`from` names what of the event a parameter reads: a path into its body, \
                          `from event.data.object.id`, a key FennecQL writes no name for quoted, \
                          `event.metadata.\"order-id\"`, the whole body, `from event`, or the \
                          hook's `hook.id`, `hook.at` and `hook.event`";

/// What PostgreSQL's `->>` is answered with, its `#>>` by the lexer, and
/// `json_extract()` by the engine in its words.
pub(crate) const JSON_PATH: &str =
    "a json field's member is read by a path: `meta.source`, not `meta->>'source'` or \
     `meta#>>'{source}'`";

/// What full text in a filter is answered with: SQL's `match(...)`,
/// PostgreSQL's `@@`.
const FULLTEXT: &str = "full text is the `match` clause over an `@text` field: \
                        `get docs where ... match body $1`";

/// What SQL's `= any(...)` and `<> all(...)` are refused with but where
/// they hold a parameter alone (`Parser::any_param`).
const ANY: &str = "a list is tested with `in`: `x in [1, 2]`, `x in (get ...)`, or `x in $1` \
                   for SQL's `x = any($1)`; `<> all(...)` is `not (x in ...)`";

/// What a double-quoted text is refused with where a column was meant, after
/// its name and the text (`Parser::quoted`): SQL's quoted column, FennecQL's
/// text, so a test of it answers the same for every row.
const QUOTED: &str = "double quotes make text here, the same in every row";

/// What follows those words, after the text as single quotes hold it.
const AS_TEXT: &str = " for the text";

/// What a word right after a number's last digit is refused with, where the
/// two were meant as one ([`Parser::runs_on`]).
const UNIT: &str = "a number ends before a letter: write it whole, and a span of time in \
                    milliseconds, 30 days as `30 * 86400000`";

/// What pgvector's distance outside an `order by` is refused with:
/// `near`, and what a row's `_score` is of the distance. One text, so that
/// `cmp_expr`'s frame holds no `format!` -- with one, 511 parentheses took
/// 1 106 KiB of stack against 1 090.
const DISTANCE: &str = "pgvector's distance ranks rows: `order by emb <-> $1 limit 10` is `near \
                        emb $1 limit 10`, `_score` the L2 distance for `<->`, 1 minus it for \
                        `<=>`, minus it for `<#>`";

/// What a query in a select list's place is refused with: a row of another
/// collection beside each row is a join, or a `lookup`.
const ITEM_QUERY: &str = "another collection's row beside each row is a join, `from l join p \
                          on p.id = l.product_id`, or a `lookup`";

/// The tables a correlated `exists` reads the row around it in: a join's,
/// or the one collection the token at a place names -- kept as the place,
/// since a copy of the name for every statement took a read by id's parse
/// 768 -> 831 ns. No row at all where the values of one being made are read
/// ([`Parser::put`]), no field of which a name reads ([`Parser::unmade`]).
enum Around {
    Tables(Vec<Table>),
    At(usize),
    Unmade,
}

pub struct Parser<'s> {
    /// The text the tokens are of, which a refusal alone looks back into.
    src: &'s str,
    toks: Vec<Token>,
    i: usize,
    /// Expressions the request's budget of values was charged for ahead
    /// and none read yet ([`Parser::expr`]): charged sixteen at a time, a
    /// thread-local being a call on macOS.
    #[cfg(not(target_arch = "wasm32"))]
    ahead: u32,
    /// The level a node built here stands at: the nodes above it.
    depth: usize,
    /// How many `(`s around an expression are open here: no node of the
    /// tree, but frames of the parser's own recursion, which `depth` and
    /// they bound together ([`Parser::deepen`]).
    parens: usize,
    /// The deepest level a node read in the current scope stands at
    /// ([`Parser::scope`]), counted with the levels stacked over it since:
    /// what bounds the tree, whose chains are read in a loop and stacked
    /// over what was read before their operators ([`Parser::sink`]).
    peak: usize,
    /// How many `in (get ...)` the parser is inside.
    subqueries: usize,
    /// Inside an object literal, whose lists keep their numbers as written
    /// rather than become a vector: only a `json` field holds an object,
    /// and `[19.99]` in it is two decimals, not an `f32`.
    exact: bool,
    /// The end of the text decided how a statement was read: the SQL
    /// order's list ran to it and was read again as a collection's name
    /// for want of its `from`, or `alter field f` found it where an `@`
    /// would have chosen `@ttl(..)`. What [`reading`] tells a reader a line
    /// at a time, whose next line may hold the `from` or the `@`.
    cut: bool,
    /// The tables of the statement whose clauses are being read: what
    /// SQL's `exists (select ... where o.customer_id = c.id)` names the
    /// row around it by.
    outer: Around,
    /// The token after the last double-quoted text read as a value, 0 before
    /// one: past the token an expression starts at, it holds such a text, and
    /// where the parser stands, that text ends it.
    quote: usize,
    /// The token after the first double-quoted text of the statement standing
    /// where SQL reads a column ([`Parser::column`]), 0 for none.
    column: usize,
    /// The token after the first refused, whosever order it is in
    /// ([`Parser::side`]) or in SQL's ([`Parser::columns`]), 0 for none: noted
    /// where it is read, and said by the first refusal after it, whatever that
    /// one is of ([`Parser::error`]), or where its statement ends
    /// ([`Parser::settled`]), since a way out of each of some twenty places was
    /// 1.5 KB of the browser module.
    apart: usize,
    /// The two fields of each `a is not distinct from b` the query being read
    /// has written: the tree holds the `=` they are to a row here, a null and a
    /// null among them, which no join's key pairs. A query's own: one inside
    /// another begins with none, and hands the other's back.
    null_safe: Vec<(String, String)>,
    /// The last character [`Self::byte`] walked to, and its byte.
    walked: std::cell::Cell<(usize, usize)>,
    /// Inside a named statement's definition, its `check` and its body:
    /// the names its `$from` and `$jwt.sub` are numbered by. None
    /// anywhere else, where a name after `$` is refused.
    def: Option<Box<Names>>,
    /// Where a `put`'s documents give a field a list of numbers read into
    /// a vector, natively and where asked ([`parse_one_listing`]).
    noting: Noting,
}

/// The lists of numbers alone a `put`'s documents give their fields, each
/// read into a vector's `f32`s, with their numbers as written: what the
/// server makes the tree read as written of, where a field keeps its
/// numbers (`Database::exactly`), rather than read the text a second time
/// ([`parse_exact`]). Natively alone: the browser module reads a text as
/// written a token a number.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub struct Listing {
    kept: crate::lexer::Kept,
    /// Whether every list of numbers the text holds read into a vector is
    /// a document's field's, the list's one token: then the documents' lists
    /// in order are the lexer's, and each put in its place as written is
    /// what [`parse_exact`] makes of the text, nothing else differing.
    whole: bool,
    /// The places the text names ([`parse_naming`]).
    pub named: Params,
}

/// What a parse notes beside its tree ([`Listing`]): nothing in the
/// browser module, nor natively unless asked.
#[cfg(not(target_arch = "wasm32"))]
struct Noting {
    on: bool,
    /// Whether a `put`'s document is being read.
    doc: bool,
    /// The vectors the parse made of lists of numbers that no document's
    /// field was given as the list's one token: none, and the listing is
    /// whole. A count of tokens, in a `usize` as they are: main counted the
    /// vectors and the noted ones in a `u32` each, which 2^32 vectors no
    /// document gave -- a text of 16 GiB -- wrapped equal, the listing taken
    /// for whole.
    unnoted: usize,
    /// The lists the lexer read as written, each its token's
    /// (`Tok::Values`), taken as the parser meets them: [`parse_exact`]'s.
    listed: crate::lexer::Listed,
}

#[cfg(target_arch = "wasm32")]
struct Noting;

impl Noting {
    /// Nothing noted: every parse but [`parse_one_listing`]'s.
    const fn off() -> Noting {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Noting {
                on: false,
                doc: false,
                unnoted: 0,
                listed: Vec::new(),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Noting
        }
    }

    /// A list of numbers read into a vector.
    #[inline(always)]
    fn vector(&mut self) {
        // A count of vectors, each a token of the text.
        #[cfg(not(target_arch = "wasm32"))]
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.unnoted += self.on as usize;
        }
    }

    /// Whether a `put`'s document is read next.
    #[inline(always)]
    fn doc(&mut self, _doc: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.doc = _doc;
        }
    }
}

/// What a definition's `$from` and `$jwt.sub` are numbered by: its
/// parameters first, in the signature's order, then its claims in theirs.
/// Never made without named statements, whose definitions alone make one.
#[cfg_attr(not(feature = "statements"), allow(dead_code))]
struct Names {
    params: Vec<String>,
    claims: Vec<String>,
    /// Whether each of the two, in that order, is declared `bool`: a test
    /// where it stands alone ([`Parser::tested`]).
    #[cfg(feature = "statements")]
    tests: Vec<bool>,
    /// A bound statement's condition or body: where `new.` and `old.`
    /// read the row a write wrote, and no `$` names anything.
    #[cfg(feature = "statements")]
    bound: Option<Bound>,
    /// A scheduled statement's body: where `slot()` reads the instant of
    /// its slot, and no `$`, `new.` or `old.` names anything.
    #[cfg(feature = "statements")]
    scheduled: bool,
    /// A webhook consumer's condition or its `check` and body.
    #[cfg(feature = "statements")]
    hooked: Hooked,
}

#[cfg(feature = "statements")]
impl Names {
    /// A signature's: no row's, no slot's and no event's.
    fn of(params: &[fennec_core::named::Param], claims: &[fennec_core::named::Claim]) -> Names {
        let params_and_claims = (params.iter().map(|p| &p.ty)).chain(claims.iter().map(|c| &c.ty));
        Names {
            params: params.iter().map(|p| p.name.clone()).collect(),
            claims: claims.iter().map(|c| c.name.clone()).collect(),
            tests: params_and_claims.map(|t| *t == DataType::Bool).collect(),
            bound: None,
            scheduled: false,
            hooked: Hooked::No,
        }
    }
}

/// Where a webhook consumer is being read, if one is.
#[cfg(feature = "statements")]
#[derive(Clone, Copy, PartialEq)]
enum Hooked {
    No,
    /// Its condition: a name is `event.<path>` or `hook.event`, read
    /// against the event, and no `$` names anything.
    Condition,
    /// Its `check` and its body: a name is a field's, as anywhere, its
    /// parameters by name or place, and no claim, `new.` or `old.`.
    Body,
}

/// What a bound statement's `new.<field>` and `old.<field>` are read by.
#[cfg(feature = "statements")]
struct Bound {
    /// The events it is bound to (`Binding::INSERT`, ...): `old.` where
    /// one is `insert` and `new.` where one is `del` are refused.
    events: u8,
    /// Reading its condition, where each stays the row's field, bound to
    /// the collection as a filter is, and a bare name is refused; else its
    /// body, where each is a place.
    condition: bool,
    /// The body's places, in the order they first appear.
    places: Vec<fennec_core::named::Place>,
}

pub fn parse(src: &str) -> Result<Vec<Statement>> {
    statements(src, tokenize(src)?, false, Noting::off()).map(|(s, _)| s)
}

/// [`parse`], and the places the text names of a list handed over with it,
/// which the list is held to ([`crate::held`]). A definition's are its calls',
/// numbered in its own body, and none of them the text's.
pub fn parse_naming(src: &str) -> Result<(Vec<Statement>, Params)> {
    let toks = tokenize(src)?;
    #[cfg_attr(not(feature = "statements"), allow(unused_mut))]
    let mut named = named_in(&toks);
    let (stmts, _) = statements(src, toks, false, Noting::off())?;
    #[cfg(feature = "statements")]
    if named.highest > 0 && stmts.iter().any(defines) {
        named = named_in(&beside_definitions(src, &stmts)?);
    }
    Ok((stmts, named))
}

/// [`parse_one`], and the places it names as [`parse_naming`] counts them:
/// what a server keeps of a text.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
pub fn parse_one_naming(src: &str) -> Result<(Statement, Params)> {
    let (stmts, named) = parse_naming(src)?;
    Ok((one(stmts)?, named))
}

/// The places a condition alone names, as [`parse_naming`] counts a text's:
/// what is read of a request's `where`, and of an agent's filter.
#[cfg(not(target_arch = "wasm32"))]
pub fn named(src: &str) -> Result<Params> {
    Ok(named_in(&tokenize(src)?))
}

/// The places a text names of its list, each as often as it is written: the
/// two counts of [`parse_naming`] do not say which one a text leaves out.
/// `stmts` are the text's, whose definitions name none of it.
pub fn places(src: &str, stmts: &[Statement]) -> Result<Vec<usize>> {
    #[cfg(feature = "statements")]
    if stmts.iter().any(defines) {
        let toks = beside_definitions(src, stmts)?;
        return Ok(toks.iter().filter_map(place).collect());
    }
    #[cfg(not(feature = "statements"))]
    let _ = stmts;
    Ok(tokenize(src)?.iter().filter_map(place).collect())
}

/// Whether `s` is a definition, whose `$n` are its calls'.
#[cfg(feature = "statements")]
fn defines(s: &Statement) -> bool {
    matches!(s, Statement::CreateStatement(_))
}

fn place(t: &Token) -> Option<usize> {
    match t.tok {
        Tok::Param(i) => Some(i),
        _ => None,
    }
}

/// The places `toks` name: off the tokens, a word each, where a walk of the
/// trees (`Statement::max_param`) was 2.6 KB of the browser module.
fn named_in(toks: &[Token]) -> Params {
    let places = || toks.iter().filter_map(place);
    let (mut run, mut highest, mut past) = (0usize, 0usize, 0usize);
    #[cfg(not(target_arch = "wasm32"))]
    let mut first = 0u32;
    for i in places() {
        highest = highest.max(i.saturating_add(1));
        #[cfg(not(target_arch = "wasm32"))]
        if i < u32::BITS as usize {
            first |= 1 << i;
        }
        // Counts of the text's tokens, which a `usize` holds.
        #[allow(clippy::arithmetic_side_effects)]
        if i > run {
            past += 1;
        } else if i == run {
            run += 1;
        }
    }
    // Named in turn, as in most texts, that is all. Else every place past
    // them was counted, so the first left out is among as many: `$4294967295`
    // asks for no more room than the text has tokens.
    if highest > run {
        let mut seen = vec![false; past];
        for i in places() {
            let at = i.checked_sub(run).and_then(|at| seen.get_mut(at));
            if let Some(at) = at {
                *at = true;
            }
        }
        run = run.saturating_add(seen.iter().take_while(|s| **s).count());
    }
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    Params {
        run: count(run),
        highest: count(highest),
        #[cfg(not(target_arch = "wasm32"))]
        first,
    }
}

/// The tokens of a text's statements but its definitions', each off its own
/// text: a definition's `$n` are its calls'.
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn beside_definitions(src: &str, stmts: &[Statement]) -> Result<Vec<Token>> {
    let mut toks = Vec::new();
    for ((from, to), s) in spans(src)?.into_iter().zip(stmts) {
        if !defines(s) {
            toks.extend(tokenize(src.get(from..to).unwrap_or_default())?);
        }
    }
    Ok(toks)
}

/// [`parse_one`], and the lists of numbers its `put`'s documents give a
/// field read into a vector, as written beside ([`Listing`]): what a server
/// reads a text too long to keep with (`api::parse_query`). A `put` or an
/// `insert` is read as [`parse_one`] reads it, the lexer keeping each
/// list's numbers as written as it reads them ([`crate::lexer::Kept`]); any
/// other statement is [`parse_one`]'s, with no lists. Either's names the
/// places it names too ([`Listing::named`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn parse_one_listing(src: &str) -> Result<(Statement, Listing)> {
    let head = src.trim_start().as_bytes();
    let word = |w: &[u8]| head.len() > w.len() && head[..w.len()].eq_ignore_ascii_case(w);
    if !(word(b"put") || word(b"insert")) {
        let (stmt, named) = parse_one_naming(src)?;
        let listing = Listing {
            named,
            ..Listing::default()
        };
        return Ok((stmt, listing));
    }
    let (toks, kept) = crate::lexer::tokenize_kept(src)?;
    let named = named_in(&toks);
    let noting = Noting {
        on: true,
        ..Noting::off()
    };
    let (stmts, noting) = statements(src, toks, false, noting)?;
    let listing = Listing {
        whole: noting.unnoted == 0,
        kept,
        named,
    };
    Ok((one(stmts)?, listing))
}

/// `stmt`, the statement [`parse_one_listing`] read from a text with
/// `listing`, made the one [`parse_exact`] reads the text as: each of its
/// documents' lists, in their order, the lexer's next as written. `false`,
/// `stmt` as it was, where the listing is not whole or `stmt` is not the
/// `put` it was read with, for [`parse_exact`] to read the text instead.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_listed(stmt: &mut Statement, listing: &mut Listing) -> bool {
    let Statement::Put { docs, .. } = stmt else {
        return false;
    };
    if !listing.whole {
        return false;
    }
    for (_, e) in docs.iter_mut().flatten() {
        if let Expr::Lit(Value::Vector(quick)) = e {
            *e = Expr::Lit(Value::List(listing.kept.next(quick)));
        }
    }
    true
}

/// [`parse`], every list of numbers kept as written -- integers integers,
/// decimals the `f64`s they say -- rather than read into a vector's `f32`s:
/// what a json field is handed. A vector field takes such a list a number
/// at a time, which is slower than the vector [`parse`] makes, so a text is
/// read so only where [`parse_for`] finds a json field given one.
pub fn parse_exact(src: &str) -> Result<Vec<Statement>> {
    let (toks, _listed) = crate::lexer::tokenize_values(src)?;
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut noting = Noting::off();
    #[cfg(not(target_arch = "wasm32"))]
    {
        noting.listed = _listed;
    }
    statements(src, toks, true, noting).map(|(s, _)| s)
}

/// `src` parsed for `db`: [`parse`], read again by [`parse_exact`] where a
/// statement hands a json field of `db` a list of numbers, or compares one
/// with a path into it (`Database::exactly`). A statement with no list of
/// numbers costs the walk of its literals, and one into a collection with
/// no json field a look at its fields.
pub fn parse_for(db: &Database, src: &str) -> Result<Vec<Statement>> {
    let stmts = parse(src)?;
    match stmts
        .iter()
        .any(|s| s.reads_vectors() && db.exactly(s).text)
    {
        true => parse_exact(src),
        false => Ok(stmts),
    }
}

/// [`parse_for`], of a single statement.
pub fn parse_one_for(db: &Database, src: &str) -> Result<Statement> {
    one(parse_for(db, src)?)
}

/// Inlined into each caller natively: called out of line, a `put` of 1 000
/// 128-dim rows parsed 1.4% slower (8.27 -> 8.39 ms) than with the body in
/// `parse`; the browser module keeps one copy.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(not(feature = "statements"), allow(unused_variables))]
fn statements(
    src: &str,
    toks: Vec<Token>,
    exact: bool,
    noting: Noting,
) -> Result<(Vec<Statement>, Noting)> {
    let mut p = Parser::new(src, toks, exact, noting);
    let mut out = Vec::new();
    while !p.ended() {
        #[cfg(feature = "statements")]
        let first = p.i;
        // In a Durable Object's module, whose reserve is less than the list
        // doubled past some thousands of statements.
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        fennec_core::engine::one_more(&mut out)?;
        // Pushed first and its text filled in place, so a statement is moved
        // once, as before named statements: the corpus parses in main's time.
        out.push(p.statement()?);
        p.settled()?;
        #[cfg(feature = "statements")]
        if let Some(Statement::CreateStatement(d)) = out.last_mut() {
            let (from, to) = (p.byte(p.toks[first].pos), p.byte(p.toks[p.i].pos));
            d.text = definition_text(src.get(from..to).unwrap_or_default());
        }
    }
    if out.is_empty() {
        return Err(Error::Query("empty query".into()));
    }
    Ok((out, p.noting))
}

/// A definition's own text of `text`, from its first token to the token
/// after it: less the white space and `;` before that token. Out of line, and
/// only for a definition: a text holding none slices nothing.
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn definition_text(text: &str) -> String {
    text.trim_end_matches(|c: char| c == ';' || c.is_whitespace())
        .to_string()
}

/// Where each statement of `src` is, in bytes: its text runs from its
/// first token to the next statement's, a `;` between them included. A
/// sync replica sends a server each write of a text on its own line of a
/// `/batch`, as written -- the parser's own reading of where one ends,
/// rather than a split on `;`, which a string holding one would cut. In
/// characters, as a token's position counts, a text holding a letter
/// outside ASCII had its second statement sliced a byte early and its
/// first cut short. Unused by the browser module, whose link leaves it
/// out.
pub fn spans(src: &str) -> Result<Vec<(usize, usize)>> {
    let r = reading(src);
    let mut out = r.whole;
    match r.rest {
        Rest::Nothing => {}
        Rest::Last(at, _) => out.push((at, src.len())),
        Rest::Refused(r) => return Err(r.error),
    }
    Ok(out)
}

/// A text as a reader taking it a line at a time finds it -- the shell,
/// which runs a statement once nothing after it can still go on with it.
/// A statement has no end of its own: `get notes select body` is whole,
/// and so is it with `where topic = 4` on the next line, so a statement
/// is whole once a `;` or another statement follows it, and the last may
/// yet take more. Unused by the browser module, whose link leaves it out.
#[derive(Debug, PartialEq)]
pub struct Reading {
    /// The statements read whole, each the bytes from its first token to
    /// the next statement's, as [`spans`] gives them.
    pub whole: Vec<(usize, usize)>,
    /// What follows them.
    pub rest: Rest,
    /// Whether the text's end decided which statement the last one is
    /// (`left_open`): `describe statement` is the collection `statement`'s
    /// description alone and a named statement's with a name on the next
    /// line. A reader a line at a time waits for the next line before it
    /// runs one, whatever its kind.
    pub open: bool,
}

/// What a [`Reading`] ends in.
#[derive(Debug, PartialEq)]
pub enum Rest {
    /// White space, comments and `;`s alone.
    Nothing,
    /// A statement read whole up to the end of the text, from this byte:
    /// a next line may go on with it -- `where`, `order`, `and` -- or
    /// begin another, which says it was whole.
    Last(usize, Box<Statement>),
    /// A statement refused, so far as the text goes.
    Refused(Refusal),
}

/// A statement refused, so far as the text goes: whether the refusal
/// stands is for what comes after to say ([`Refusal::stands`]).
#[derive(Debug, PartialEq)]
pub struct Refusal {
    /// Where the text refused begins, in bytes. Where what was refused
    /// begins no statement -- an unknown command, `where` on a line of its
    /// own, a clause written past a `;` -- it may go on with the statement
    /// before it: that statement is refused with it, since run alone it
    /// could be a write wider than the one written (`del notes`, then
    /// `wher id = 3`; `del notes; where id = 3`).
    pub at: usize,
    /// Where what begins no statement is, in bytes, when that is what was
    /// refused.
    pub begins: Option<usize>,
    /// Where the parser stood as it refused, in bytes: the place the
    /// error's `position` names, which a reader that lets go of the text
    /// before `at` moves with the rest, as the error's words cannot be.
    pub place: usize,
    /// How many tokens from `at` on the parser had stepped past by there.
    pub read: usize,
    pub error: Error,
    /// Refused at the end of the text: what comes after may make it read.
    pub end: bool,
    /// How much of its body the text holds, where a definition is refused.
    pub body: Body,
}

/// How much of a refused definition's body a text holds ([`body_of`]), which
/// is what the lines after the text are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Body {
    /// All of it; or what was refused defines nothing.
    Whole,
    /// Its body has not begun: the lines to come are its own.
    Open,
    /// Its `begin` has no `end` yet, and so they are.
    Begun,
    /// None of it: another statement begins on a line of its own before its
    /// `as` does.
    Missing,
}

impl Body {
    /// Whether the lines to come are the body's.
    pub fn is_open(self) -> bool {
        matches!(self, Body::Open | Body::Begun)
    }
}

impl Refusal {
    /// Whether this refusal stands whatever follows: `later`, the same
    /// text read with more after it, is refused where this one was, for
    /// the same reason, and not at its end. A refusal at the end is placed
    /// at the token after the one refused (a `limit "x"` past the `"x"`),
    /// which more text moves, so its words are compared without the
    /// position they lead with; one before the end keeps its place, or the
    /// same check refusing the next item would stand for the one before --
    /// `select topic + 1` answers under no name until `as a`, and then
    /// `topic + 2` until `as b`, each line a refusal of the same words. A
    /// refusal at the end of `later` never stands, since a line more may
    /// go on with it.
    ///
    /// One that says what it found there found the end, and the later one
    /// the first word after it: `expected `(`, found end of input` and then
    /// `` found `insert` `` are one refusal, where `later` refused that very
    /// token, still before it or just past it. Held to be two, the refusal
    /// never stood, and the statement on the next line was taken for a part
    /// of the refused one and dropped without a word.
    ///
    /// A definition's stands once its body has ended, whatever it was
    /// refused for: the lines of the body are no statements to run.
    pub fn stands(&self, later: &Refusal) -> bool {
        let next = later.read.wrapping_sub(self.read) <= 1;
        let whole = !self.body.is_open() || later.body == Body::Missing;
        whole && self.again(later, self.end && next)
    }

    /// Whether `more`, the lines read since this refusal's text, are its
    /// body's and leave it as it is, with no need to read it all again: a
    /// `begin` ends at an `end` alone. Read again at each line, 4 000 lines
    /// after a definition with no `end` took the shell minutes.
    pub fn goes_on(&self, more: &str) -> bool {
        self.body == Body::Begun && !ends(more)
    }

    /// Whether `later` is this refusal again, not at its end; `found`: what
    /// each says it found aside.
    fn again(&self, later: &Refusal, found: bool) -> bool {
        let same = match (&self.error, &later.error) {
            (Error::Query(a), Error::Query(b)) => {
                let (a, b) = (unplaced(a), unplaced(b));
                a == b || found && unfound(a) == unfound(b)
            }
            (a, b) => a == b,
        };
        same && !later.end
            && self.at == later.at
            && self.begins == later.begins
            && (self.end || self.place == later.place)
    }

    /// Whether this refusal of `src` stands with no next line to ask -- a
    /// line typed, the shell waiting on its user. One before the end does.
    /// One at the end stands where a line more that most statements go on
    /// with, `limit 1`, leaves it standing ([`Self::stands`]): what the end
    /// refused moves with it -- a clause not finished, a check of the whole
    /// statement such as `match` and `near` with no `fuse` -- and a refusal
    /// of what was read, placed past it at the end, does not (`limit "x"`,
    /// `@foo`). A check a next line could satisfy and `limit` cannot -- an
    /// item with no `as` yet, `select a, b` before its `from` -- stands, as
    /// it did when the shell ran each line. What the end was found for is
    /// the next line's to give: `get t where 1` waits for its `= a`. A
    /// definition's waits for its body, wherever it was refused.
    pub fn stands_alone(&self, src: &str) -> bool {
        if self.body.is_open() {
            return false;
        }
        if !self.end {
            return true;
        }
        match reading(&format!("{src}\nlimit 1")).rest {
            Rest::Refused(later) => self.again(&later, false),
            _ => false,
        }
    }
}

/// An error's words past the `position N: ` the parser leads them with.
/// Its digits counted rather than split at `: `, which took the searcher
/// for a pattern of several bytes, 1 KB of the shell.
fn unplaced(m: &str) -> &str {
    let Some(r) = m.strip_prefix("position ") else {
        return m;
    };
    let n = r.bytes().take_while(u8::is_ascii_digit).count();
    match r.get(n..).and_then(|w| w.strip_prefix(": ")) {
        Some(w) if n > 0 => w,
        _ => m,
    }
}

/// An error's words before what they say was found, which they end with:
/// `; found end of input`, `` , found `insert` ``.
fn unfound(m: &str) -> &str {
    let found = m.as_bytes().windows(6).rposition(|w| w == b"found ");
    found.and_then(|i| m.get(..i)).unwrap_or(m)
}

/// The byte of `src` an error's `position N: ` names, a character's count.
fn placed(src: &str, error: &Error) -> Option<usize> {
    let Error::Query(m) = error else { return None };
    let n = m.strip_prefix("position ")?.split(':').next()?;
    let n = usize::try_from(fennec_core::num::parse_i64(n)?).ok()?;
    let at = src.char_indices().nth(n);
    Some(at.map_or(src.len(), |(i, _)| i))
}

/// What [`Reading`] finds `src` to be.
pub fn reading(src: &str) -> Reading {
    let mut r = match tokenize(src) {
        Ok(toks) => read_tokens(src, toks),
        Err(error) => unlexed(src, error),
    };
    if let Rest::Refused(f) = &mut r.rest {
        let place = f.place.saturating_sub(f.at);
        f.body = body_of(src.get(f.at..).unwrap_or_default(), place);
    }
    r
}

/// The words a field's name may follow, `end` among them: `order end`.
#[cfg(feature = "statements")]
const NAMING: [&str; 25] = [
    "where",
    "order",
    "by",
    "group",
    "having",
    "near",
    "match",
    "rerank",
    "facet",
    "lookup",
    "returning",
    "distinct",
    "and",
    "or",
    "not",
    "like",
    "has",
    "between",
    "on",
    "from",
    "into",
    "when",
    "then",
    "else",
    "as",
];

/// A word outside strings, brackets and comments, a `;`, or `(` for what a
/// string or a bracket holds.
#[cfg(feature = "statements")]
struct Word<'a> {
    at: usize,
    is: &'a str,
    /// The first of its line.
    leads: bool,
    /// After an operator, a comma or a `$`, whose word it is.
    joined: bool,
}

/// The words of `text`, read with no token made: the lexer may be what
/// refused it.
#[cfg(feature = "statements")]
fn words_of(text: &str) -> Vec<Word<'_>> {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = Vec::new();
    let mut gate = crate::lexer::Unclosed::default();
    let (mut at, mut leads, mut joined) = (0usize, true, false);
    // A word and the character after it at a time.
    for piece in text.split_inclusive(|c| !part(c)) {
        let outside = gate.is_outside();
        gate.feed(piece);
        let is = piece.trim_end_matches(|c| !part(c));
        let past = piece.chars().next_back().filter(|c| !part(*c));
        let mark = match past {
            Some(';') => ";",
            _ if gate.is_open() => "(",
            _ => "",
        };
        for is in [is, mark] {
            if outside && !is.is_empty() {
                words.push(Word {
                    at,
                    is,
                    leads,
                    joined,
                });
                (leads, joined) = (false, false);
            }
        }
        at = at.saturating_add(piece.len());
        leads |= past == Some('\n') && gate.is_outside();
        // Not a `-` or a `#`, which may begin a comment.
        joined |= outside
            && !gate.is_open()
            && past.is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | '-' | '#'));
    }
    words
}

/// Whether `text` has an `end`, which a `begin` before it may end at.
#[cfg(feature = "statements")]
fn ends(text: &str) -> bool {
    let end = |w: &Word| w.is.eq_ignore_ascii_case("end");
    words_of(text).iter().any(end)
}

/// How much of its body `text` holds, where a definition that it begins with
/// is refused at byte `place`. The lines after an open one are its own,
/// whatever it was refused for. Read as statements they ran on the rows
/// themselves: `del b where true`, two lines under a misspelt `where`, and
/// the whole body of a definition whose `as` was forgotten, where the parser
/// stands at the body's first word. A routine or a trigger of SQL's, refused
/// at its name, has a body too, and so has whatever `as begin` stands in, its
/// `create` misspelt.
///
/// Which `end` is the body's the words about it say -- a `case` ends with
/// one, and a field may be named so -- and one in doubt is taken for none:
/// taken for the body's, it left the lines after it to run.
#[cfg(feature = "statements")]
fn body_of(text: &str, place: usize) -> Body {
    let words = words_of(text);
    let is = |w: Option<&Word>, what: &str| w.is_some_and(|w| w.is.eq_ignore_ascii_case(what));
    let named = match is(words.get(1), "or") {
        true => 3,
        false => 1,
    };
    let routine = |w: &Word| among(w.is, &["function", "procedure", "trigger", "event"]);
    let sql = words.get(named).is_some_and(routine);
    let defines = is(words.first(), "create") && (sql || is(words.get(named), "statement"));
    let name = words.get(named.saturating_add(1)).map_or("", |w| w.is);
    // Past its name, which may be any word.
    let head = match defines {
        true => named.saturating_add(2),
        false => 0,
    };
    // Something stood where its body would, which it is unless a `begin`
    // comes; and inside `begin`, the `case`s and blocks with no `end` yet.
    let (mut stood, mut begun) = (false, None::<usize>);
    for (i, w) in words.iter().enumerate().skip(head) {
        let before = i.checked_sub(1).and_then(|i| words.get(i));
        let after = words.get(i.saturating_add(1));
        let Some(inner) = &mut begun else {
            let (command, body) = (is_command(w.is), is(before, "as"));
            // `begin`, or a word that stands for it, misspelt: one that a
            // statement follows, which the next line may say.
            let other = defines && body && !command && !w.joined && !matches!(w.is, ";" | "(");
            let begin = match after {
                None if other => break,
                Some(a) if other => is_command(a.is) && !is(after, "begin"),
                _ => is(Some(w), "begin") && (defines || body),
            };
            // A head may name a write: `after insert`.
            let writes = ["after", "before", "for", "of", "or"];
            let listed = w.joined || before.is_some_and(|b| among(b.is, &writes));
            if begin {
                begun = Some(0);
            } else if defines && (body && !sql || command && !listed) {
                // SQL's `as` may lead to a `declare`, and a trigger's head
                // end with no body, at its `;`.
                let headed = sql && !stood && !is(before, ";");
                if body || !w.leads || w.at == place || headed {
                    stood = true;
                } else {
                    return match stood {
                        true => Body::Whole,
                        false => Body::Missing,
                    };
                }
            }
            continue;
        };
        if among(w.is, &["case", "begin"]) {
            // SQL's statement ends with an `end case`.
            if !is(before, "end") {
                *inner = inner.saturating_add(1);
            }
        } else if is(Some(w), "end") {
            // Oracle's names what it ends, and PostgreSQL's `$$` may follow.
            let last = after.is_none_or(|a| a.leads || a.joined || a.is == ";" || is(after, name));
            let field =
                |b: &Word| among(b.is, &NAMING) || is_command(b.is) && !is(Some(b), "begin");
            match inner.checked_sub(1) {
                Some(n) => *inner = n,
                None if last && !w.joined && !before.is_some_and(field) => return Body::Whole,
                None => {}
            }
        }
    }
    match is(words.last(), "as") || defines && !stood {
        _ if begun.is_some() => Body::Begun,
        true => Body::Open,
        false => Body::Whole,
    }
}

/// A build with no named statement refuses each at its first word.
#[cfg(not(feature = "statements"))]
fn body_of(_: &str, _: usize) -> Body {
    Body::Whole
}

#[cfg(not(feature = "statements"))]
fn ends(_: &str) -> bool {
    true
}

/// A text the lexer refuses, read up to the token it refused: what stands
/// whole before it is whole, and the statement it stands in, or may go on
/// with, is refused with it, as where the parser refuses one. Refused whole,
/// a date with no quotes in one `insert` took the `insert` waiting before it
/// along, and named itself alone.
fn unlexed(src: &str, error: Error) -> Reading {
    // Only an open string is cut short by its end.
    let end = matches!(&error, Error::Query(m) if m.ends_with(crate::lexer::UNTERMINATED));
    let refused = |at, begins, place| {
        Rest::Refused(Refusal {
            at,
            begins,
            place,
            read: 0,
            error: error.clone(),
            end,
            body: Body::Whole,
        })
    };
    // Up to the word its place is in or ends, since the token may begin
    // before it: a path does before its quoted key, `event."type`. An escape
    // is refused inside its string, which the text up to it leaves open: up
    // to the string, then, each time a shorter text. A refusal that names no
    // place, a request's budget spent among them, is the text's.
    let place = placed(src, &error);
    let mut to = place;
    let read = loop {
        let Some(before) = to.and_then(|n| src.get(..n)) else {
            break None;
        };
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
        let before = before.trim_end_matches(word);
        match tokenize(before) {
            Ok(toks) => break Some((before.len(), read_tokens(before, toks))),
            Err(e) => to = placed(before, &e).filter(|n| *n < before.len()),
        }
    };
    let place = place.unwrap_or_default();
    let Some((to, mut r)) = read else {
        return Reading {
            whole: Vec::new(),
            rest: refused(0, None, place),
            open: false,
        };
    };
    let (at, begins) = match &r.rest {
        // Refused before that token, whatever it is.
        Rest::Refused(f) if !f.end => return r,
        Rest::Refused(f) => (f.at, f.begins),
        Rest::Last(at, _) => (*at, Some(to)),
        Rest::Nothing => match r.whole.pop() {
            Some((at, _)) => (at, Some(to)),
            None => (0, None),
        },
    };
    r.open = false;
    r.rest = refused(at, begins, place);
    r
}

/// [`reading`], of the text's tokens.
fn read_tokens(src: &str, toks: Vec<Token>) -> Reading {
    let mut p = Parser::new(src, toks, false, Noting::off());
    // In characters, as tokens are placed: each statement read whole, by
    // where it starts, and the one just read, which what follows decides,
    // with whether the end of the text cut its SQL list short and whether
    // a `;` ended it. Ended, it is whole where the text ends or a statement
    // begins after it, and is held back still by a word that begins none:
    // `del notes; where id = 3` on one line is refused, as `-c` and
    // `POST /query` refuse it, where pushed as whole at its `;` it was
    // every row's delete. Beside where it starts, its first token.
    let mut whole: Vec<usize> = Vec::new();
    let mut last: Option<((usize, usize), Statement, bool, bool)> = None;
    let mut open = false;
    let rest = loop {
        if p.semis() {
            if let Some((.., ended)) = &mut last {
                *ended = true;
            }
        }
        if p.at_eof() {
            break match last {
                Some(((at, _), _, _, true)) => {
                    whole.push(at);
                    Rest::Nothing
                }
                Some(((at, _), s, cut, _)) => {
                    open = cut && left_open(&s);
                    Rest::Last(at, Box::new(s))
                }
                None => Rest::Nothing,
            };
        }
        let (start, first) = (p.pos(), p.i);
        p.cut = false;
        match p.statement().and_then(|st| p.settled().map(|_| st)) {
            Ok(s) => {
                let before = last.replace(((start, first), s, p.cut, false));
                whole.extend(before.map(|((at, _), ..)| at));
            }
            Err(error) => {
                // A text noted is refused at its own place.
                p.i = p.apart.checked_sub(1).unwrap_or(p.i);
                let mut end = p.at_eof() || p.cut;
                let begins = (p.i == first).then_some(start);
                let (at, from) = match (begins, last.take()) {
                    (Some(_), Some((at, _, cut, _))) => {
                        end |= cut;
                        at
                    }
                    (_, before) => {
                        whole.extend(before.map(|((at, _), ..)| at));
                        (start, first)
                    }
                };
                break Rest::Refused(Refusal {
                    at,
                    begins,
                    place: p.pos(),
                    // From the statement's first token, which the parser
                    // stands at or past: a refusal goes back to a token of
                    // its own statement at the furthest.
                    read: p.i.wrapping_sub(from),
                    error,
                    end,
                    body: Body::Whole,
                });
            }
        }
    };
    // The places in bytes, which a caller slices the text by: walked once,
    // in order, a character counted at each byte that begins one.
    let b = src.as_bytes();
    let (mut chars, mut to) = (0usize, 0usize);
    let mut bytes = |at: usize| -> usize {
        while to < b.len() && (chars < at || b[to] & 0xC0 == 0x80) {
            // `to` below the text's length, the loop's test, and `chars`
            // the bytes before it that begin a character, at most `to`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                chars += usize::from(b[to] & 0xC0 != 0x80);
                to += 1;
            }
        }
        to
    };
    let whole: Vec<usize> = whole.into_iter().map(&mut bytes).collect();
    let rest = match rest {
        Rest::Nothing => Rest::Nothing,
        Rest::Last(at, s) => Rest::Last(bytes(at), s),
        Rest::Refused(r) => {
            let at = bytes(r.at);
            let begins = r.begins.map(&mut bytes);
            let place = bytes(r.place);
            Rest::Refused(Refusal {
                at,
                begins,
                place,
                ..r
            })
        }
    };
    let next = match &rest {
        Rest::Nothing => src.len(),
        Rest::Last(at, _) => *at,
        Rest::Refused(r) => r.at,
    };
    let ends = whole.iter().skip(1).copied().chain([next]);
    Reading {
        whole: whole.iter().copied().zip(ends).collect(),
        rest,
        open,
    }
}

/// Parses a single statement; errors when there is more than one.
pub fn parse_one(src: &str) -> Result<Statement> {
    one(parse(src)?)
}

/// What an expression reads, a bit each ([`Parser::reads`]): a field of the
/// row, a claim of the caller's token, any other parameter. None, and it is
/// one value whoever asks and whatever the row.
const FIELD: u8 = 1;
const CLAIM: u8 = 2;
const PARAM: u8 = 4;

/// Whether `s`, read whole at the text's end with the end marked
/// (`Parser::cut`), is another statement with a word more: `describe
/// statement` is the collection `statement`'s description, and a named
/// statement's with its name on the next line. Not every mark: most are
/// left by a reading tried and dropped (`get notes count` tries SQL's list
/// first), and a read the next line may go on with runs at Enter all the
/// same -- its `where` begins no statement, and says so.
fn left_open(s: &Statement) -> bool {
    cfg!(feature = "statements")
        && matches!(s, Statement::Describe(n) if n.eq_ignore_ascii_case("statement"))
}

/// Whether a statement begins with `w` ([`COMMANDS`], [`NAMED_COMMANDS`]).
#[cfg(feature = "statements")]
fn is_command(w: &str) -> bool {
    among(w, &COMMANDS) || among(w, &NAMED_COMMANDS)
}

/// Whether `w` is one of `words`, its case aside: one loop for every list
/// a word is looked for in, where each list's `iter().any(..)` was a copy
/// of its own.
#[inline(never)]
pub(crate) fn among(w: &str, words: &[&str]) -> bool {
    words.iter().any(|k| w.eq_ignore_ascii_case(k))
}

/// `new.<field>` or `old.<field>`, a bound statement's row read: whether
/// it is `old.`, and the field. `new` and `old` are words, read in any
/// case as every word of the language is, so PostgreSQL's `NEW.total` is
/// `new.total` -- one spelling read and the others bare names would let
/// `Old.a` slip past an `after insert`'s rule as a field; refusing them
/// would refuse the spelling SQL writes. The field keeps its case.
#[cfg(feature = "statements")]
fn row_field(name: &str) -> Option<(bool, &str)> {
    let (row, field) = name.split_once('.')?;
    if row.eq_ignore_ascii_case("new") {
        Some((false, field))
    } else if row.eq_ignore_ascii_case("old") {
        Some((true, field))
    } else {
        None
    }
}

/// What `path` -- a name, or a path with a quoted key -- names of a
/// webhook's event: a path into its body past `event`, in any case, its
/// keys as written (none for the body whole), or the hook's own `hook.id`,
/// `hook.at` and `hook.event`; `Err(true)` for any other `hook.` value,
/// `Err(false)` for a name naming neither. The one reading of a
/// parameter's `from` and a condition's names, which ask the rest of
/// `MAX_PATH_KEYS`, `*` and an empty key of the tree
/// (`named::source_refused`, `named::hook_condition_refused`).
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn event_part(path: &str) -> std::result::Result<fennec_core::named::Source, bool> {
    use fennec_core::named::Source;
    // Its words in lower case, its keys as written.
    let lower = path.to_ascii_lowercase();
    Ok(match lower.as_str() {
        "event" => Source::Event(String::new()),
        "hook.id" => Source::HookId,
        "hook.at" => Source::HookAt,
        "hook.event" => Source::HookEvent,
        l if l.starts_with("event.") => Source::Event(path.get(6..).unwrap_or_default().into()),
        l => return Err(l == "hook" || l.starts_with("hook.")),
    })
}

/// What `new.<field>` or `old.<field>` in a webhook consumer is refused
/// with: an event runs it, and no write.
#[cfg(feature = "statements")]
#[cold]
fn hooked_row(name: &str) -> String {
    format!(
        "`{name}`: a webhook consumer runs on an event and no write, so no row is new or old -- \
         it reads the event through its parameters, `$id text from event.data.object.id`"
    )
}

/// How many items a list holds, a select's fields or what it works out.
fn items(project: &Option<Vec<String>>, aggregate: &[Column]) -> usize {
    match (project, aggregate.len()) {
        (Some(p), 0) => p.len(),
        (_, n) => n,
    }
}

/// How many items the list a key names one of by its place holds, counted
/// only for a refusal's words; `None` for a clause with no list.
type Listed<'l> = Option<&'l dyn Fn() -> usize>;

/// What `new.<field>` or `old.<field>` in a scheduled statement is refused
/// with: no write runs it, so no row is new or old.
#[cfg(feature = "statements")]
#[cold]
fn scheduled_row(name: &str) -> String {
    format!(
        "`{name}`: a scheduled statement runs on no write, so no row is new or old -- it reads \
         the data, `now()` and `slot()`"
    )
}

/// The names [`Parser::fields_once`] met, hashed as an index's keys are: by a
/// number drawn at random, a Durable Object's module's by its host, whose
/// callers write them.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
type Met<'a> = std::collections::HashSet<&'a str, fennec_core::maps::Keys>;

/// Room for `n` names more in `met`, or the statement refused before it runs
/// where a Durable Object's memory has none.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
fn takes(met: &mut Met, n: usize) -> Result<()> {
    met.try_reserve(n)
        .map_err(|_| fennec_core::engine::refused())
}

/// Why a call's argument is no value, if it is not: it reads no row, so it
/// names no field and holds no query.
#[cfg(feature = "statements")]
fn not_a_value(e: &Expr) -> Option<String> {
    let mut fields = Vec::new();
    e.referenced_fields(&mut fields);
    if let Some(f) = fields.first() {
        return Some(format!(
            "an argument is a value -- a literal, a parameter, an expression of them -- and \
             `{f}` names a field: a text in quotes"
        ));
    }
    e.has_subquery()
        .then(|| "an argument is a value, and reads no collection".to_string())
}

/// Whether a text `~` is handed reads as a regular expression: anchored
/// (`^a`, `a$`) or holding `.*` or `.+`, which a text searched for as
/// written seldom does. Narrow on purpose: `[draft]` and `a.b` are text
/// people search for.
fn regex_like(t: &str) -> bool {
    let b = t.as_bytes();
    // The last byte by its pattern, with no sum: compared as an
    // `Option<&u8>`, the browser module called `PartialEq`'s out of line.
    (b.len() > 1 && (b[0] == b'^' || matches!(b.last(), Some(b'$'))))
        || b.windows(2)
            .any(|w| w[0] == b'.' && matches!(w[1], b'*' | b'+'))
}

/// `select city group city`: a list of the keys alone, each group's set of
/// values once -- SQL's `group by city` with no aggregate, and `select
/// distinct city`. Its items are the aggregating list's, held to the keys
/// as one is.
#[inline(never)]
fn keys_alone(sel: &mut Select) {
    if sel.group.is_empty() || !sel.aggregate.is_empty() || !sel.marks.is_empty() {
        return;
    }
    if let Some(names) = sel.project.take() {
        items_alone(sel, names);
    }
}

/// The items `names` answer, as a list that aggregates holds them: a field, or
/// what the list works out. Those are taken as they come, in the list's own
/// order: looked for among all of them, and taken out from under the rest,
/// 40 000 were 1.6 billion moved.
fn items_alone(sel: &mut Select, names: Vec<String>) {
    let mut worked = std::mem::take(&mut sel.computed).into_iter().peekable();
    for name in names {
        crate::walked(1);
        let expr = match worked.next_if(|c| c.name == name) {
            Some(c) => c.expr,
            None => Expr::Field(name.clone()),
        };
        sel.aggregate.push(Column { expr, name });
    }
}

/// pgvector's text of a vector, `[1, 2.5, 3]`, or why it is none: a number
/// past a float's range named as every reader names one -- but in a stored
/// definition's text, which reads it as it did (`crate::stored_float`): the
/// SQL holding it is read at the open, and a definition stored with `<#>
/// '[1, 1e400]'` was marked broken.
#[inline(never)]
fn pgvector_text(t: &str) -> std::result::Result<Vec<f32>, String> {
    let bad = || "a vector written as text is pgvector's `'[1, 2, 3]'`".to_string();
    let inner = t
        .trim_ascii()
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'));
    let mut out = Vec::new();
    for n in inner.ok_or_else(bad)?.split(',') {
        let n = n.trim_ascii();
        match fennec_core::num::read_f64(n) {
            Ok(x) => out.push(x as f32),
            Err(why) => match (crate::stored_float(n, why), why.range()) {
                (Some(x), _) => out.push(x as f32),
                (None, Some(range)) => {
                    return Err(format!("number `{}` {range}", fennec_core::num::shown(n)))
                }
                (None, None) => return Err(bad()),
            },
        }
    }
    Ok(out)
}

fn one(mut s: Vec<Statement>) -> Result<Statement> {
    if s.len() != 1 {
        return Err(Error::Query(format!(
            "expected a single statement, found {}",
            s.len()
        )));
    }
    Ok(s.remove(0))
}

/// A select list as `get ... select` reads one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectList {
    /// The columns, a mark's and a computed one's under its name; `None`
    /// for `*`.
    pub project: Option<Vec<String>>,
    /// Every item, when the list has an aggregate: then there are no columns.
    pub aggregate: Vec<Column>,
    /// `highlight()` and `snippet()`, in the order written.
    pub marks: Vec<Mark>,
    /// The items worked out over each row, `px * qty as notional`.
    pub computed: Vec<Column>,
    /// Whether an item is an `o.*` ([`Tok::Every`]), whose table a `from`
    /// names or nothing does ([`Parser::starred`]).
    every: bool,
}

/// What a `j.*` is told, which is a JOIN's every column of a table and here
/// the name of none: `None` for any other name. A query string's names ask
/// it too (`?select=j.*`), which no lexer reads.
pub fn no_column(name: &str) -> Option<String> {
    name.strip_suffix(".*").map(|j| every_column(name, j))
}

/// `j.*`'s refusal.
fn every_column(name: &str, j: &str) -> String {
    format!("`{name}` is no column: every one is `*`, a json field's `{j}.k`")
}

/// A select list on its own -- `status, sum(total), count(*)` -- as `get
/// ... select` reads one: the fields, or the aggregates when it has any.
/// For a caller that assembles a select from parts, such as a query string.
/// A `;` after it reads as it did while a `;` was white space: a query
/// string's list ends no statement (and so do `group=` and `facet=`'s).
pub fn parse_select_list(src: &str) -> Result<SelectList> {
    let mut p = Parser::new(src, tokenize(src)?, false, Noting::off());
    let list = p.select_list()?;
    if !p.ended() {
        return p.err("a select list ends where the text does");
    }
    // No `from` follows, whose table an `o.*` would name.
    p.starred(&list.project)?;
    Ok(list)
}

/// A group list on its own -- `symbol, bucket(at, 1m)` -- as `get ...
/// group` reads one, for a query string's `group=`.
pub fn parse_group_list(src: &str) -> Result<Vec<Expr>> {
    let mut p = Parser::new(src, tokenize(src)?, false, Noting::off());
    let list = p.group_list(None)?;
    if !p.ended() {
        return p.err("a group list ends where the text does");
    }
    Ok(list)
}

/// A facet list on its own -- `brand top 5, color` -- as `get ... facet`
/// reads one, for a query string's `facet=`.
pub fn parse_facet_list(src: &str) -> Result<Vec<Facet>> {
    let mut p = Parser::new(src, tokenize(src)?, false, Noting::off());
    let list = p.facet_list()?;
    if !p.ended() {
        return p.err("a facet list ends where the text does");
    }
    Ok(list)
}

/// The words [`Parser::err`] is given: a text, or an engine's error, whose
/// kind they leave out, the refusal saying one of its own. With both, `get t
/// group a` was refused `query error: position 13: query error: ...`, and a
/// key given twice `query error: position 22: type error: ...`.
trait Words {
    fn words(&self) -> &str;
}

impl Words for &str {
    fn words(&self) -> &str {
        self
    }
}

impl Words for String {
    fn words(&self) -> &str {
        self
    }
}

impl Words for Error {
    fn words(&self) -> &str {
        self.message()
    }
}

impl<'s> Parser<'s> {
    /// Of `src`'s tokens, at the first; `exact` as the field, and `noting`.
    #[inline(always)]
    fn new(src: &'s str, toks: Vec<Token>, exact: bool, noting: Noting) -> Parser<'s> {
        Parser {
            src,
            #[cfg(not(target_arch = "wasm32"))]
            ahead: 0,
            toks,
            i: 0,
            depth: 0,
            peak: 0,
            parens: 0,
            subqueries: 0,
            exact,
            cut: false,
            outer: Around::At(usize::MAX),
            quote: 0,
            column: 0,
            apart: 0,
            null_safe: Vec::new(),
            walked: Default::default(),
            def: None,
            noting,
        }
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    /// The token before the one here, `None` at the first: no token stands
    /// before a list a query string gives, and a place before 0 is none.
    #[inline(always)]
    fn before(&self) -> Option<&Tok> {
        self.i.checked_sub(1).map(|k| &self.toks[k].tok)
    }
    fn at_eof(&self) -> bool {
        matches!(self.peek(), Tok::Eof)
    }
    /// Steps past the `;`s here, and says whether there were any.
    fn semis(&mut self) -> bool {
        let at = self.i;
        while matches!(self.peek(), Tok::Semi) {
            self.skip();
        }
        self.i > at
    }
    /// Whether the statements are over: nothing but `;`s is left.
    fn ended(&mut self) -> bool {
        self.semis();
        self.at_eof()
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        self.skip();
        t
    }
    /// Steps past the token here, as [`Self::next`] does, with no copy of
    /// it: a keyword stepped past was a `String` made and dropped.
    fn skip(&mut self) {
        if !self.at_eof() {
            // Past a token that is no `Eof`, which is the last.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.i += 1;
            }
        }
    }
    fn pos(&self) -> usize {
        self.toks[self.i].pos
    }

    fn err<T>(&self, msg: impl Words) -> Result<T> {
        Err(self.error(msg.words()))
    }

    /// What [`Self::err`] answers with, once: generic over its message and
    /// what it answers, `err` was ten copies of the formatting. A text noted
    /// before what is refused here ([`Self::side`]) is what is said, and at a
    /// word a number runs on to, `now() - 7d`, the unit it was meant for.
    #[inline(never)]
    fn error(&self, msg: &str) -> Error {
        let apart = self.apart.checked_sub(1);
        let quoted = apart.map(|at| self.quoted(at));
        let at = self.toks[apart.unwrap_or(self.i)].pos;
        let msg = match &quoted {
            Some(quoted) => quoted,
            None if self.runs_on(self.i) => UNIT,
            None => msg,
        };
        Error::Query(format!("position {at}: {msg}"))
    }

    fn expect(&mut self, t: Tok) -> Result<()> {
        if self.peek() == &t {
            self.skip();
            Ok(())
        } else {
            self.err(format!(
                "expected {}, found {}",
                t.describe(),
                self.peek().describe()
            ))
        }
    }

    /// Consumes a keyword (case insensitive).
    fn eat_kw(&mut self, kw: &str) -> bool {
        if let Tok::Ident(s) = self.peek() {
            if s.eq_ignore_ascii_case(kw) {
                self.skip();
                return true;
            }
        }
        false
    }

    fn peek_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }

    /// Whether the token here is one of `words` ([`among`]).
    fn peek_among(&self, words: &[&str]) -> bool {
        matches!(self.peek(), Tok::Ident(s) if among(s, words))
    }

    /// The clause next, its word read, or `None` where the token is none of
    /// `of`'s, a mask of them. Each is written once, `seen` holding those
    /// read so far: a second took the first's place without a word, so
    /// `del docs where owner = $1 where id = $2`, a filter appended to a
    /// text that had one, deleted any owner's row.
    #[inline(never)]
    fn clause(&mut self, of: u32, seen: &mut u32) -> Result<Option<Clause>> {
        let Tok::Ident(w) = self.peek() else {
            return Ok(None);
        };
        let key = clause_key(w.as_bytes());
        let Some(at) = CLAUSE_KEYS.iter().position(|k| *k == key) else {
            return Ok(None);
        };
        let (word, clause) = CLAUSES[at];
        let bit = clause as u32;
        // Letter by letter, the word's in lower case: `| 0x20` makes a
        // letter of a table's word of nothing but its two cases.
        let same =
            w.len() == word.len() && (w.bytes().zip(word.bytes())).all(|(a, b)| a | 0x20 == b);
        if of & bit == 0 || !same {
            return Ok(None);
        }
        if *seen & bit != 0 {
            self.twice(word, bit)?;
        }
        *seen |= bit;
        // Past a word, which the `Eof` is not.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.i += 1;
        }
        Ok(Some(clause))
    }

    /// `word`, whose bit is `bit`, written a second time: refused at it --
    /// but in a stored definition's text, which reads as it did when it was
    /// defined, the last one standing (`crate::stored`), or the database it
    /// is in would open with the statement marked broken.
    #[cold]
    #[inline(never)]
    fn twice(&self, word: &str, bit: u32) -> Result<()> {
        if crate::stored() {
            return Ok(());
        }
        const JOINED: u32 = Clause::Where as u32 | Clause::Having as u32;
        const LISTED: u32 = Clause::Group as u32
            | Clause::Order as u32
            | Clause::Facet as u32
            | Clause::Returning as u32;
        self.err(format!(
            "`{word}` is written once{}",
            match () {
                _ if bit & JOINED != 0 => ": its conditions go together, `<a> and <b>`",
                _ if bit & LISTED != 0 => ": what it names goes in one list, `<a>, <b>`",
                _ if bit == Clause::Select as u32 => {
                    ": its names go in one list, and a `;` ends a statement before the next"
                }
                _ => "",
            }
        ))
    }

    fn expect_kw(&mut self, kw: &str) -> Result<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            self.err(format!("expected `{kw}`, found {}", self.peek().describe()))
        }
    }

    /// At a `[`: the numbers up to the `]` that closes it as `f32`s, and the
    /// tokens stepped past, when there are any and each is followed by a
    /// `,` or that `]`; `None`, and nothing stepped past, otherwise -- and
    /// where the `f32`s would pass for the whole numbers written while one
    /// was another (`fennec_core::value::quick_vector`), a list read as
    /// written below.
    fn numbers_in_brackets(&mut self) -> Option<Vec<f32>> {
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let mut j = self.i + 1;
        let mut v = Vec::new();
        // A float the `f32` is not: a list of whole `f32`s holding one hides
        // a rounding.
        let mut rounded = false;
        loop {
            v.push(match self.toks.get(j)?.tok {
                Tok::Int(n) => n as f32,
                Tok::Float(f) => {
                    rounded |= (f as f32) as f64 != f;
                    f as f32
                }
                _ => return None,
            });
            // The token after the number `get` found at `j`.
            #[allow(clippy::arithmetic_side_effects)]
            let after = self.toks.get(j + 1)?;
            match after.tok {
                // Past the number and the `,` `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                Tok::Comma => j += 2,
                Tok::RBracket if rounded && fennec_core::value::whole_f32s(&v) => return None,
                Tok::RBracket => {
                    // Past the number and the `]` `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.i = j + 2;
                    }
                    return Some(v);
                }
                _ => return None,
            }
        }
    }

    /// A name: a collection's, a field's where one is declared or named
    /// alone. A path is no name, and is refused rather than taken for one.
    /// `"Users"` is a name where only a name can stand, as SQL quotes one:
    /// that was an error before, so no text that parsed reads otherwise.
    fn ident(&mut self) -> Result<String> {
        match self.next() {
            Tok::Ident(s) | Tok::Str(s) if s.contains('.') => {
                // Back over the name `next` stepped past.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i -= 1;
                }
                self.err(format!("`{s}` is a path; a name holds no dot"))
            }
            Tok::Ident(s) | Tok::Str(s) => Ok(s),
            other => self.err(format!("expected a name, found {}", other.describe())),
        }
    }

    /// A field, or a path into a json field (`meta.source.rank`): what a
    /// `select`, an `order` and a `create index` take. Double-quoted too,
    /// as [`Self::ident`].
    fn path(&mut self) -> Result<String> {
        match self.next() {
            Tok::Ident(s) | Tok::Str(s) => {
                #[cfg(feature = "statements")]
                if self.def.is_some() {
                    self.pair_named(&s)?;
                }
                Ok(s)
            }
            Tok::Every(s) => {
                // Back over the name `next` stepped past.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i -= 1;
                }
                Err(self.star(&s))
            }
            other => self.err(format!("expected a name, found {}", other.describe())),
        }
    }

    fn int(&mut self) -> Result<i64> {
        match self.next() {
            Tok::Int(i) => Ok(i),
            other => self.err(format!("expected an integer, found {}", other.describe())),
        }
    }

    /// A whole number from `lo` to `hi` -- a dimension, a beam, a count of
    /// candidates or words -- read as written or refused naming the range,
    /// never cut to fit it: `as usize` kept a wasm32 build's low 32 bits
    /// (`fuse candidates 4294967297` was 1 in the browser module, which a
    /// native build refuses past 10 000), and a clamp read `fuse k
    /// 99999999999` as 4294967295 and `@hnsw(m=1)` as 2. `hi` is a `u32`,
    /// so what is read fits every target's `usize` alike. One body and one
    /// message for every such number: the browser module's bytes.
    #[inline(never)]
    fn int_in(&mut self, what: &str, lo: u32, hi: u32) -> Result<usize> {
        let n = self.int()?;
        match u32::try_from(n) {
            Ok(v) if lo <= v && v <= hi => Ok(v as usize),
            _ => self.err(format!("{what} is {lo} to {hi}, not {n}")),
        }
    }

    /// A `limit`, an `offset` or a facet's `top`: a whole number from 0, or
    /// a parameter, `limit $2`, read as the statement runs -- so a client
    /// paging through a list sends one text whatever the page. Read as an
    /// operand, which folds `-1` and takes `"x"`, so a number written is
    /// refused in the words a parameter's value is (`count_refused`).
    fn count(&mut self, what: &str) -> Result<Count> {
        let mark = self.depth;
        let e = self.deepen().and_then(|_| self.operand());
        self.depth = mark;
        let v = match e? {
            Expr::Param(i) => return Ok(Count::Param(i)),
            Expr::Lit(v) => v,
            _ => {
                return self.err(format!(
                    "`{what}` takes a whole number from 0, or a parameter"
                ))
            }
        };
        match as_count(&v) {
            Some(n) => Ok(Count::N(n)),
            None => self.err(count_refused(what, &v)),
        }
    }

    /// A number that may be written with a decimal point. Only the BM25 knobs
    /// need it -- `k1 = 0.9` reads the way the literature writes it, and the
    /// schema stores it in hundredths.
    fn number(&mut self) -> Result<f64> {
        match self.next() {
            Tok::Int(i) => Ok(i as f64),
            Tok::Float(f) => Ok(f),
            other => self.err(format!("expected a number, found {}", other.describe())),
        }
    }

    // ---------------------------------------------------------- statements

    fn statement(&mut self) -> Result<Statement> {
        // What was noted of the statement before is its own.
        self.column = 0;
        let kw = match self.peek() {
            Tok::Ident(s) => s.to_ascii_lowercase(),
            other => return self.err(format!("expected a command, found {}", other.describe())),
        };
        match kw.as_str() {
            "create" => self.create(),
            "drop" => self.drop(),
            "alter" => self.alter(),
            "put" | "insert" => self.put(),
            "get" | "select" => self.get(),
            "explain" => {
                self.skip();
                // What `explain` takes is read by this function again, so
                // an `explain` after it went a frame down a word: 2 045 of
                // them one after another, in the fuzzer's 16 KiB, overflowed
                // the stack under ASan (fuzz-smoke on #778's corpus), and
                // 3 000, 24 005 bytes, a connection's 8 MiB in a release
                // build -- an abort of the process, as [`MAX_EXPR_DEPTH`]
                // says of an expression's (docs/design/crates.md#limits).
                // The second `explain` is refused before the call -- in the
                // words the call refused it in, where what follows it reads
                // as a statement -- so a statement is at most one `explain`
                // deep whatever the text. A named statement's body is the
                // other way back here, through `create`, and is one deep:
                // `create_statement` refuses a definition inside a body.
                if self.peek_kw("explain") {
                    return self.err(EXPLAINS);
                }
                let Statement::Select(sel) = self.statement()? else {
                    return self.err(EXPLAINS);
                };
                Ok(Statement::Explain(sel))
            }
            "set" | "update" => self.set(),
            "del" | "delete" => self.del(),
            "collections" => {
                self.skip();
                Ok(Statement::ListCollections)
            }
            #[cfg(feature = "statements")]
            "statements" => {
                self.skip();
                Ok(Statement::ListStatements)
            }
            #[cfg(not(feature = "statements"))]
            "statements" => self.err(UNBUILT),
            "call" => self.call_statement(),
            "describe" => {
                self.skip();
                // `describe statement <name>`: a name after `statement`,
                // and no word a statement begins with -- `describe
                // statement` alone stays the collection named `statement`'s
                // description, a statement after it as ever.
                // A place among the tokens, one on.
                #[cfg(feature = "statements")]
                #[allow(clippy::arithmetic_side_effects)]
                let named = self.peek_kw("statement")
                    && matches!(self.toks.get(self.i + 1).map(|t| &t.tok),
                        Some(Tok::Ident(w) | Tok::Str(w)) if !is_command(w));
                // `describe statement` at the text's end: alone it is the
                // collection `statement`'s, and a name on the next line
                // makes it a named statement's.
                // A place among the tokens, one on.
                #[cfg(feature = "statements")]
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.cut |= self.peek_kw("statement")
                        && matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Eof));
                }
                #[cfg(feature = "statements")]
                if named {
                    self.skip();
                    return Ok(Statement::DescribeStatement(self.statement_name()?));
                }
                Ok(Statement::Describe(self.ident()?))
            }
            "compact" => {
                self.skip();
                let which = match self.peek() {
                    Tok::Ident(_) => Some(self.ident()?),
                    _ => None,
                };
                Ok(Statement::Compact(which))
            }
            // SQL's words with no statement of their own here, each
            // answered with what FennecQL writes: an error that teaches,
            // where an agent writing SQL by habit would retry blind.
            "join" | "inner" | "left" | "right" | "full" | "cross" => self.err(JOIN),
            // `from users u join orders o`: the alias, then the join.
            // A place among the tokens, one on.
            #[allow(clippy::arithmetic_side_effects)]
            _ if matches!(self.toks.get(self.i + 1).map(|t| &t.tok),
                Some(Tok::Ident(k)) if k.eq_ignore_ascii_case("join")) =>
            {
                self.err(JOIN)
            }
            "truncate" => self.err("FennecQL deletes every row with `del <collection>`"),
            "begin" | "start" | "commit" | "rollback" => self.err(
                "FennecQL has no open transaction: a `/batch` of statements (in the page, a \
                 `run`) lands whole or not at all",
            ),
            // `from users u where ...`: a word after a name that ends a
            // statement, as SQL's alias does. (One `format!` for both was 20
            // bytes smaller raw and 322 larger brotli.)
            // `self.i` past 0, the guard's first test.
            #[allow(clippy::arithmetic_side_effects)]
            other if self.i > 0 && matches!(self.toks[self.i - 1].tok, Tok::Ident(_)) => {
                Err(self.alias(other))
            }
            other => self.err(format!("unknown command `{other}`")),
        }
    }

    /// `msg` and what was found where it is refused: at the text's end
    /// "end of input", which a next line moves -- so the shell, reading a
    /// line at a time, holds a statement it refuses there as open.
    #[inline(never)]
    fn taught(&self, msg: &str) -> Error {
        self.error(&format!("{msg}; found {}", self.peek().describe()))
    }

    /// Refused where one more subquery would nest past the depth they
    /// nest to.
    fn deeper(&self) -> Result<()> {
        match self.subqueries >= MAX_SUBQUERY_DEPTH {
            true => self.err(format!(
                "`in (get ...)` nested too deep: at most {MAX_SUBQUERY_DEPTH} levels"
            )),
            false => Ok(()),
        }
    }

    /// `other`, a word that begins no statement after a name that ends
    /// one: SQL's alias, if it is one.
    #[inline(never)]
    fn alias(&self, other: &str) -> Error {
        self.error(&format!(
            "unknown command `{other}`: FennecQL takes no alias -- a statement's one collection \
             names its fields bare"
        ))
    }

    /// `table` after `create`, `drop` or `alter`: SQL's, refused with what
    /// FennecQL writes.
    fn no_table(&mut self, what: &str) -> Result<()> {
        match self.peek_kw("table") {
            true => self.err(format!("FennecQL writes `{what} collection`")),
            false => Ok(()),
        }
    }

    fn create(&mut self) -> Result<Statement> {
        self.expect_kw("create")?;
        if self.peek_kw("statement") {
            return self.create_statement(false);
        }
        #[cfg(feature = "statements")]
        if self.peek_kw("or") {
            self.skip();
            self.expect_kw("replace")?;
            if self.peek_kw("statement") {
                return self.create_statement(true);
            }
            if self.peek_kw("function") || self.peek_kw("procedure") {
                return self.err(ROUTINE);
            }
            return Err(self.taught(
                "`create or replace` defines a named statement: `create or replace statement \
                 <name>(...) as ...`",
            ));
        }
        // The module reads SQL's `create or replace` and routines as main
        // did, and only a named statement's definition in words of its own.
        // A place among the tokens, two on.
        #[cfg(not(feature = "statements"))]
        #[allow(clippy::arithmetic_side_effects)]
        if self.peek_kw("or")
            && matches!(self.toks.get(self.i + 2).map(|t| &t.tok),
                Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("statement"))
        {
            return self.err(UNBUILT);
        }
        #[cfg(feature = "statements")]
        if self.peek_kw("function") || self.peek_kw("procedure") {
            return self.err(ROUTINE);
        }
        #[cfg(feature = "statements")]
        if self.peek_kw("trigger") {
            return self.err(TRIGGER);
        }
        if self.peek_kw("index") {
            return self.create_index(false);
        }
        if self.eat_kw("unique") {
            return self.create_index(true);
        }
        if self.peek_kw("table") {
            return self.create_table();
        }
        if self.peek_among(&["temp", "temporary", "unlogged"]) {
            return self.err("a collection is kept in the file, whole: `create table`");
        }
        if self.peek_kw("extension") {
            return self.err("vectors and full text are fennecdb's own: no extension to create");
        }
        self.expect_kw("collection")?;
        let mut if_not_exists = false;
        if self.eat_kw("if") {
            self.expect_kw("not")?;
            self.expect_kw("exists")?;
            if_not_exists = true;
        }
        let name = self.ident()?;
        self.expect(Tok::LParen)?;
        let mut fields = Vec::new();
        let mut composites = Vec::new();
        loop {
            if self.peek() == &Tok::RParen {
                break;
            }
            // `@sorted(owner, created desc)`: an index over several fields,
            // a line of the collection's own among its fields.
            match self.peek() {
                Tok::At => composites.push(self.composite_line()?),
                _ => {
                    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
                    fennec_core::engine::one_more(&mut fields)?;
                    fields.push(self.field_def()?)
                }
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        self.collection_of(name, fields, composites, if_not_exists)
    }

    /// The collection `create collection` and SQL's `create table` make,
    /// read: one place for both, where each was its own copy.
    #[inline(never)]
    fn collection_of(
        &self,
        name: String,
        fields: Vec<Field>,
        composites: Vec<Composite>,
        if_not_exists: bool,
    ) -> Result<Statement> {
        if fields.is_empty() {
            return self.err("a collection must contain at least one field");
        }
        let mut schema = Schema::new(name, fields)?;
        for c in composites {
            schema.add_composite(c)?;
        }
        Ok(Statement::CreateCollection {
            schema,
            if_not_exists,
        })
    }

    /// `@sorted(owner, created desc)` or `@unique(org, slug)` in a `create
    /// collection`.
    fn composite_line(&mut self) -> Result<Composite> {
        self.expect(Tok::At)?;
        let unique = self.composite_kind()?;
        let keys = self.index_keys()?;
        Ok(Composite { keys, unique })
    }

    /// The kind of an index over several fields: `false` for `@sorted`,
    /// `true` for `@unique`, the `@` already read.
    fn composite_kind(&mut self) -> Result<bool> {
        match self.ident()?.to_ascii_lowercase().as_str() {
            "sorted" => Ok(false),
            "unique" => Ok(true),
            other => self.err(format!(
                "an index over several fields is @sorted or @unique, not @{other}"
            )),
        }
    }

    /// `(owner, created desc)`: an index's fields -- or paths into json
    /// ones -- each ascending unless `desc` follows it.
    fn index_keys(&mut self) -> Result<Vec<(String, bool)>> {
        Ok(self.sql_index_keys(false)?.0)
    }

    /// `create index [if not exists] on <collection> (<field>) @hnsw(...)`,
    /// and SQL's `create [unique] index [<name>] on <collection> [using
    /// btree | hash | hnsw | gin] (<column> [<opclass>] [desc], ...)
    /// [with (m = 16, ...)]`: `@sorted` or an index over several fields,
    /// `@unique`, `@hash`, `@hnsw` measuring its operator class's distance
    /// -- `vector_l2_ops` (pgvector's default), `vector_cosine_ops`,
    /// `vector_ip_ops` -- and `@text` for `gin (to_tsvector(..., body))`.
    /// An index has no name here, and one SQL names is not kept.
    fn create_index(&mut self, unique: bool) -> Result<Statement> {
        self.expect_kw("index")?;
        self.eat_kw("concurrently");
        let mut if_not_exists = false;
        if self.eat_kw("if") {
            self.expect_kw("not")?;
            self.expect_kw("exists")?;
            if_not_exists = true;
        }
        // SQL's name: `create index users_email on users (email)`.
        let named = !self.peek_kw("on") && matches!(self.peek(), Tok::Ident(_));
        if named {
            self.skip();
        }
        if !self.eat_kw("on") {
            return Err(self.taught(INDEX_FORM));
        }
        self.eat_kw("only");
        let collection = self.ident()?;
        let method = match self.eat_kw("using") {
            true => Some(self.ident()?.to_ascii_lowercase()),
            false => None,
        };
        let (keys, sql) = self.sql_index_keys(true)?;
        if !matches!(self.peek(), Tok::At) || unique || named || method.is_some() || sql.is_some() {
            return self.sql_index(collection, keys, sql, unique, method, if_not_exists);
        }
        let mut keys = keys;
        self.skip();
        // Several fields: an index over them, ordered part by part.
        if keys.len() > 1 {
            let unique = self.composite_kind()?;
            return Ok(Statement::CreateComposite {
                collection,
                index: Composite { keys, unique },
                if_not_exists,
            });
        }
        let (field, desc) = std::mem::take(&mut keys[0]);
        if desc {
            return self.err(format!(
                "`{field} desc`: an index of one field is walked both ways, and `desc` orders \
                 a part of an index over several"
            ));
        }
        let kind = match self.ident()?.to_ascii_lowercase().as_str() {
            "hash" => IndexKind::HASH,
            "unique" => IndexKind::UNIQUE,
            "sorted" => IndexKind::SORTED,
            "ttl" => IndexKind::Sorted {
                ttl: Some(self.ttl_args()?),
            },
            "hnsw" | "vector" => IndexKind::Vector(self.hnsw_args()?),
            "text" | "bm25" => IndexKind::Text(self.text_args()?),
            "inverted" => IndexKind::Inverted,
            "geo" => IndexKind::Geo,
            other => return self.err(format!("unknown index `{other}`")),
        };
        Ok(Statement::CreateIndex {
            collection,
            field,
            kind,
            if_not_exists,
        })
    }

    /// An index's keys as SQL writes them -- `(<column> [<opclass>] [asc
    /// | desc] [nulls first | last], ...)`, or `(to_tsvector('english',
    /// body))` -- or as FennecQL does, `(owner, created desc)`: the fields
    /// and their directions, and the operator class SQL named the first
    /// with, or `to_tsvector` for full text. Not `sql`, FennecQL's alone,
    /// as an index over several fields is declared and dropped: one reader
    /// for both was 0.2 KB of the browser module less than two.
    #[inline(never)]
    #[allow(clippy::type_complexity)]
    fn sql_index_keys(&mut self, sql: bool) -> Result<(Vec<(String, bool)>, Option<String>)> {
        self.expect(Tok::LParen)?;
        let mut keys = Vec::new();
        let mut op = None;
        loop {
            // `to_tsvector('english', body)`: the field, its text indexed.
            if sql && {
                // A place among the tokens, one on.
                #[allow(clippy::arithmetic_side_effects)]
                let next = self.toks.get(self.i + 1).map(|t| &t.tok);
                matches!(next, Some(Tok::LParen))
            } {
                if !self.eat_kw("to_tsvector") {
                    return self.err(
                        "an index is over fields, a json field's paths among them, and full \
                         text over `to_tsvector(body)`",
                    );
                }
                self.skip();
                if matches!(self.peek(), Tok::Single(_) | Tok::Str(_)) {
                    self.skip();
                    self.expect(Tok::Comma)?;
                }
                keys.push((self.path()?, false));
                self.expect(Tok::RParen)?;
                op.get_or_insert_with(|| "to_tsvector".to_string());
            } else {
                let k = self.path()?;
                let w = match self.peek() {
                    Tok::Ident(w) if sql => w.to_ascii_lowercase(),
                    _ => String::new(),
                };
                if w.ends_with("_ops") {
                    self.skip();
                    op.get_or_insert(w);
                }
                let desc = match self.eat_kw("desc") {
                    true => true,
                    false => {
                        self.eat_kw("asc");
                        false
                    }
                };
                // Where a null goes: no order reads an index's.
                if sql && self.eat_kw("nulls") && !(self.eat_kw("first") || self.eat_kw("last")) {
                    return Err(self.taught("`nulls` is `nulls first` or `nulls last`"));
                }
                keys.push((k, desc));
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        Ok((keys, op))
    }

    /// SQL's `create index`, its keys read ([`Self::create_index`]).
    #[inline(never)]
    fn sql_index(
        &mut self,
        collection: String,
        mut keys: Vec<(String, bool)>,
        op: Option<String>,
        unique: bool,
        method: Option<String>,
        if_not_exists: bool,
    ) -> Result<Statement> {
        if matches!(self.peek(), Tok::At) {
            return self.err(
                "an index is SQL's, `create unique index on t (a)`, or FennecQL's, `create \
                 index on t (a) @unique`, not both",
            );
        }
        if self.peek_kw("where") || self.peek_kw("include") {
            return self.err(
                "an index holds every row and its keys alone: no partial index's `where` or \
                 `include`",
            );
        }
        let mut with = Vec::new();
        if self.eat_kw("with") {
            self.expect(Tok::LParen)?;
            loop {
                let k = self.ident()?.to_ascii_lowercase();
                if with.iter().any(|(w, _)| *w == k) {
                    self.twice(&k, 0)?;
                }
                self.expect(Tok::Eq)?;
                with.push((k, self.int()?));
                if !matches!(self.peek(), Tok::Comma) {
                    break;
                }
                self.skip();
            }
            self.expect(Tok::RParen)?;
        }
        let text = op.as_deref() == Some("to_tsvector");
        let one = keys.len() == 1;
        let method = method.unwrap_or_else(|| "btree".to_string());
        let kind =
            match method.as_str() {
                "btree" if !text && !one => {
                    return Ok(Statement::CreateComposite {
                        collection,
                        index: Composite { keys, unique },
                        if_not_exists,
                    })
                }
                "btree" if !text => match unique {
                    true => IndexKind::UNIQUE,
                    false => IndexKind::SORTED,
                },
                "hash" if one && !text => match unique {
                    true => IndexKind::UNIQUE,
                    false => IndexKind::HASH,
                },
                "hnsw" if one && !unique => {
                    let class = op.as_deref().unwrap_or("vector_l2_ops");
                    let metric = if class.starts_with("sparsevec_ip") {
                        None
                    } else if class.ends_with("_l2_ops") {
                        Some(Metric::L2)
                    } else if class.ends_with("_cosine_ops") {
                        Some(Metric::Cosine)
                    } else if class.ends_with("_ip_ops") {
                        Some(Metric::Dot)
                    } else {
                        return self.err(format!(
                            "`{class}`: a vector's index measures `vector_l2_ops`, \
                         `vector_cosine_ops` or `vector_ip_ops`"
                        ));
                    };
                    let mut spec = VectorIndexSpec::default();
                    // pgvector's bounds, refused past as pgvector refuses them:
                    // clamped, `m = 1` built another index than it asked for.
                    const BOUNDS: &str = "pgvector's `m` is from 2 to 100 and `ef_construction` \
                                      from 4 to 1000, at least twice `m`";
                    let mut ef = false;
                    for (k, v) in &with {
                        let v = *v;
                        match k.as_str() {
                            "m" if (2..=100).contains(&v) => spec.m = v as usize,
                            "ef_construction" if (4..=1000).contains(&v) => {
                                spec.ef_construction = v as usize;
                                ef = true;
                            }
                            "m" | "ef_construction" => return self.err(BOUNDS),
                            _ => return self.err(format!("unknown hnsw parameter `{k}`")),
                        }
                    }
                    // `m` from 2 to 100, the arm above's, or its 16.
                    #[allow(clippy::arithmetic_side_effects)]
                    if ef && spec.ef_construction < 2 * spec.m {
                        return self.err(BOUNDS);
                    }
                    with.clear();
                    match metric {
                        Some(m) => {
                            spec.metric = m;
                            IndexKind::Vector(spec.resolved())
                        }
                        None => IndexKind::Inverted,
                    }
                }
                "gin" if one && text && !unique => IndexKind::Text(TextIndexSpec::default()),
                "ivfflat" => {
                    return self.err(
                        "fennecdb's vector index is a graph: `using hnsw (emb vector_cosine_ops)`",
                    )
                }
                _ => return self.err(
                    "an index is `using btree`, `hash`, `hnsw (emb vector_cosine_ops)` or `gin \
                     (to_tsvector(body))`, and `unique` over btree or hash",
                ),
            };
        if !with.is_empty() {
            return self.err("`with` sets an `hnsw` index's `m` and `ef_construction`");
        }
        Ok(Statement::CreateIndex {
            collection,
            field: std::mem::take(&mut keys[0].0),
            kind,
            if_not_exists,
        })
    }

    /// SQL's `create table [if not exists] <name> (<column> <type>
    /// [constraints], ..., [table constraints])`, `table` next: `create
    /// collection`, each type as `fennec import` maps it (`sqltypes`). The
    /// row's `id` is fennecdb's: a column `id` of an integer type that is
    /// the primary key is it, and taken out. A primary key on other columns
    /// is what its rules are, `@unique` and `required`, beside the row's
    /// `id`; `not null` is `required`, `unique` `@unique`, over several
    /// columns an index over them. What fennecdb has no rule of --
    /// `default`, `references`, `check`, a sequence on another column --
    /// is refused rather than dropped, which would take writes SQL refuses.
    #[inline(never)]
    fn create_table(&mut self) -> Result<Statement> {
        self.expect_kw("table")?;
        let mut if_not_exists = false;
        if self.eat_kw("if") {
            self.expect_kw("not")?;
            self.expect_kw("exists")?;
            if_not_exists = true;
        }
        let name = self.ident()?;
        if !matches!(self.peek(), Tok::LParen) {
            return Err(self.taught(
                "a table is made of its columns, `create table t (a int, ...)`: a query's rows \
                 go in with `insert t $1`",
            ));
        }
        self.skip();
        let mut fields: Vec<Field> = Vec::new();
        let mut id = None;
        let mut primary: Option<Vec<String>> = None;
        let mut uniques: Vec<Vec<String>> = Vec::new();
        let mut keys = 0;
        loop {
            if self.eat_kw("constraint") {
                self.ident()?;
            }
            if self.eat_kw("primary") {
                self.expect_kw("key")?;
                primary = Some(self.names()?);
                // A count of the table's keys, each tokens of its own.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    keys += 1;
                }
            } else if self.peek_kw("unique") {
                self.skip();
                uniques.push(self.names()?);
            } else if self.peek_among(&["foreign", "check", "exclude"]) {
                return self.err(NO_RULE);
            } else {
                let (field, pk, serial) = self.sql_column()?;
                // A count of the table's keys, each tokens of its own.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    keys += pk as usize;
                }
                if field.name.eq_ignore_ascii_case("id") {
                    if id.is_some() {
                        return self.err("duplicate field `id`");
                    }
                    id = Some((pk, serial || matches!(field.ty, DataType::Int)));
                } else {
                    if serial {
                        return self.err(
                            "a sequence counts a row's `id` alone: a column `id`, the primary \
                             key, is it",
                        );
                    }
                    if pk {
                        primary = Some(vec![field.name.clone()]);
                    }
                    fields.push(field);
                }
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        if keys > 1 {
            return self
                .err("a table has one primary key: over several columns, `primary key (a, b)`");
        }
        let pk_id = matches!(&primary, Some(k) if k.len() == 1 && k[0].eq_ignore_ascii_case("id"));
        match id {
            Some((pk, int)) if !(pk || pk_id) || !int => {
                return self.err(
                    "a row's `id` is an int fennecdb makes, a column `id` an integer primary key; \
                     another key is a field, `code text primary key`",
                )
            }
            None if pk_id => {
                return self.err("`primary key (id)` names a column `id`, which the table declares")
            }
            _ => {}
        }
        let mut composites = Vec::new();
        if let Some(keys) = primary.filter(|_| !pk_id) {
            for f in fields.iter_mut().filter(|f| keys.contains(&f.name)) {
                f.required = true;
            }
            uniques.push(keys);
        }
        for keys in &mut uniques {
            let keys = std::mem::take(keys);
            match &keys[..] {
                [one] => match fields.iter_mut().find(|f| f.name == *one) {
                    Some(f) => f.index = IndexKind::UNIQUE,
                    None => return self.err(format!("`unique ({one})` names no column")),
                },
                _ => {
                    let mut parts = Vec::with_capacity(keys.len());
                    for k in keys {
                        parts.push((k, false));
                    }
                    composites.push(Composite {
                        keys: parts,
                        unique: true,
                    })
                }
            }
        }
        self.collection_of(name, fields, composites, if_not_exists)
    }

    /// A column of SQL's `create table`: its field, whether it is the
    /// primary key, and whether a sequence counts it (`serial`,
    /// `autoincrement`, `generated ... as identity`).
    #[inline(never)]
    fn sql_column(&mut self) -> Result<(Field, bool, bool)> {
        let name = self.ident()?;
        // A FennecQL type, `vector<384>` or `[text]`, as FennecQL reads it.
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let fennec = matches!(self.peek(), Tok::LBracket)
            || matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Lt));
        let (mut ty, mut nocase, mut serial): (DataType, bool, bool);
        (nocase, serial) = (false, false);
        if fennec {
            ty = self.data_type()?;
        } else {
            const ENDS: [&str; 15] = [
                "as",
                "identity",
                "primary",
                "array",
                "not",
                "null",
                "unique",
                "check",
                "default",
                "collate",
                "references",
                "generated",
                "constraint",
                "autoincrement",
                "auto_increment",
            ];
            // `odd`: a modifier that is no number.
            let (mut words, mut args, mut odd) = (String::new(), Vec::new(), false);
            loop {
                // The token read in place, and the words lowercased once
                // they are all read: each was a copy, and a copy of that.
                match self.peek() {
                    Tok::Ident(w) if !among(w, &ENDS) => {
                        words.push_str(if words.is_empty() { "" } else { " " });
                        words.push_str(w);
                        self.skip();
                    }
                    Tok::LParen if !words.is_empty() => {
                        self.skip();
                        while !matches!(self.peek(), Tok::RParen | Tok::Eof) {
                            match self.next() {
                                Tok::Int(n) => args.push(n),
                                // SQL Server's `nvarchar(max)`, Oracle's
                                // `varchar2(80 byte)`: a length, not held.
                                Tok::Ident(w) if among(&w, &["max", "byte", "char"]) => {}
                                other => odd |= other != Tok::Comma,
                            }
                        }
                        self.expect(Tok::RParen)?;
                    }
                    _ => break,
                }
            }
            words.make_ascii_lowercase();
            if words.is_empty() {
                return Err(self.taught("a column has a type: `<name> <type>`"));
            }
            serial = matches!(words.as_str(), "serial" | "bigserial" | "smallserial");
            let mapped = match serial {
                true => crate::sqltypes::Mapped::Type(DataType::Int, false),
                false => crate::sqltypes::declared(&words, &args),
            };
            (ty, nocase) = match mapped {
                crate::sqltypes::Mapped::Type(t, n) => (t, n),
                crate::sqltypes::Mapped::Not(why) => {
                    use crate::sqltypes::Why;
                    return self.err(match why {
                        Why::Decimal => format!(
                            "`{words}`: fennecdb has no decimal -- `int` of its smallest \
                             unit keeps it exact, `float` rounds it"
                        ),
                        Why::NoDimension => format!("`{words}` has its dimension: `vector(384)`"),
                        Why::Untyped => format!(
                            "`{words}` is no type here: `int`, `float`, `text`, `bool`, \
                             `timestamp`, `bytea`, `jsonb`, `vector(n)`, an array `text[]`, and \
                             after it `not null`, `unique`, `primary key`"
                        ),
                    });
                }
            };
            // `vector(3, f16)` was a vector of `f32`s, twice the bytes asked
            // for, and `int(banana)` an int.
            let dimensioned = matches!(ty, DataType::Vector(..) | DataType::Sparse(_));
            if odd || (dimensioned && args.len() > 1) {
                return self.err(
                    "a type's parentheses hold numbers, a vector's its dimension alone: \
                     `varchar(80)`, `vector(3)`, `halfvec(3)`",
                );
            }
            // `text[]`, `integer array`, `int array[3]`: a list, its length
            // not held, as PostgreSQL holds none.
            let array = self.eat_kw("array");
            // `[3]` is a vector of one to the lexer, a list of one read as
            // written.
            #[cfg(not(target_arch = "wasm32"))]
            let one = matches!(self.peek(), Tok::Values(k) if self.noting.listed[*k].len() == 1);
            #[cfg(target_arch = "wasm32")]
            let one = false;
            if one || matches!(self.peek(), Tok::Vector(v) if v.len() == 1) {
                self.skip();
                ty = DataType::List(Box::new(ty));
            } else if matches!(self.peek(), Tok::LBracket) {
                self.skip();
                if matches!(self.peek(), Tok::Int(_)) {
                    self.skip();
                }
                self.expect(Tok::RBracket)?;
                ty = DataType::List(Box::new(ty));
            } else if array {
                ty = DataType::List(Box::new(ty));
            }
        }
        let mut field = Field::new(name, ty);
        if nocase {
            field = field.nocase();
        }
        let mut pk = false;
        let (mut null, mut collated) = (false, false);
        loop {
            if self.eat_kw("primary") {
                self.expect_kw("key")?;
                pk = true;
                if !self.eat_kw("asc") {
                    self.eat_kw("desc");
                }
            } else if self.eat_kw("not") {
                self.expect_kw("null")?;
                field.required = true;
            } else if self.eat_kw("null") {
                null = true;
            } else if self.eat_kw("unique") {
                field.index = IndexKind::UNIQUE;
            } else if self.eat_kw("autoincrement") || self.eat_kw("auto_increment") {
                serial = true;
            } else if self.eat_kw("identity") {
                // SQL Server's, which counts from 1 by 1 unless told, as a
                // row's `id` does.
                if matches!(self.peek(), Tok::LParen) {
                    // Places among the tokens, five on at most.
                    #[allow(clippy::arithmetic_side_effects)]
                    let at = |k: usize| self.toks.get(self.i + k).map(|t| &t.tok);
                    let one = |k: usize| matches!(at(k), Some(Tok::Int(1)));
                    let two = one(1) && one(3) && matches!(at(2), Some(Tok::Comma));
                    if !two || !matches!(at(4), Some(Tok::RParen)) {
                        return Err(self.taught("an `id` counts from 1 by 1: `identity(1, 1)`"));
                    }
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.i += 5;
                    }
                }
                serial = true;
            } else if self.eat_kw("constraint") {
                self.ident()?;
            } else if self.eat_kw("generated") {
                // `generated always as identity`, `by default as identity`:
                // a sequence; `generated always as (expr) stored`, none.
                while !self.peek_kw("as") && !matches!(self.peek(), Tok::Eof) {
                    self.skip();
                }
                self.expect_kw("as")?;
                if !self.eat_kw("identity") {
                    return self.err(NO_RULE);
                }
                serial = true;
            } else if self.peek_kw("collate") {
                let at = self.i;
                self.skip();
                let c = self.ident()?;
                let order = match c.to_ascii_lowercase().as_str() {
                    // Beside an order, never in its place: by the fold of
                    // what it sorts.
                    "nocase" => {
                        field = field.nocase();
                        continue;
                    }
                    "c" | "binary" | "posix" => None,
                    _ => match Collation::named(&c) {
                        Some(c) => Some(c),
                        None => {
                            return self.err(format!(
                                "unknown collation `{c}`: text compares by its bytes, `nocase` \
                                 by its case fold, `und` and `tr` by Unicode's and Turkish's \
                                 order"
                            ))
                        }
                    },
                };
                if collated {
                    self.i = at;
                    return self.err("`collate` is written once");
                }
                collated = true;
                if let Some(c) = order {
                    field = field.collated(c);
                }
            } else if self.peek_among(&["default", "references", "check", "as"]) {
                return self.err(NO_RULE);
            } else {
                break;
            }
        }
        if null && field.required {
            return self.err("a column is `null` or `not null`");
        }
        Ok((field, pk, serial))
    }

    fn field_def(&mut self) -> Result<Field> {
        let name = self.ident()?;
        let ty = self.data_type()?;
        let mut field = Field::new(name, ty.clone());
        const WORDS: u32 = Clause::Required as u32 | Clause::Collate as u32 | Clause::Nocase as u32;
        let mut seen = 0;
        loop {
            match self.clause(WORDS, &mut seen)? {
                Some(Clause::Required) => {
                    field.required = true;
                    continue;
                }
                // `name text collate tr`: the field's text orders in its
                // collation wherever it is compared, as SQL's column
                // collation does.
                Some(Clause::Collate) => {
                    field.collate = Some(self.collation()?);
                    continue;
                }
                // `email text nocase`: compared by its case fold wherever
                // it is compared, as PostgreSQL's `citext` is, and kept as
                // written.
                Some(_) => {
                    field.nocase = true;
                    continue;
                }
                None => {}
            }
            // Each index it keeps: one of its own, and `@text` beside a
            // `@hash`, `@unique` or `@sorted` -- any other second one
            // refused here, never dropped (`Field::add_index`).
            if matches!(self.peek(), Tok::At) {
                self.skip();
                let kind = self.ident()?.to_ascii_lowercase();
                let kind = match kind.as_str() {
                    "hash" => IndexKind::HASH,
                    "unique" => IndexKind::UNIQUE,
                    "sorted" => IndexKind::SORTED,
                    // An ordered index whose rows expire: the sweep walks
                    // it rather than scan for them.
                    "ttl" => IndexKind::Sorted {
                        ttl: Some(self.ttl_args()?),
                    },
                    "hnsw" | "vector" => IndexKind::Vector(self.hnsw_args()?),
                    "text" | "bm25" => IndexKind::Text(self.text_args()?),
                    "inverted" => IndexKind::Inverted,
                    "geo" => IndexKind::Geo,
                    other => return self.err(format!("unknown index `{other}`")),
                };
                field.add_index(kind)?;
                continue;
            }
            break;
        }
        // SQL's column default: a field holds none, and "expected `)`" said
        // neither that nor what does its work.
        if self.peek_kw("default") {
            return self.err(format!(
                "a field has no `default`: write `coalesce({}, <value>)` where it is read, or \
                 the value in the `insert`",
                field.name
            ));
        }
        Ok(field)
    }

    /// `u`, the unit after the number `n` of a `bucket` or an `every`, in
    /// lower case. A capital `M` alone is refused, here and by `@ttl`: `1M`
    /// is a month to whoever wrote it, as the letter is elsewhere, and was
    /// read as a minute, so `@ttl(1M)` deleted each row a minute old. A
    /// stored definition's text reads as it did (`crate::stored`): `every
    /// 1M` is a minute there.
    #[inline(never)]
    fn unit(&self, n: i64, u: &str) -> Result<String> {
        if u == "M" && !crate::stored() {
            return self.err(format!("`{n}M`: `m` is a minute, `mo` a month"));
        }
        Ok(u.to_ascii_lowercase())
    }

    /// `(30m)`: how long a row lives past its timestamp, in milliseconds --
    /// a whole number of milliseconds, seconds, minutes, hours or days.
    /// FennecQL had no duration of its own to follow.
    fn ttl_args(&mut self) -> Result<u64> {
        if !matches!(self.peek(), Tok::LParen) {
            return Err(self.taught(
                "@ttl takes how long a row lives past its timestamp, `@ttl(30m)`, and a field \
                 that is itself the end `@ttl(1ms)`",
            ));
        }
        self.skip();
        let n = self.int()?;
        let unit = match self.peek() {
            // `1M` is no minute ([`Self::unit`]), and no ttl counts months:
            // the units it takes are named below.
            Tok::Ident(u) if u == "M" && !crate::stored() => u.clone(),
            Tok::Ident(u) => u.to_ascii_lowercase(),
            other => {
                return self.err(format!(
                    "@ttl takes a duration such as 30s, 30m, 12h or 7d, not {}",
                    other.describe()
                ))
            }
        };
        let ms: u64 = match unit.as_str() {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            other => {
                // At the number: at its unit, the words are any number's that
                // runs on to a word ([`Self::error`]).
                self.i = self.i.saturating_sub(1);
                return self.err(format!("unknown unit `{other}` in @ttl: ms, s, m, h or d"));
            }
        };
        self.skip();
        self.expect(Tok::RParen)?;
        match u64::try_from(n)
            .ok()
            .filter(|&n| n > 0)
            .and_then(|n| n.checked_mul(ms))
        {
            Some(ttl) if ttl <= i64::MAX as u64 => Ok(ttl),
            _ => self.err(format!(
                "@ttl takes a duration past zero, not {n}{unit}: a field that is itself the end \
                 takes `@ttl(1ms)`"
            )),
        }
    }

    fn text_args(&mut self) -> Result<TextIndexSpec> {
        let mut spec = TextIndexSpec::default();
        if !matches!(self.peek(), Tok::LParen) {
            return Ok(spec);
        }
        self.skip();
        // `prefix` is `prefix_max`, one parameter by two names.
        const KEYS: [(&str, u8); 7] = [
            ("chars", 1),
            ("accents", 2),
            ("k1", 4),
            ("b", 8),
            ("prefix_min", 16),
            ("prefix_max", 32),
            ("prefix", 32),
        ];
        let mut seen = 0;
        loop {
            if matches!(self.peek(), Tok::RParen) {
                break;
            }
            let key = self.ident()?;
            let lowered = key.to_ascii_lowercase();
            // A name it does not know is refused naming every one it does,
            // before an `=` is asked for: `@text(accent)` was told `expected
            // `=`, found `)``, which named neither.
            let Some((_, bit)) = KEYS.iter().find(|(k, _)| *k == lowered) else {
                return self.err(format!(
                    "unknown text parameter `{key}`: `@text` takes `k1`, `b`, `prefix`, \
                     `prefix_min`, `prefix_max`, `chars` and `accents`"
                ));
            };
            if seen & bit != 0 {
                self.twice(&lowered, 0)?;
            }
            seen |= bit;
            // `chars` and `accents` are flags: each character of a script
            // written without spaces indexed as well as each pair, and a
            // word its accents make another kept as written beside its
            // fold.
            if lowered == "chars" || lowered == "accents" {
                if matches!(self.peek(), Tok::Eq) {
                    return self.err(format!("`{key}` takes no value: write `@text({lowered})`"));
                }
                match lowered.as_str() {
                    "chars" => spec.chars = true,
                    _ => spec.accents = true,
                }
                if !matches!(self.peek(), Tok::Comma) {
                    break;
                }
                self.skip();
                continue;
            }
            self.expect(Tok::Eq)?;
            let v = self.number()?;
            match lowered.as_str() {
                "k1" | "b" => {
                    // BM25's `b` is a share: past 1 a short text's length
                    // took its score below 0, and its row out of the answer.
                    let share = lowered == "b" && !crate::stored();
                    let most = if share { 1u32 } else { 100 };
                    if !(0.0..=most as f64).contains(&v) {
                        let mut got = String::new();
                        fennec_core::num::f64_into(&mut got, v);
                        return self
                            .err(format!("`{key}` must be between 0 and {most}, got {got}"));
                    }
                    let pct = (v * 100.0).round() as u16;
                    if pct as f64 / 100.0 != v {
                        return self.err(format!("`{key}` is kept to hundredths: 0.75, not 0.756"));
                    }
                    if lowered == "k1" {
                        spec.k1_pct = pct;
                    } else {
                        spec.b_pct = pct;
                    }
                }
                // `prefix` is the longest prefix indexed; 0 is off.
                _ => {
                    if !(0.0..=64.0).contains(&v) || v.fract() != 0.0 {
                        let mut got = String::new();
                        fennec_core::num::f64_into(&mut got, v);
                        return self
                            .err(format!("`{key}` must be a whole number 0..64, got {got}"));
                    }
                    if lowered == "prefix_min" {
                        spec.prefix_min = v as u8;
                    } else {
                        spec.prefix_max = v as u8;
                    }
                }
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        // `prefix=0` is off, and says so; any other that is shorter than
        // the shortest prefix indexed is a setting shown and not there, and
        // so is a `prefix_min` of no `prefix`.
        if crate::stored() {
            return Ok(spec);
        }
        if seen & 48 == 16 {
            return self.err("`prefix_min` is a `prefix`'s: `@text(prefix=6, prefix_min=2)`");
        }
        if spec.prefix_max > 0 && spec.prefix_max < spec.prefix_min {
            return self.err(format!(
                "`prefix={}` indexes no prefix: `prefix_min` is {}{}",
                spec.prefix_max,
                spec.prefix_min,
                if seen & 16 == 0 { " unless given" } else { "" }
            ));
        }
        Ok(spec)
    }

    fn hnsw_args(&mut self) -> Result<VectorIndexSpec> {
        let mut spec = VectorIndexSpec::default();
        if !matches!(self.peek(), Tok::LParen) {
            return Ok(spec.resolved());
        }
        self.skip();
        // What was given, a bit each: the metric, `quant`, `m` and the two
        // `ef`s. A second took the first's place, an index of another
        // metric than its text named first.
        let mut seen = 0u8;
        loop {
            if matches!(self.peek(), Tok::RParen) {
                break;
            }
            let key = self.ident()?;
            if matches!(self.peek(), Tok::Eq) {
                self.skip();
                if key.eq_ignore_ascii_case("quant") {
                    if seen & 2 != 0 {
                        self.twice(&key, 0)?;
                    }
                    seen |= 2;
                    let q = self.ident()?;
                    match Quant::parse(&q) {
                        Some(q) => spec.quant = q,
                        None => {
                            return self
                                .err(format!("unknown quantization `{q}`: int8, bit or none"))
                        }
                    }
                } else {
                    // Each read as written within its bounds, as a declared
                    // schema's are (`declared::index`): clamped, `m=1` built
                    // an index of 2 and `ef_construction=4` one of 8, and
                    // `m` past `MAX_M` cut a node's count of links to 16
                    // bits. `m` from 2 and `ef_search` from 1, the floors
                    // the clamps lifted to; `ef_construction` from 4,
                    // pgvector's floor, which SQL's `with (..)` takes and
                    // the `@hnsw(..)` written of it must read back as.
                    let (slot, bit, what, lo, hi) = match key.to_ascii_lowercase().as_str() {
                        "m" => (&mut spec.m, 4, "`m`", 2, MAX_M as u32),
                        "ef_construction" | "ef_c" => (
                            &mut spec.ef_construction,
                            8,
                            "`ef_construction`",
                            4,
                            u32::MAX,
                        ),
                        "ef_search" | "ef" => (&mut spec.ef_search, 16, "`ef_search`", 1, u32::MAX),
                        other => {
                            // The number read first, as it always was: a
                            // text ending at `=` reads on. Read once before
                            // the match instead, the range's test was a
                            // function of its own, 33 bytes more.
                            self.int()?;
                            return self.err(format!("unknown hnsw parameter `{other}`"));
                        }
                    };
                    if seen & bit != 0 {
                        self.twice(&key, 0)?;
                    }
                    seen |= bit;
                    *slot = self.int_in(what, lo, hi)?;
                }
            } else {
                // positional: the metric name
                match Metric::parse(&key) {
                    Some(_) if seen & 1 != 0 => return self.err("an index measures by one metric"),
                    Some(m) => spec.metric = m,
                    None => return self.err(format!("unknown metric `{key}`")),
                }
                seen |= 1;
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        Ok(spec.resolved())
    }

    fn data_type(&mut self) -> Result<DataType> {
        // [type] -> list: its brackets counted, as deep as a value read back
        // may nest (`codec::MAX_DEPTH`), never recursed into -- a text of
        // 100 000 `[` took the stack down, and with it a server.
        let mut lists = 0;
        while matches!(self.peek(), Tok::LBracket) {
            const _: () = assert!(fennec_core::codec::MAX_DEPTH == 64);
            if lists == fennec_core::codec::MAX_DEPTH {
                return self.err("a list type nests at most 64 levels");
            }
            self.skip();
            // Below `MAX_DEPTH`, the test above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                lists += 1;
            }
        }
        let mut ty = self.scalar_type()?;
        for _ in 0..lists {
            self.expect(Tok::RBracket)?;
            ty = DataType::List(Box::new(ty));
        }
        Ok(ty)
    }

    /// [`Self::data_type`] past its lists' brackets.
    fn scalar_type(&mut self) -> Result<DataType> {
        let name = self.ident()?.to_ascii_lowercase();
        Ok(match name.as_str() {
            "bool" => DataType::Bool,
            "int" => DataType::Int,
            "float" => DataType::Float,
            "text" | "string" => DataType::Text,
            "bytes" | "blob" => DataType::Bytes,
            "timestamp" | "timestamptz" => DataType::Timestamp,
            "json" | "jsonb" => DataType::Json,
            "geo" => DataType::Geo,
            "vector" | "vec" => {
                self.expect(Tok::Lt)?;
                let dim = self.int_in("a vector's dimension", 1, MAX_DIM as u32)?;
                // Optional storage precision: `vector<768, f16>`.
                let prec = if matches!(self.peek(), Tok::Comma) {
                    self.skip();
                    match self.ident()?.to_ascii_lowercase().as_str() {
                        "f32" => VecPrec::F32,
                        "f16" => VecPrec::F16,
                        other => {
                            return self.err(format!(
                                "vector precision must be `f32` or `f16`, found `{other}`"
                            ))
                        }
                    }
                } else {
                    VecPrec::F32
                };
                self.expect(Tok::Gt)?;
                DataType::Vector(dim, prec)
            }
            // `sparse<30522>`: a vector of that many dimensions of which only
            // the non-zero entries are kept -- a SPLADE vocabulary's size.
            "sparse" | "sparsevec" => {
                self.expect(Tok::Lt)?;
                // A vector's words, as `IndexKind::check`'s: one string.
                let dim = self.int_in("a vector's dimension", 1, MAX_DIM as u32)?;
                self.expect(Tok::Gt)?;
                DataType::Sparse(dim)
            }
            other => return self.err(format!("unknown type `{other}`")),
        })
    }

    fn drop(&mut self) -> Result<Statement> {
        self.expect_kw("drop")?;
        #[cfg(not(feature = "statements"))]
        if self.peek_kw("statement") {
            return self.err(UNBUILT);
        }
        #[cfg(feature = "statements")]
        if self.eat_kw("statement") {
            let mut if_exists = false;
            if self.eat_kw("if") {
                self.expect_kw("exists")?;
                if_exists = true;
            }
            return Ok(Statement::DropStatement {
                name: self.statement_name()?,
                if_exists,
            });
        }
        #[cfg(feature = "statements")]
        if self.peek_among(&["function", "procedure", "trigger"]) {
            return self.err("a named statement is dropped with `drop statement <name>`");
        }
        // `drop index [if exists] on posts (owner, created)`: an index over
        // several fields, named by its fields.
        if self.eat_kw("index") {
            let mut if_exists = false;
            if self.eat_kw("if") {
                self.expect_kw("exists")?;
                if_exists = true;
            }
            self.expect_kw("on")?;
            let collection = self.ident()?;
            let mut keys = self.index_keys()?;
            if keys.len() < 2 {
                return self.err(
                    "`drop index` takes an index over several fields: a field's own index goes \
                     with a rebuild of the field",
                );
            }
            // A loop: a `collect` was a copy of the in-place collect's code.
            let mut fields = Vec::with_capacity(keys.len());
            for (k, _) in &mut keys {
                fields.push(std::mem::take(k));
            }
            return Ok(Statement::DropComposite {
                collection,
                keys: fields,
                if_exists,
            });
        }
        self.no_table("drop")?;
        self.expect_kw("collection")?;
        let mut if_exists = false;
        if self.eat_kw("if") {
            self.expect_kw("exists")?;
            if_exists = true;
        }
        Ok(Statement::DropCollection {
            name: self.ident()?,
            if_exists,
        })
    }

    /// `alter collection <name> add [field] <field> <type> ... | drop
    /// [field] <field> | rename [field] <field> to <name>`.
    fn alter(&mut self) -> Result<Statement> {
        self.expect_kw("alter")?;
        self.no_table("alter")?;
        self.expect_kw("collection")?;
        let collection = self.ident()?;
        let change = match self.ident()?.to_ascii_lowercase().as_str() {
            "add" => {
                self.eat_kw("field");
                Alter::AddField(self.field_def()?)
            }
            "drop" => {
                self.eat_kw("field");
                Alter::DropField(self.ident()?)
            }
            "rename" => {
                self.eat_kw("field");
                let from = self.ident()?;
                self.expect_kw("to")?;
                Alter::RenameField(from, self.ident()?)
            }
            // A field's expiry, set or taken off: `@ttl(..)`, or `@sorted`
            // for none. Its ordered index stays.
            "alter"
                if {
                    self.eat_kw("field");
                    // A place among the tokens, one on.
                    #[allow(clippy::arithmetic_side_effects)]
                    let next = self.toks.get(self.i + 1).map(|t| &t.tok);
                    let at = matches!(next, Some(Tok::At));
                    self.cut |= matches!(next, Some(Tok::Eof));
                    at
                } =>
            {
                let field = self.ident()?;
                self.expect(Tok::At)?;
                match self.ident()?.to_ascii_lowercase().as_str() {
                    "ttl" => Alter::Ttl(field, Some(self.ttl_args()?)),
                    "sorted" => Alter::Ttl(field, None),
                    other => {
                        return self.err(format!(
                            "`alter field` sets @ttl(..) or @sorted, not @{other}: an index \
                             is made by `create index`"
                        ))
                    }
                }
            }
            // Every document would be rewritten under the write lock, which
            // the changes `alter` makes are chosen not to need.
            "alter" | "modify" | "set" | "change" | "retype" => {
                return self.err(
                    "a field's type does not change in place: add a field of the new type, \
                     `set` it from the old one, and drop the old one",
                )
            }
            other => {
                return self.err(format!(
                    "`alter collection` takes `add field`, `drop field` or `rename field`, \
                     not `{other}`"
                ))
            }
        };
        Ok(Statement::AlterCollection { collection, change })
    }

    fn put(&mut self) -> Result<Statement> {
        let insert = matches!(self.next(), Tok::Ident(w) if w.eq_ignore_ascii_case("insert"));
        self.eat_kw("into");
        let collection = self.ident()?;
        // Put back below: a text refused in one is read no further.
        self.outer = Around::Unmade;
        let mut docs = Vec::new();
        let mut docs_param = None;
        if let Tok::Param(i) = self.peek() {
            // `put events $1`: the documents are the parameter's, an object
            // or a list of them, so a page of any size is one text.
            docs_param = Some(*i);
            self.skip();
        } else if self.named_documents(&mut docs_param)? {
        } else if matches!(self.peek(), Tok::LBracket) {
            self.skip();
            loop {
                if matches!(self.peek(), Tok::RBracket) {
                    break;
                }
                self.noting.doc(true);
                docs.push(self.document()?);
                if !matches!(self.peek(), Tok::Comma) {
                    break;
                }
                self.skip();
            }
            self.expect(Tok::RBracket)?;
        } else if insert && !matches!(self.peek(), Tok::LBrace) {
            docs = self.values()?;
        } else {
            self.noting.doc(true);
            docs.push(self.document()?);
            // consecutive objects are accepted too: put docs {..} {..}, and
            // with commas between them, a list without its brackets.
            loop {
                // A place among the tokens, one on, and past the `,` there,
                // a `{` after it.
                #[allow(clippy::arithmetic_side_effects)]
                match (self.peek(), self.toks.get(self.i + 1).map(|t| &t.tok)) {
                    (Tok::LBrace, _) => {}
                    (Tok::Comma, Some(Tok::LBrace)) => self.i += 1,
                    _ => break,
                }
                docs.push(self.document()?);
            }
        }
        self.noting.doc(false);
        self.outer = Around::At(usize::MAX);
        if docs.is_empty() && docs_param.is_none() {
            return self.err("put expects at least one document");
        }
        // `if absent`: a document whose id or `@unique` value is held is
        // passed over, and the answer counts what was written. `else set
        // {..}` sets the row holding it instead -- an upsert, `new.f`
        // reading the document's `f`.
        let mut if_absent = self.eat_kw("if");
        let mut else_set = None;
        if if_absent {
            self.expect_kw("absent")?;
            if self.eat_kw("else") {
                self.expect_kw("set")?;
                else_set = Some(self.document()?);
            }
        }
        let mut conflict = None;
        if !if_absent && self.eat_kw("on") {
            if_absent = true;
            (else_set, conflict) = self.on_conflict(&collection)?;
        }
        // `require` and `returning`, either first.
        let mut require = None;
        let mut returning = None;
        let mut seen = 0;
        while let Some(clause) = self.clause(PUTS, &mut seen)? {
            match clause {
                Clause::Require => require = Some(self.require()?),
                _ => returning = Some(self.projection_list()?),
            }
        }
        let pick = (returning.is_some() || conflict.is_some()).then(|| {
            Box::new(Pick {
                returning,
                conflict,
                ..Pick::default()
            })
        });
        Ok(Statement::Put {
            collection,
            docs,
            docs_param,
            insert,
            if_absent,
            else_set,
            require,
            pick,
        })
    }

    /// `name`, just stepped past, in a value of a row an `insert` or a `put`
    /// makes, where no name is a field's: `id` refused, as the row has none
    /// until it is written. It was 0, stored with no word -- `insert into
    /// folders (id, root) values (54, id)`, meant as MySQL reads it, and in a
    /// bound statement's body the `new.id` it forgot to write -- where every
    /// other name there is refused as the value is worked out. In such a
    /// body that one is refused too: the statement was defined, and every
    /// write to the collection it is bound to then refused by it. So it is in
    /// the body of any other statement being defined, whose every run was
    /// refused. A stored definition's stays, as does an inner `get`'s own.
    #[cold]
    #[inline(never)]
    fn unmade(&mut self, name: &str) -> Result<()> {
        if self.subqueries > 0 || crate::stored() {
            return Ok(());
        }
        #[cfg(feature = "statements")]
        let row = match self.def.as_deref().and_then(|d| d.bound.as_ref()) {
            Some(_) if row_field(name).is_some() => return Ok(()),
            Some(b) if b.events & fennec_core::named::Binding::DEL != 0 => {
                Some(("old", "taken out"))
            }
            bound => bound.map(|_| ("new", "written")),
        };
        #[cfg(feature = "statements")]
        let defined = match self.def.as_deref() {
            // `new.` and `old.` are refused there in words of their own.
            Some(d) if d.scheduled || d.hooked != Hooked::No => row_field(name).is_none(),
            d => d.is_some(),
        };
        #[cfg(not(feature = "statements"))]
        let (row, defined): (Option<(&str, &str)>, bool) = (None, false);
        let why = match row {
            Some((row, read)) if name == "id" => {
                format!("the row has no id yet -- write `{row}.id`, the id of the row {read}")
            }
            Some((row, _)) => format!(
                "a row being made has no field to read -- write `{row}.{name}`, or `'{name}'` \
                 for the text"
            ),
            None if name == "id" => "the row has no id yet -- write the number, or take the one \
                                     it is given with `returning id`"
                .to_string(),
            None if defined => format!(
                "a row being made has no field to read -- write `'{name}'` for the text, or \
                 `${}` for an argument",
                name.split('.').next().unwrap_or(name)
            ),
            None => return Ok(()),
        };
        // Back over the name `primary` stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.i -= 1;
        }
        self.err(format!("`{name}`: {why}"))
    }

    /// SQL's `(<a>, <b>) values (..), (..)` after `insert into <name>`: a
    /// document a row, each value its column's -- `insert <name> {a: ..,
    /// b: ..}`. The columns are named: the parser reads no schema, and a
    /// collection's fields have no order a statement could lean on, `id`
    /// not among them and a field added going last.
    fn values(&mut self) -> Result<Vec<Vec<(String, Expr)>>> {
        // `values {a: 1}, {a: 2}`: documents, which name their fields. Each
        // refusal here says what it found (`taught`), so one at the text's
        // end is one a next line moves, and the shell reads it as open.
        if self.eat_kw("values") {
            if !matches!(self.peek(), Tok::LBrace) {
                return Err(self.taught(NAMED));
            }
            let mut docs = vec![self.document()?];
            while matches!(self.peek(), Tok::Comma) {
                self.skip();
                docs.push(self.document()?);
            }
            return Ok(docs);
        }
        let named = self.i;
        let cols = match self.peek() {
            Tok::LParen => self.names()?,
            _ if self.peek_kw("select") || self.peek_kw("get") => vec![],
            _ => return Err(self.taught(NAMED)),
        };
        if self.peek_kw("select") || self.peek_kw("get") {
            return self.err(
                "FennecQL inserts documents, not a query's rows: read them with `get`, then \
                 `insert <collection> $1` with them as the parameter",
            );
        }
        self.expect_kw("values")?;
        let mut docs = Vec::new();
        loop {
            self.expect(Tok::LParen)?;
            let mut doc = Vec::with_capacity(cols.len());
            loop {
                let v = self.expr()?;
                doc.push((cols.get(doc.len()).cloned().unwrap_or_default(), v));
                if !matches!(self.peek(), Tok::Comma) {
                    break;
                }
                self.skip();
            }
            if doc.len() != cols.len() {
                return self.err(format!(
                    "a row of {} values for {} fields",
                    doc.len(),
                    cols.len()
                ));
            }
            self.expect(Tok::RParen)?;
            if docs.is_empty() {
                // The columns, each named once, as the first row holds them.
                for (n, (column, _)) in doc.iter().enumerate() {
                    // Its token's place: past the `(`, a `,` between two.
                    #[allow(clippy::arithmetic_side_effects)]
                    let at = named + 1 + 2 * n;
                    self.field_once(doc.get(..n).unwrap_or_default(), column, at)?;
                }
                #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
                self.fields_once(&doc)?;
            }
            docs.push(doc);
            if !matches!(self.peek(), Tok::Comma) {
                return Ok(docs);
            }
            self.skip();
        }
    }

    /// SQL's `on conflict [(<key>, ...)] do nothing` and `do update set
    /// ...`, `on` read: FennecQL's `if absent` and `if absent else set
    /// {...}` -- the pairs the `else set` holds -- and the target, which
    /// the engine holds to the one unique key the collection's rows can
    /// be found by (`Schema::arbiter`): `if absent` is held by the id or
    /// any `@unique` value, and with two the target and it would part.
    /// With no target, SQLite's reading, they map as they are.
    /// `excluded.f` is `new.f`, the document's `f`, and `<name>.f` the
    /// row's `f`.
    #[allow(clippy::type_complexity)]
    fn on_conflict(
        &mut self,
        collection: &str,
    ) -> Result<(Option<Vec<(String, Expr)>>, Option<Vec<String>>)> {
        self.expect_kw("conflict")?;
        let target = match self.peek() {
            Tok::LParen => Some(self.names()?),
            _ => None,
        };
        if !self.eat_kw("do") {
            return Err(self.taught(
                "an upsert names its unique field, or none: `on conflict (email) do ...`, or \
                 `on conflict do nothing`",
            ));
        }
        if self.eat_kw("nothing") {
            return Ok((None, target));
        }
        self.expect_kw("update")?;
        self.expect_kw("set")?;
        let mut set = self.assignments()?;
        if self.peek_kw("where") {
            return self.err("FennecQL's upsert sets the row it finds held, with no `where`");
        }
        for (_, e) in &mut set {
            let _ = e.rewrite(&mut |e| {
                if let Expr::Field(f) = e {
                    match f.split_once('.') {
                        Some((t, rest)) if t.eq_ignore_ascii_case("excluded") => {
                            *f = format!("new.{rest}")
                        }
                        Some((t, rest)) if t == collection => *f = rest.to_string(),
                        _ => {}
                    }
                }
                Ok(false)
            });
        }
        Ok((Some(set), target))
    }

    /// SQL's `a = <expr>, b = <expr>` after `set`: an update's pairs, as
    /// `{a: <expr>, b: <expr>}` holds them.
    fn assignments(&mut self) -> Result<Vec<(String, Expr)>> {
        self.column = 0;
        let mut pairs = Vec::new();
        loop {
            let named = self.i;
            let key = self.path()?;
            self.field_once(&pairs, &key, named)?;
            self.expect(Tok::Eq)?;
            let ti = self.i;
            pairs.push((key, self.expr()?));
            if self.alone(ti) {
                self.column();
            }
            if !matches!(self.peek(), Tok::Comma) {
                #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
                self.fields_once(&pairs)?;
                self.columns();
                return Ok(pairs);
            }
            self.skip();
        }
    }

    /// `require <n>` after a write, its word read: it must write exactly `n`
    /// rows, or it is refused and its block put back. A clause of the write rather than an
    /// `assert` statement of its own: the count is the write's, known under
    /// the lock that wrote it, with no second read to race or to scope.
    ///
    /// `else '<reason>'` after it says why, in the refusal's words and its
    /// own `reason`: a text written in the statement, never a parameter --
    /// as `n` is never one, it is the statement's contract, which a caller
    /// tells one refusal from another by, and a value bound at each run
    /// would let whoever binds them say what refused. It is parsed with the
    /// text, so a statement the parse cache holds holds its reason.
    /// `require 1 else` was "unknown command `else`" before, so no text
    /// that parsed reads otherwise.
    fn require(&mut self) -> Result<Require> {
        let n = match self.int()? {
            n if n >= 0 => n as u64,
            n => return self.err(format!("`require` takes a count of rows, not {n}")),
        };
        if !self.eat_kw("else") {
            return Ok(Require {
                n,
                reason: Box::default(),
            });
        }
        let reason = match self.peek() {
            Tok::Str(r) | Tok::Single(r) => r.clone(),
            Tok::Param(_) => return self.err(REASON_PARAM),
            // At the text's end, "end of input": a next line moves it.
            _ => return Err(self.taught(REASON)),
        };
        if reason.is_empty() {
            return self.err(REASON_EMPTY);
        }
        if reason.len() > MAX_REASON {
            return self.err(format!(
                "a `require`'s reason is at most {MAX_REASON} bytes, not {}",
                reason.len()
            ));
        }
        // The refusal quotes its statement with backticks after the reason,
        // and `Error::reason` reads the reason back as the message up to the
        // first `` (` ``: one in the reason would end it there. A quoted
        // collection name may hold one, so the count's words cannot be
        // where the reason's end is looked for.
        if reason.bytes().any(|b| b == b'`') {
            return self.err(REASON_TICK);
        }
        self.skip();
        Ok(Require {
            n,
            reason: reason.into_boxed_str(),
        })
    }

    /// `{k: v, ...}`: an object's members, or a call's arguments -- keys
    /// that name no field written. [`Self::document`] reads a write's.
    fn object(&mut self) -> Result<Vec<(String, Expr)>> {
        self.pairs(false)
    }

    /// `{k: v, ...}`: a document's fields, or a `set`'s. A key may be a
    /// path (`meta.lang: "en"`), which sets a key inside a json field --
    /// and in a bound statement's body is never `new.` or `old.`, the row's
    /// values ([`Self::pair_named`]), as no name [`Self::path`] reads is.
    fn document(&mut self) -> Result<Vec<(String, Expr)>> {
        self.pairs(true)
    }

    /// One copy for both: two inlined ones would be nearly the same bytes
    /// twice.
    #[inline(never)]
    fn pairs(&mut self, written: bool) -> Result<Vec<(String, Expr)>> {
        self.expect(Tok::LBrace)?;
        let column = self.column;
        let mut pairs = Vec::new();
        loop {
            if matches!(self.peek(), Tok::RBrace) {
                break;
            }
            let named = self.i;
            // A document's is moved out of its token, which nothing reads
            // again. An object's may be read twice, in a `select` list no
            // `from` follows (`get`).
            let key = match &mut self.toks[named].tok {
                Tok::Ident(s) | Tok::Str(s) | Tok::Single(s) => match written {
                    true => std::mem::take(s),
                    false => s.clone(),
                },
                _ => {
                    let found = self.peek().describe();
                    return self.err(format!("expected a field name, found {found}"));
                }
            };
            self.skip();
            // An object's members and a call's arguments are held to it where
            // they are read, a `.` in one's name no path.
            if written {
                self.field_once(&pairs, &key, named)?;
            }
            #[cfg(feature = "statements")]
            if written && self.def.is_some() {
                self.pair_named(&key)?;
            }
            self.expect(Tok::Colon)?;
            #[cfg(not(target_arch = "wasm32"))]
            let at = self.i;
            pairs.push((key, self.expr()?));
            // A `put`'s document's field given a list of numbers read into
            // a vector, the list's one token and nothing else: counted.
            #[cfg(not(target_arch = "wasm32"))]
            if self.noting.on && written && self.noting.doc {
                // `at` a place among the tokens: one on.
                #[allow(clippy::arithmetic_side_effects)]
                let vector = self.i == at + 1 && matches!(self.toks[at].tok, Tok::Vector(_));
                if vector {
                    // The vector just read, which counted itself.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.noting.unnoted -= 1;
                    }
                }
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        // FennecQL's own form, whoever writes it: its texts are texts.
        self.column = column;
        self.expect(Tok::RBrace)?;
        if written {
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            self.fields_once(&pairs)?;
        }
        Ok(pairs)
    }

    /// `key`, read at the token `at` after `pairs`, is written once, and
    /// before any path into it: the last of two stood for both without a
    /// word, `{w: w + 1, w: w + 5}` one increment of two, and `{j.k: 1, j:
    /// {..}}` lost the path. A path after its field writes into what the
    /// field was given, `{j: {}, j.at: now()}`, and stays. The fields before
    /// it are read one by one, as a statement's are a few; past
    /// [`FIELDS_SCANNED`] of them [`Self::fields_once`] asks a set.
    fn field_once(&mut self, pairs: &[(String, Expr)], key: &str, at: usize) -> Result<()> {
        let lost = |(k, _): &(String, Expr)| {
            let rest = k.as_bytes().strip_prefix(key.as_bytes());
            matches!(rest, Some([] | [b'.', ..]))
        };
        match pairs.iter().take(FIELDS_SCANNED).any(lost) {
            true => self.field_lost(pairs, key, at),
            false => Ok(()),
        }
    }

    /// `key` after `pairs`, one of them itself or a path into it: refused at
    /// the token `at`, but in a stored definition's text ([`Self::twice`]).
    #[cold]
    #[inline(never)]
    fn field_lost(&mut self, pairs: &[(String, Expr)], key: &str, at: usize) -> Result<()> {
        if crate::stored() {
            return Ok(());
        }
        self.i = at;
        self.err(format!(
            "field `{key}` {}",
            match pairs.iter().any(|(k, _)| k == key) {
                true => "was given twice",
                false => "goes before a path into it",
            }
        ))
    }

    /// Fields past those [`Self::field_once`] reads one by one: a set holds
    /// each name met and the fields each path leads into. Compared each with
    /// every other, a text of a million fields held its thread for hours.
    /// Refused where the document ends, naming the field.
    ///
    /// Of a path the first [`MAX_PATH_KEYS`] fields it leads into: one of
    /// more keys is refused wherever it is written (`Schema::path_of`),
    /// whatever comes after it. Each is hashed from the path's start, and all
    /// of one path of 50 000 keys, 100 KB, were 5 s of a module.
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    fn fields_once(&mut self, pairs: &[(String, Expr)]) -> Result<()> {
        if pairs.len() <= FIELDS_SCANNED {
            return Ok(());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let mut met = Met::with_capacity_and_hasher(pairs.len(), Default::default());
        #[cfg(target_arch = "wasm32")]
        let mut met = Met::default();
        #[cfg(target_arch = "wasm32")]
        takes(&mut met, pairs.len())?;
        for (n, (key, _)) in pairs.iter().enumerate() {
            if !met.insert(key.as_str()) {
                self.field_lost(pairs.get(..n).unwrap_or_default(), key, self.i)?;
            }
            let dots = key.bytes().enumerate().filter(|(_, b)| *b == b'.');
            for (dot, _) in dots.take(MAX_PATH_KEYS) {
                #[cfg(target_arch = "wasm32")]
                takes(&mut met, 1)?;
                met.extend(key.get(..dot));
            }
        }
        Ok(())
    }

    fn get(&mut self) -> Result<Statement> {
        self.skip(); // get / select
                     // The classic SQL order: `select title, year from articles`. fennecdb's
                     // own order is valid in the same position (`get articles select
                     // title`), so the decision is made by backtracking: if the name list
                     // is followed by `from` it is a projection, otherwise the first name
                     // is the collection.
        let mut list = SelectList::default();
        // SQL's `select distinct a, b`: each row of the list once, a group
        // of its items (`distinct`). The token after the word, 0 for none.
        let mut distinct = 0;
        // The word before `distinct`, which the `skip` above stepped past:
        // no `Eof`, the last token, stands before a word. And the token
        // after it, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let listed = self.peek_kw("distinct")
            && matches!(&self.toks[self.i - 1].tok, Tok::Ident(w) if w.eq_ignore_ascii_case("select"))
            && matches!(
                self.toks.get(self.i + 1).map(|t| &t.tok),
                Some(Tok::Ident(_) | Tok::Star | Tok::Every(_) | Tok::Str(_))
            );
        if listed {
            self.skip();
            distinct = self.i;
            // Read as a list of one field named `distinct` before SQL was,
            // which SQL refuses.
            if self.peek_kw("from") {
                return self.err(
                    "`distinct` makes each row of the list once, and takes the list: \
                     `select distinct city from users`",
                );
            }
            if self.peek_kw("on") {
                return self.err(
                    "`distinct on` is a group: `select city, first(name by signup) as name ... \
                     group by city`",
                );
            }
        }
        let mut sql = false;
        // SQL's list, before its `from`, is the statement's `select`.
        let mut seen = 0;
        self.column = 0;
        let null_safe = std::mem::take(&mut self.null_safe);
        if self.peek_kw("from") {
            self.unlisted()?;
        } else {
            // What was noted of a statement around this one stays its own.
            let save = (self.i, self.quote, self.apart);
            match self.projection_before_from()? {
                Some(l) => (list, sql, seen) = (l, true, Clause::Select as u32),
                None => ((self.i, self.quote, self.apart), self.column) = (save, 0),
            }
        }
        sql |= self.eat_kw("from");
        let at = self.i;
        let collection = self.ident()?;
        // SQL's `select transfer(...)`, a routine's value in a row, and
        // `select * from transfer(...)`, a table it makes: a collection's
        // name takes no arguments, and a named statement runs with `call`.
        // Refused at the name, which is not consumed. With no `from`, the
        // name may be a function of the list, `select count(*)` with its
        // collection left out: both are said.
        #[cfg(feature = "statements")]
        if matches!(self.peek(), Tok::LParen) {
            self.i = at;
            return Err(self.routine_read(sql, &collection));
        }
        // SQL's `from orders o join customers c on ...`, or an alias alone.
        let from = match sql {
            true => self.tables_after(&collection)?,
            false => None,
        };
        let around = match &from {
            Some(f) => Around::Tables(f.tables.clone()),
            None => Around::At(at),
        };
        let outer = std::mem::replace(&mut self.outer, around);
        let sel = self.get_clauses(collection, list, from, distinct, sql, seen);
        self.outer = outer;
        self.null_safe = null_safe;
        sel
    }

    /// SQL's `select from t`, a list with nothing in it, its `from` next: every
    /// column was answered, where PostgreSQL answers none. `get from t` names
    /// no list. In an `exists`, whose list nothing reads, it is PostgreSQL's
    /// own idiom ([`Self::exists`]).
    #[cold]
    #[inline(never)]
    fn unlisted(&self) -> Result<()> {
        match self.before() {
            Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("select") && !crate::stored() => self
                .err("a `select` with nothing in its list: name the fields, or `*` for every one"),
            _ => Ok(()),
        }
    }

    /// The vector a `near` or a `rerank` is given and the text a `match` is:
    /// a value, whose `and` is a condition's with its `where` left out --
    /// `match body 'fox' and year > 2020`.
    #[inline(never)]
    fn given(&mut self) -> Result<Expr> {
        let column = self.column;
        let e = self.expr();
        // A text or a vector, and no column's.
        self.column = column;
        match e.is_err() && self.peek_among(&["and", "or"]) {
            true => Err(self.taught("a condition goes in a `where`")),
            false => e,
        }
    }

    /// `near <field> <vector> [ef N] [exact]`, its word read.
    #[inline(always)]
    fn near(&mut self) -> Result<Near> {
        let mut near = Near {
            field: self.ident()?,
            vector: self.given()?,
            ef: None,
            exact: false,
            metric: None,
        };
        let mut seen = 0;
        while let Some(option) = self.clause(Clause::Ef as u32 | Clause::Exact as u32, &mut seen)? {
            match option {
                // A beam no wider than the most nodes a graph holds (its
                // ids are `u32`s); `ef 0` was read as 1.
                Clause::Ef => near.ef = Some(self.int_in("`ef`", 1, u32::MAX)?),
                _ => near.exact = true,
            }
        }
        Ok(near)
    }

    /// `match <field> <text> [fuzzy [N]] [prefix]`, its word read.
    #[inline(always)]
    fn matcher(&mut self) -> Result<Match> {
        let mut m = Match {
            field: self.ident()?,
            query: self.given()?,
            within: false,
            fuzzy: 0,
            prefix: false,
        };
        // `fuzzy [N]` and `prefix`, in either order: neither can continue
        // the text's expression, so where it ends is not in doubt.
        let mut seen = 0;
        while let Some(option) =
            self.clause(Clause::Fuzzy as u32 | Clause::Prefix as u32, &mut seen)?
        {
            match option {
                Clause::Fuzzy => {
                    m.fuzzy = MAX_FUZZY;
                    if matches!(self.peek(), Tok::Int(_) | Tok::Minus) {
                        match self.int() {
                            Ok(n @ 0..=2) => m.fuzzy = n as u8,
                            _ => return self.err(FUZZY_RANGE),
                        }
                    }
                }
                _ => m.prefix = true,
            }
        }
        Ok(m)
    }

    /// `fuse [k N] [candidates N]`, its word read. Each held to its bounds
    /// as it is read, the number written in the refusal: `k` past
    /// `MAX_FUSE_K` was clamped, and `candidates` past 32 bits cut in the
    /// browser module. The words are the clause's own, `rerank`'s alike:
    /// the refusal's position says which clause.
    #[inline(always)]
    fn fuse(&mut self) -> Result<Fuse> {
        let mut f = Fuse {
            k: None,
            candidates: None,
        };
        let mut seen = 0;
        while let Some(option) =
            self.clause(Clause::K as u32 | Clause::Candidates as u32, &mut seen)?
        {
            match option {
                Clause::K => f.k = Some(self.int_in("`k`", 0, MAX_FUSE_K)?),
                _ => {
                    let most = fennec_core::engine::MAX_MATCH_ROWS as u32;
                    f.candidates = Some(self.int_in("`candidates`", 1, most)?);
                }
            }
        }
        Ok(f)
    }

    /// `order by 2` and `group by 1`: the list's second item and its first,
    /// where `by` was written -- a number there was a key the same in every
    /// row, which ordered nothing: SQL's order first, then a `get`'s `select
    /// a order by 1`, the word deciding and not the statement's order.
    #[inline(never)]
    fn ordinals(&self, sel: &mut Select, (group_by, order_by): (bool, bool)) -> Result<()> {
        // The list's names read in place: a copy of them was made for
        // every `order by`, a number in it or not.
        let (aggregate, project) = (&sel.aggregate, &sel.project);
        let len = items(project, aggregate);
        let item = |k: &Expr| match k {
            Expr::Lit(Value::Int(n)) => Some(*n),
            _ => None,
        };
        let at = |n: i64| -> Result<String> {
            // Past `usize` no item: `as` made a wasm32 build's `order by
            // 4294967297` the first.
            let i = usize::try_from(n).map_or(usize::MAX, |n| n.wrapping_sub(1));
            let name = match (project, aggregate.get(i)) {
                _ if n <= 0 => None,
                (_, Some(c)) => Some(&c.name),
                (Some(p), None) if aggregate.is_empty() => p.get(i),
                _ => None,
            };
            match name {
                Some(name) => Ok(name.clone()),
                // A `get`'s list may be on the next line.
                None if len == 0 => Err(self.taught(&format!(
                    "a key `{n}` names an item of the list by its place, and `*` names none: \
                     name the columns, or order by the field"
                ))),
                None => self.err(format!(
                    "a key `{n}` names an item of the list by its place, and the list holds {len}"
                )),
            }
        };
        for g in sel.group.iter_mut().filter(|_| group_by) {
            if let Some(n) = item(g) {
                *g = Expr::Field(at(n)?);
            }
        }
        let grouped = !sel.aggregate.is_empty() || !sel.group.is_empty();
        for s in sel.order.iter_mut().filter(|_| order_by) {
            let Some(n) = s.expr.as_ref().and_then(item) else {
                continue;
            };
            let name = at(n)?;
            // The item's name, read on as one written is: a field the list
            // renames is ordered as that field, by its collation and its
            // fold, where the item's expression was a key of plain text. A
            // definition stored before has the tree its digest is of.
            s.expr = match sel.computed.iter().find(|c| c.name == name) {
                Some(c) if !grouped && crate::stored() => Some(c.expr.duplicate()),
                _ => None,
            };
            s.field = match s.expr {
                Some(_) => String::new(),
                None => name,
            };
        }
        Ok(())
    }

    /// The rest of a `get` from its collection on, `from` SQL's tables
    /// where the statement has them: its clauses, a join read as the
    /// statement it means.
    fn get_clauses(
        &mut self,
        collection: String,
        list: SelectList,
        from: Option<From>,
        distinct: usize,
        sql: bool,
        mut seen: u32,
    ) -> Result<Statement> {
        // Whether the list came first, SQL's order.
        let listed = seen != 0;
        let mut every = list.every;
        let mut sel = Select {
            collection,
            project: list.project,
            aggregate: list.aggregate,
            marks: list.marks,
            computed: list.computed,
            ..Default::default()
        };

        // Whether the `group` and the `order` were written with SQL's `by`.
        let mut by = (false, false);
        while let Some(clause) = self.clause(GETS, &mut seen)? {
            match clause {
                Clause::Select => {
                    let l = self.select_list()?;
                    (sel.project, sel.aggregate, sel.marks) = (l.project, l.aggregate, l.marks);
                    (sel.computed, every) = (l.computed, l.every);
                }
                Clause::Facet => sel.facets = self.facet_list()?,
                Clause::Group => {
                    by.0 |= self.peek_kw("by");
                    // Those a group may be of: an aggregate is of its rows.
                    let list = &sel.aggregate;
                    let items = || list.iter().take_while(|c| !c.expr.has_aggregate()).count();
                    sel.group = self.group_list(Some(&items))?;
                }
                Clause::Having => sel.having = Some(self.condition()?),
                Clause::Where => sel.filter = Some(self.condition()?),
                Clause::Near => sel.near = Some(self.near()?),
                Clause::Match => sel.matcher = Some(self.matcher()?),
                Clause::Fuse => sel.fuse = Some(self.fuse()?),
                Clause::Rerank => {
                    let field = self.ident()?;
                    let vector = self.given()?;
                    let mut candidates = None;
                    if self.eat_kw("candidates") {
                        let most = fennec_core::engine::MAX_MATCH_ROWS as u32;
                        candidates = Some(self.int_in("`candidates`", 1, most)?);
                    }
                    sel.rerank = Some(Rerank {
                        field,
                        vector,
                        candidates,
                    });
                }
                Clause::Order => {
                    by.1 |= self.peek_kw("by");
                    let (project, aggregate) = (&sel.project, &sel.aggregate);
                    let items = || items(project, aggregate);
                    self.order_list(&mut sel.order, Some(&items))?;
                }
                Clause::Count => sel.count = true,
                Clause::Limit => sel.limit = Some(self.count("limit")?),
                Clause::Offset => sel.offset = self.count("offset")?,
                // `require <n>`: the rows answered must number `n` --
                // before a `lookup`, whose clauses are the children's.
                Clause::Require => sel.require = Some(self.require()?),
                // `lookup` is terminal: every clause after it binds to the
                // child. Scoping by position is what keeps qualified names
                // out of the language -- `where` means on either side
                // exactly what it always meant, and neither side needs a
                // prefix to say which it is. The cost is that a parent
                // clause cannot follow the child ones, which reads the way
                // the query runs anyway.
                Clause::Lookup => {
                    sel.lookup = Some(self.lookup_clause(1)?);
                    break;
                }
                // None of `GETS`.
                _ => break,
            }
        }
        if sql {
            self.columns();
        }
        // SQL's join, where the clauses stop -- `join`, an alias before it,
        // a comma between two collections -- and an alias alone, answered
        // before the check, whose refusal of a grouping over the join's
        // columns came first and hid the hint (the agent eval: 11 of 32
        // joins).
        if self.joined() {
            return self.err(JOIN);
        }
        // An alias only where SQL's clause follows it (`from users u group
        // by u.city`): a word at the end of the text may be a statement
        // still being typed, which the shell holds back as one beginning
        // no statement, refused where it stands.
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        if let (Tok::Ident(w), Some(Tok::Ident(k))) =
            (self.peek(), self.toks.get(self.i + 1).map(|t| &t.tok))
        {
            if !among(w, &COMMANDS) && among(k, &["where", "group", "order", "limit", "having"]) {
                return Err(self.alias(&w.to_ascii_lowercase()));
            }
        }
        // A key that is a field to SQL and names an item of the list here,
        // asked before a number after `by` is that item's name; and a
        // `distinct` that drops no row.
        let (word, distinct) = (distinct, distinct > 0);
        if (by.0 || distinct || from.is_some()) && !crate::stored() {
            if let Some((key, why)) = crate::join::misread(&sel, from.as_ref(), by.0, distinct) {
                // The word's own place, an inner query having its own
                // `distinct`.
                self.i = match key {
                    "distinct" => word,
                    _ => self.last(key),
                };
                return self.err(why);
            }
        }
        let paged = sel.limit.is_some() || !sel.offset.is_zero();
        let folded = !sel.aggregate.is_empty() && sel.group.is_empty() && sel.order.is_empty();
        // A stored definition's `get ... order by 1` keeps its key.
        if (by.0 || by.1) && (sql || !crate::stored()) {
            self.ordinals(&mut sel, by)?;
        }
        // In a subquery `distinct` changes nothing but which rows a page
        // counts: with a `limit` or an `offset` it is the group it is
        // outside one, and without them it is passed over -- and where a
        // ranking orders them, whose best rows are what the page is of: a
        // group of the matches is in its keys' order, and a `near` has none.
        let distinct = distinct
            && (self.subqueries == 0 || paged && !crate::stored() && !crate::join::ranked(&sel));
        // A key naming an item of the list is the item. A JOIN's are read
        // beside its tables' names (`crate::join`), `distinct`'s name the
        // list's columns, and a stored definition's text keeps the field.
        let one = from.as_ref().is_none_or(|f| f.tables.len() == 1);
        if one && !distinct && !sel.order.is_empty() && !crate::stored() {
            sel.order_by_items();
        }
        if let Some(from) = from {
            // A join's terms laid out again, held to the levels left under
            // where this `get` stands -- an inner one's under its `in` --
            // and the trees they make counted there: held to 512 on their
            // own, a join's 511 terms under 492 `not`s and an `in` were a
            // tree of 1 005 levels the parser took.
            let joins = from.tables.len() > 1;
            let room = MAX_EXPR_DEPTH.saturating_sub(self.depth);
            sel = match crate::join::relate(sel, from, distinct, room, &mut self.null_safe) {
                Ok(s) => s,
                Err(Refused::Says(why)) => return self.err(why),
                Err(Refused::At(word, why)) => {
                    self.i = self.last(&word);
                    return self.err(why);
                }
            };
            if joins {
                self.laid_out(&sel, room);
            }
        }
        // A JOIN's `o.*` is every column of its table by now.
        if every {
            self.starred(&sel.project)?;
        }
        if distinct {
            self.distinct(&mut sel)?;
        }
        keys_alone(&mut sel);
        crate::join::by_item(&sel.aggregate, &mut sel.order);
        if !sel.order.is_empty() {
            self.distance(&mut sel)?;
        }
        // The semantic check also runs here so the error carries a position.
        // The engine repeats the same check, because plan structures can be
        // built independently of FennecQL.
        if let Err(e) = sel.check() {
            return self.err(e);
        }
        // SQL pages the one row an aggregate with no `group` answers, where
        // the clauses here pick the rows it folds: `select count(*) from docs
        // limit 1`, written by habit, counted one. FennecQL's `select avg(km)
        // order at desc limit 50` is that reading, and SQL has none of it.
        // Past the check, which refuses a plain item beside the aggregate:
        // with no `limit` it still would be.
        if listed && paged && folded && !crate::stored() {
            return Err(self.taught(
                "`limit` beside an aggregate with no `group` picks the rows it folds, where SQL \
                 pages its one row: leave it out",
            ));
        }
        // Split here, from the filter as written: a token's rules and an
        // expiry are ANDed in later, into the split filters too.
        if let Err(e) = sel.split_facets() {
            return self.err(e);
        }
        Ok(Statement::Select(sel))
    }

    /// After SQL's `from <collection>`: its alias, and the tables joined to
    /// it -- `join u [as] b on ...`, `left [outer] join`, `join u using
    /// (k)`, `, u` -- or `None` where there is neither, a statement read as
    /// it was before SQL's joins were.
    ///
    /// This and the other readings of SQL's forms are out of line: inlined
    /// into `get` and `create`, which every statement passes through, they
    /// left the browser module 0.4 KB brotli larger.
    #[inline(never)]
    fn tables_after(&mut self, collection: &str) -> Result<Option<From>> {
        let mut tables = vec![Table {
            collection: collection.to_string(),
            alias: self.table_alias()?,
        }];
        let mut joins = Vec::new();
        // The tokens naming the columns every join so far pairs by an inner
        // `using`, which SQL merges into one: of each, the table before holds
        // what the first does. None before the first join.
        let mut merged = None;
        loop {
            let left = if self.peek_kw("join") || self.peek_kw("inner") {
                self.eat_kw("inner");
                false
            } else if self.peek_kw("left") {
                self.skip();
                self.eat_kw("outer");
                true
            } else if matches!(self.peek(), Tok::Comma) {
                self.skip();
                let collection = self.ident()?;
                let alias = self.table_alias()?;
                merged = Some((0, 0));
                tables.push(Table { collection, alias });
                joins.push(Join {
                    left: false,
                    on: None,
                });
                continue;
            } else if self.peek_among(&["right", "full", "cross", "natural"]) {
                return self.err(
                    "a join is an inner JOIN or a LEFT JOIN, a RIGHT JOIN a LEFT JOIN with its \
                     tables the other way round",
                );
            } else {
                break;
            };
            self.expect_kw("join")?;
            let collection = self.ident()?;
            let alias = self.table_alias()?;
            let mut paired = (0, 0);
            let on = if self.eat_kw("on") {
                let on = self.expr()?;
                // `on o.customer_id` where the text ends: its `=` may be on
                // the next line, which a refusal of what it found moves.
                if self.at_eof() && !matches!(&on, Expr::Cmp(CmpOp::Eq, ..) | Expr::And(..)) {
                    return Err(self.taught("a JOIN pairs its columns by `=`"));
                }
                on
            } else if self.eat_kw("using") {
                // Refused whatever it pairs ([`crate::join::relate`]).
                if !left && joins.last().is_some_and(|j: &Join| j.left) && !crate::stored() {
                    return self.err(crate::join::INNER);
                }
                let from = self.i;
                let this = alias.as_ref().unwrap_or(&collection);
                let on = self.using(tables.last().unwrap_or(&tables[0]), this, merged)?;
                if !left {
                    paired = (from, self.i);
                }
                on
            } else {
                return Err(self.taught(
                    "a JOIN names the columns it pairs: `join customers c on c.id = \
                     o.customer_id`",
                ));
            };
            merged = Some(paired);
            tables.push(Table { collection, alias });
            joins.push(Join { left, on: Some(on) });
        }
        if tables.len() == 1 && tables[0].alias.is_none() {
            return Ok(None);
        }
        Ok(Some(From { tables, joins }))
    }

    /// `using (a, b)`, the word read: `prev.a = this.a and prev.b = this.b`,
    /// each table named as the statement names it. After another join SQL pairs
    /// the column the joins before it merged, one the tokens `merged` name: the
    /// first table's, to SQLite where no `using` named it too, which holds a
    /// value where the table a LEFT JOIN joined has no row. A join hangs off
    /// the table before it, so any other is refused, saying both.
    #[inline(never)]
    fn using(&mut self, prev: &Table, b: &str, merged: Option<(usize, usize)>) -> Result<Expr> {
        let a = prev.alias.as_ref().unwrap_or(&prev.collection);
        let names = self.names()?;
        let held = merged.map(|(from, to)| self.toks.get(from..to).unwrap_or_default());
        // A chain of `and`s, an equality a name: its names are its levels,
        // as written out they would be, held to the limit before a node
        // past it is made -- 150 000 of them were dropped a frame a level.
        let mut out = AndChain::new(MAX_EXPR_DEPTH);
        for k in names {
            let named = |t: &Token| matches!(&t.tok, Tok::Ident(w) | Tok::Str(w) if *w == k);
            if held.is_some_and(|h| !h.iter().any(named)) && !crate::stored() {
                return self.err(format!(
                    "`using` after another join pairs the first table's `{k}`, which a join here \
                     cannot name, hanging off the table just before it: write `on {a}.{k} = \
                     {b}.{k}` where that one is meant"
                ));
            }
            let eq = Expr::Cmp(
                CmpOp::Eq,
                Box::new(Expr::Field(format!("{a}.{k}"))),
                Box::new(Expr::Field(format!("{b}.{k}"))),
            );
            if out.push(eq, 1).is_err() {
                return self.err(TOO_DEEP);
            }
        }
        out.done()
            .ok_or_else(|| self.error("`using` names the columns the tables share"))
    }

    /// A table's alias after its name in SQL's `from`: `[as] <name>`,
    /// where the word is no clause, command or join's.
    fn table_alias(&mut self) -> Result<Option<String>> {
        if self.eat_kw("as") {
            return self.ident().map(Some);
        }
        Ok(self.bare_alias())
    }

    /// SQL's `count(*) n`, a word next: a name without `as` where the list
    /// goes on or ends at `from` after it -- at the text's end the next
    /// line says which (`cut`).
    #[inline(never)]
    fn item_alias(&mut self) -> Option<String> {
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let after = self.toks.get(self.i + 1).map(|t| &t.tok);
        self.cut |= matches!(after, Some(Tok::Eof));
        match self.names_item() {
            true => self.bare_alias(),
            false => None,
        }
    }

    /// Whether the word at the token `at` names the item before it as SQL's
    /// alias with no `as` does. `isnull` and `notnull` are PostgreSQL's and
    /// SQLite's tests there; and one that begins where a number or a parameter
    /// ends is a part of what was meant: `0x1F` was a column `x1F` of zeros,
    /// `at + 30d` thirty milliseconds named `d`. A stored definition's text
    /// reads as it did (`crate::stored`).
    #[inline(never)]
    fn named_by(&mut self, at: usize) -> Result<()> {
        if crate::stored() {
            return Ok(());
        }
        let why = match &self.toks[at].tok {
            Tok::Ident(w) if among(w, &["isnull", "notnull"]) => {
                "a test is `a is null` or `a is not null`, and a column of this name `a as isnull`"
            }
            // Its own words ([`Self::error`]).
            _ if self.runs_on(at) => "",
            _ => return Ok(()),
        };
        self.i = at;
        self.err(why)
    }

    /// Whether the token `at` is a word that begins right after a number's last
    /// digit, or a parameter's.
    fn runs_on(&self, at: usize) -> bool {
        let before = at.checked_sub(1).and_then(|k| self.toks.get(k));
        let number = |t: &Token| {
            matches!(
                t.tok,
                Tok::Int(_) | Tok::Float(_) | Tok::Param(_) | Tok::Least
            )
        };
        if !matches!(self.toks[at].tok, Tok::Ident(_)) || !before.is_some_and(number) {
            return false;
        }
        let last = self.byte(self.toks[at].pos).checked_sub(1);
        let last = last.and_then(|k| self.src.as_bytes().get(k));
        matches!(last, Some(b'0'..=b'9' | b'_'))
    }

    /// The byte the character `to` of the text begins at, found by a walk from
    /// the last one asked for: a token's place is its character's, and each of a
    /// list's items asks, each of a text's definitions twice. From the text's
    /// start, 512 KB of `1 a, 1 b` was 15 s. `Chars::nth` was 457 bytes of the
    /// browser module.
    fn byte(&self, to: usize) -> usize {
        let b = self.src.as_bytes();
        let (mut chars, mut byte) = self.walked.get();
        while chars != to {
            crate::walked(1);
            // A character on or back, each byte but a continuation one's
            // beginning one: both stay in the text, where `to` is.
            let step = if chars < to { 1 } else { usize::MAX };
            chars = chars.wrapping_add(step);
            byte = byte.wrapping_add(step);
            while b.get(byte).is_some_and(|b| b & 0xC0 == 0x80) {
                byte = byte.wrapping_add(step);
            }
        }
        self.walked.set((chars, byte));
        byte
    }

    /// Whether what is here stands where a select list writes an item's name
    /// with no `as`: before a `,`, or the `from` the list ends at.
    fn names_item(&self) -> bool {
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let after = self.toks.get(self.i + 1).map(|t| &t.tok);
        matches!(after, Some(Tok::Comma))
            || matches!(after, Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("from"))
    }

    /// The last place `word` stands at among the tokens read.
    fn last(&self, word: &str) -> usize {
        let read = self.toks.get(..self.i).unwrap_or_default();
        let named = |t: &Token| matches!(&t.tok, Tok::Ident(w) if w == word);
        read.iter().rposition(named).unwrap_or(self.i)
    }

    /// A name SQL writes without `as` -- `from orders o`, `count(*) n` --
    /// next: a word no clause or statement begins with.
    fn bare_alias(&mut self) -> Option<String> {
        match self.peek() {
            Tok::Ident(w)
                if !w.contains('.')
                    && !among(w, &TAKEN)
                    && !among(w, &COMMANDS)
                    // In a body, `end` closes it.
                    && !(self.defining() && w.eq_ignore_ascii_case("end")) =>
            {
                let a = w.clone();
                self.skip();
                Some(a)
            }
            _ => None,
        }
    }

    /// SQL's `select distinct`: each row once -- a group of the list's
    /// items, which then answers each set of their values once; over a join's
    /// `p.*`, whose every row is its own by its `id`, the rows as they are;
    /// over an aggregating list, its rows, already one a group where the list
    /// holds every key.
    #[inline(never)]
    fn distinct(&self, sel: &mut Select) -> Result<()> {
        if !sel.aggregate.is_empty() || !sel.group.is_empty() {
            // A key is listed by its item's name, or as the field it is; what is
            // worked out where the key is written, by neither.
            fn field(e: &Expr) -> Option<&str> {
                match e {
                    Expr::Field(f) => Some(f),
                    _ => None,
                }
            }
            let items = sel.aggregate.iter();
            let items = items.flat_map(|c| [Some(c.name.as_str()), field(&c.expr)]);
            let named = sel.project.iter().flatten().map(|p| Some(p.as_str()));
            let keys = sel.group.iter().map(field);
            return match keys.clone().all(|k| k.is_some())
                && crate::join::unlisted(items.chain(named).flatten(), keys.flatten()).is_none()
            {
                true => Ok(()),
                false => self.err("`distinct` over groups: list their keys"),
            };
        }
        let Some(names) = sel.project.take() else {
            return Ok(());
        };
        sel.group.extend(names.iter().cloned().map(Expr::Field));
        items_alone(sel, names);
        crate::join::by_item(&sel.aggregate, &mut sel.order);
        // Each a row's, once made one, the rows hold no other to go by: SQL
        // refuses it too, and the engine at the run, naming no `distinct`.
        let named = sel.order.iter().filter(|s| s.expr.is_none());
        let items = sel.aggregate.iter().map(|c| c.name.as_str());
        match crate::join::unlisted(items, named.map(|s| s.field.as_str())) {
            Some(field) if !crate::stored() => self.err(format!(
                "`distinct` orders by what its list names, and `{field}` is not in it"
            )),
            _ => Ok(()),
        }
    }

    /// SQL's `order by emb <-> $1 limit 10` -- pgvector's distance, the
    /// one key -- as `near emb $1 limit 10`: the field's index must measure
    /// the operator's distance, which the engine holds it to
    /// ([`Near::metric`]). The query vector may be pgvector's text, `'[1,
    /// 2, 3]'`.
    #[inline(never)]
    fn distance(&self, sel: &mut Select) -> Result<()> {
        let Some(at) = sel.order.iter().position(crate::join::sort_is_distance) else {
            return Ok(());
        };
        if sel.order.len() > 1 || !sel.order[at].asc || sel.near.is_some() || sel.matcher.is_some()
        {
            return self.err(
                "pgvector's distance orders alone, nearest first: `order by emb <-> $1 limit 10`",
            );
        }
        let Some(Expr::Call(op, args)) = sel.order.pop().and_then(|s| s.expr) else {
            return Ok(());
        };
        let metric = match op.as_str() {
            "<->" => Metric::L2,
            "<=>" => Metric::Cosine,
            _ => Metric::Dot,
        };
        let mut args = args.into_iter();
        let (Some(Expr::Field(field)), Some(mut vector)) = (args.next(), args.next()) else {
            return self.err("pgvector's distance is between a field and a vector: `emb <-> $1`");
        };
        // A sparse vector's text, `'{1:0.5}/30522'`, is read as it is.
        if let Expr::Lit(Value::Text(t)) = &vector {
            if !t.trim_ascii_start().starts_with('{') {
                vector = Expr::Lit(Value::Vector(pgvector_text(t).map_err(|e| self.error(&e))?));
            }
        }
        sel.near = Some(Near {
            field,
            vector,
            ef: None,
            exact: false,
            metric: Some(metric),
        });
        Ok(())
    }

    /// Tries the "name list + `from`" pattern after `select`.
    ///
    /// An outer `Some` means "that was a projection and `from` was consumed";
    /// on `None` the caller rewinds the position. An inner `None` means
    /// `select *`: all fields.
    /// `select a, b` or `select *`. `None` means every field.
    fn projection_list(&mut self) -> Result<Option<Vec<String>>> {
        if matches!(self.peek(), Tok::Star) {
            self.skip();
            return Ok(None);
        }
        let mut cols = Vec::new();
        loop {
            cols.push(self.path()?);
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        Ok(Some(cols))
    }

    /// The names `list` holds are columns, none a `j.*` left where no
    /// table of a JOIN is `j`: a name given with `as` holds no dot. Asked
    /// of a list an `o.*` was read in ([`SelectList::every`]).
    #[cold]
    #[inline(never)]
    fn starred(&self, list: &Option<Vec<String>>) -> Result<()> {
        match list.iter().flatten().find(|name| name.ends_with(".*")) {
            Some(name) => Err(self.star(name)),
            None => Ok(()),
        }
    }

    /// What `name`, a [`Tok::Every`], is refused with.
    #[cold]
    #[inline(never)]
    fn star(&self, name: &str) -> Error {
        // Not `trim_end_matches`, whose searcher of a text was 10 KB of the
        // browser module for this alone.
        let j = name.strip_suffix(".*").unwrap_or(name);
        self.error(&every_column(name, j))
    }

    /// `order year desc, title asc` -- keys in priority order. Over groups a
    /// key may be an aggregate, `order sum(total) desc`, named by its column.
    /// Any other expression is a key worked out of each row: `order
    /// distance(loc, $1)`, `order price * qty desc`. `items`: how many the
    /// list of a `get` holds as far as it is read, whose `by 1` is one of
    /// them ([`Self::ordinals`]); no other clause has one.
    fn order_list(&mut self, out: &mut Vec<Sort>, items: Listed) -> Result<()> {
        let by = self.eat_kw("by");
        loop {
            // A field, or an aggregate of one, by the name it answers
            // under -- what a key was before it could be an expression.
            let ti = self.i;
            let e = match self.distance_key()? {
                Some(e) => e,
                None => self.expr()?,
            };
            if self.quote > ti {
                self.item(ti, &e)?;
            }
            self.keyed(&e, by, items, "order")?;
            let (field, expr) = match e {
                Expr::Field(f) => (f, None),
                e @ Expr::Call(..) if e.aggregate_name().is_some() => {
                    let label = match crate::stored() {
                        true => label_of(&e),
                        false => crate::join::known_as(&e),
                    };
                    match label {
                        Some(label) => (label, None),
                        None => (String::new(), Some(e)),
                    }
                }
                e => (String::new(), Some(e)),
            };
            // `collate` comes before the direction, as in SQL; written
            // after it, it reads just as well and is taken there too.
            let mut collate = self.collate()?;
            let asc = if self.eat_kw("desc") {
                false
            } else {
                self.eat_kw("asc");
                true
            };
            // SQL's `nulls first` and `nulls last`, where they say what
            // the order does here: nulls before the values ascending,
            // after them descending.
            if self.eat_kw("nulls") {
                let nulls = if asc { "first" } else { "last" };
                if !self.eat_kw(nulls) {
                    return Err(self.taught(
                        "a null comes first ascending and last descending: to turn that round, \
                         order by `<key> is null` first",
                    ));
                }
            }
            if collate.is_none() {
                collate = self.collate()?;
            }
            out.push(Sort {
                field,
                asc,
                collate,
                expr,
            });
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        Ok(())
    }

    /// `e`, a key of a `clause`, an `order` or a `group`, reads the row: one
    /// value whatever the row, a literal, a parameter or an expression of
    /// them, is refused. `order by $1` given `price desc` answered a page
    /// that looked sorted, and `del docs order 1 desc limit 1` deleted the
    /// first row by its `id`. A whole number after `by` is an item of the
    /// list where there is one (`items`). A stored definition's text reads
    /// as it did (`crate::stored`).
    #[inline(always)]
    fn keyed(&self, e: &Expr, by: bool, items: Listed, clause: &str) -> Result<()> {
        match e {
            Expr::Field(_) => Ok(()),
            Expr::Lit(Value::Int(_)) if by && items.is_some() => Ok(()),
            e if e.same_every_row() => self.unkeyed(e, items, clause),
            _ => Ok(()),
        }
    }

    /// [`Self::keyed`]'s refusal, out of line.
    #[cold]
    #[inline(never)]
    fn unkeyed(&self, e: &Expr, items: Listed, clause: &str) -> Result<()> {
        if crate::stored() {
            return Ok(());
        }
        let place = match e {
            Expr::Lit(Value::Int(n)) if (1..=items.map_or(0, |n| n()) as i64).contains(n) => *n,
            _ => 0,
        };
        let mut why =
            String::from("a value alone is no key, the same in every row: name the field");
        if place > 0 {
            why.push_str(&format!(
                ", or write `{clause} by {place}` for item {place} of the list"
            ));
        }
        Err(self.taught(&why))
    }

    /// pgvector's `emb <-> $1` as an order's key, the field on either side:
    /// a call named by the operator, which `distance` reads as `near` --
    /// and which nothing else runs ([`crate::join::sort_is_distance`]).
    #[inline(never)]
    fn distance_key(&mut self) -> Result<Option<Expr>> {
        // A place among the tokens, two on at most: `k` is 0 to 2.
        #[allow(clippy::arithmetic_side_effects)]
        let at = |k: usize| self.toks.get(self.i + k).map(|t| t.tok.clone());
        let Some(Tok::Distance(op)) = at(1) else {
            return Ok(None);
        };
        let (first, after) = (at(0), at(2));
        // A call, a node at an expression's top, its vector under it.
        let (field, vector) = match (first, after) {
            (Some(Tok::Ident(f)), _) => {
                // Past the name and the operator found here.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 2;
                }
                (f, self.key_operand()?)
            }
            (_, Some(Tok::Ident(f))) => {
                let v = self.key_operand()?;
                // Past the operator and the name found after the operand.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 2;
                }
                (f, v)
            }
            _ => return Ok(None),
        };
        Ok(Some(Expr::Call(
            op.to_string(),
            vec![Expr::Field(field), vector],
        )))
    }

    /// `collate <name>`, if it comes next.
    fn collate(&mut self) -> Result<Option<Collation>> {
        match self.eat_kw("collate") {
            true => self.collation().map(Some),
            false => Ok(None),
        }
    }

    /// A collation's name, `collate` read.
    fn collation(&mut self) -> Result<Collation> {
        let name = self.ident()?;
        match Collation::named(&name) {
            Some(c) => Ok(c),
            None => self.err(format!(
                "unknown collation `{name}`: there are `und`, Unicode's order for every language, and `tr`"
            )),
        }
    }

    /// `lookup <name> on <child> [= <parent>]`, or `on (<child>, ...) =
    /// (<parent>, ...)` for a key over several fields, and the clauses that
    /// follow, all of which belong to the child collection.
    ///
    /// Written without the second half of `on`, the parent key is `id`: that
    /// is the foreign-key-to-primary-key shape, which is most of them, and
    /// spelling it out every time would be noise.
    ///
    /// A second `lookup` inside the first chains it -- `products lookup
    /// reviews on product_id lookup authors on id = author_id`. Position
    /// keeps scoping the same way, one level deeper: what follows a `lookup`
    /// belongs to *its* collection, and `on child = parent` names a field of
    /// the level immediately above. Exactly one collection is in scope at
    /// any point in the query, and it is the last one named, which is what
    /// keeps qualified names out of the language at any depth.
    ///
    /// `depth` is counted here as well as in `Select::check` because this
    /// function recurses: the check would run after a pathological query had
    /// already taken the stack down with it.
    fn lookup_clause(&mut self, depth: usize) -> Result<Lookup> {
        if depth > MAX_LOOKUP_DEPTH {
            return self.err(Error::Query(format!(
                "`lookup` chained too deep: at most {MAX_LOOKUP_DEPTH} levels"
            )));
        }
        let collection = self.ident()?;
        self.expect_kw("on")?;
        // `on (org, order) = (org, id)` is a key over several fields, the
        // parent's side written out, since `id` alone pairs with one child
        // field; `Select::check` holds the two sides to as many.
        let on = self.names()?;
        let parent = if matches!(self.peek(), Tok::Eq) {
            self.skip();
            self.names()?
        } else {
            vec!["id".to_string()]
        };
        let mut l = Lookup {
            collection,
            on,
            parent,
            ..Default::default()
        };
        let mut seen = 0;
        while let Some(clause) = self.clause(LOOKUPS, &mut seen)? {
            match clause {
                // Fields, or a list that aggregates: each parent's children
                // folded, `select count() as n, sum(total) as revenue`.
                Clause::Select => {
                    let at = self.i;
                    let list = self.select_list()?;
                    if !list.marks.is_empty() || !list.computed.is_empty() {
                        self.i = at;
                        return self.err(
                            "a `lookup` level selects its children's fields, or aggregates of \
                             them",
                        );
                    }
                    if list.every {
                        self.starred(&list.project)?;
                    }
                    (l.project, l.aggregate) = (list.project, list.aggregate);
                }
                Clause::Group => l.group = self.group_list(None)?,
                Clause::Having => l.having = Some(self.condition()?),
                Clause::Where => l.filter = Some(self.condition()?),
                Clause::Order => {
                    self.order_list(&mut l.order, None)?;
                    if l.order.iter().any(crate::join::sort_is_distance) {
                        return self.err("a `lookup` level orders its children by fields");
                    }
                }
                Clause::Limit => l.limit = Some(self.count("limit")?),
                Clause::Offset => l.offset = self.count("offset")?,
                // A bare flag among the keyword clauses, the way `exact`
                // sits inside `near`.
                Clause::Required => l.required = true,
                // Terminal here for the same reason it is terminal up
                // there: the clauses after it bind to the next collection
                // down, so nothing belonging to this one can follow.
                Clause::Lookup => {
                    // At most `MAX_LOOKUP_DEPTH`, the test at the top.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        l.next = Some(Box::new(self.lookup_clause(depth + 1)?));
                    }
                    break;
                }
                // None of `LOOKUPS`.
                _ => break,
            }
        }
        if self.eat_kw("require") {
            return self
                .err("`require` counts the rows of the `get`, and goes before its `lookup`");
        }
        // `select product group product`: the keys alone, as a `get`'s.
        if !l.group.is_empty() && l.aggregate.is_empty() {
            for name in l.project.take().unwrap_or_default() {
                let expr = Expr::Field(name.clone());
                l.aggregate.push(Column { expr, name });
            }
        }
        crate::join::by_item(&l.aggregate, &mut l.order);
        Ok(l)
    }

    /// `order`, or `(org, order)`: a name, or names in parentheses. One
    /// call of `ident` for both, which is inlined where it is called.
    fn names(&mut self) -> Result<Vec<String>> {
        let listed = matches!(self.peek(), Tok::LParen);
        if listed {
            self.skip();
        }
        let mut out = Vec::new();
        loop {
            out.push(self.ident()?);
            if !listed || !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        if listed {
            self.expect(Tok::RParen)?;
        }
        Ok(out)
    }

    /// The vector of a distance key, a level under its call at the top of
    /// an expression.
    fn key_operand(&mut self) -> Result<Expr> {
        self.deepen()?;
        let out = self.stand().and_then(|_| self.under(1, Self::arith));
        // The level `deepen` took.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth -= 1;
        }
        out
    }

    /// `[0, 2500, 5000]`: a facet's range bounds, numbers as written --
    /// literals and never parameters: a sidebar's buckets are its code's,
    /// one text every request, where a page's `limit` and `offset` -- and a
    /// "show more" growing a `top` -- change with each.
    /// A list literal, read as any is: what the bounds are -- numbers,
    /// rising -- `Select::check` says.
    fn bounds(&mut self) -> Result<Vec<Value>> {
        // As written, as `in [..]`'s: not the `f32`s of a vector.
        let was = std::mem::replace(&mut self.exact, true);
        let mark = self.depth;
        let e = self.deepen().and_then(|_| self.primary());
        self.depth = mark;
        self.exact = was;
        match e? {
            Expr::Lit(Value::List(v)) => Ok(v),
            _ => self.err("`ranges` takes its bounds in brackets: `ranges [0, 100, 500]`"),
        }
    }

    /// `Ok(None)` where the words after `select` are no list followed by
    /// `from`; a double-quoted name among them is refused there, which a
    /// collection's name after `select` never is.
    fn projection_before_from(&mut self) -> Result<Option<SelectList>> {
        let first = self.i;
        let list = self.select_list();
        self.cut |= self.at_eof();
        match list {
            Ok(list) => Ok(self.eat_kw("from").then_some(list)),
            Err(Error::Query(m))
                if m.ends_with(QUOTED)
                    || m.ends_with(AS_TEXT)
                    || m.ends_with(ITEM_QUERY)
                    || m.ends_with(DISTANCE) =>
            {
                Err(Error::Query(m))
            }
            // A `from` ahead, outside the list's brackets: SQL's list, whose
            // own refusal, one inside a bracket too, says what is wrong
            // with it. Read as FennecQL's
            // `select <collection>`, an unnamed `sum(case ...)` or `count(*)
            // n` was answered that FennecQL has no `join` (the agent eval).
            Err(e) if self.sees_from(first) => Err(e),
            Err(_) => Ok(None),
        }
    }

    /// Whether a `from` follows the token `first`, at its depth.
    fn sees_from(&self, first: usize) -> bool {
        let mut depth = 0usize;
        for t in &self.toks[first..] {
            match &t.tok {
                // A count of the tokens, each `(` or `[` one.
                #[allow(clippy::arithmetic_side_effects)]
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket if depth == 0 => return false,
                // Past 0, where the arm before returned.
                #[allow(clippy::arithmetic_side_effects)]
                Tok::RParen | Tok::RBracket => depth -= 1,
                Tok::Ident(w) if depth == 0 && w.eq_ignore_ascii_case("from") => return true,
                Tok::Semi => return false,
                _ => {}
            }
        }
        false
    }

    /// `group symbol, bucket(at, 1m)`: the keys, each an expression over the
    /// row or a name the select list gives an item. `items` as
    /// [`Self::order_list`]'s.
    fn group_list(&mut self, items: Listed) -> Result<Vec<Expr>> {
        let by = self.eat_kw("by");
        let mut out = Vec::new();
        loop {
            let ti = self.i;
            let e = self.expr()?;
            if self.quote > ti {
                self.item(ti, &e)?;
            }
            self.keyed(&e, by, items, "group")?;
            out.push(e);
            if !matches!(self.peek(), Tok::Comma) {
                return Ok(out);
            }
            self.skip();
        }
    }

    /// `brand top 5 disjunctive, price ranges [0, 2500, 5000], color`: each
    /// field or path, how many of its commonest values or which ranges of
    /// its numbers, and whether the filter's own conditions on it count.
    fn facet_list(&mut self) -> Result<Vec<Facet>> {
        let mut out = Vec::new();
        loop {
            let mut f = Facet::new(self.path()?);
            // Both read, so the check names what they cannot do together.
            if self.eat_kw("top") {
                f.top = Some(self.count("top")?);
            }
            if self.eat_kw("ranges") {
                f.ranges = Some(self.bounds()?);
            }
            f.disjunctive = self.eat_kw("disjunctive");
            out.push(f);
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        Ok(out)
    }

    /// `highlight(body [, pre, post])` or `snippet(body, words [, ellipsis
    /// [, pre, post]])`, its `(` read: the field, a snippet's words, and
    /// the values -- each a literal or a parameter -- that go around a
    /// mark and stand for what a snippet leaves out.
    /// The arguments' count is `Select::check`'s to judge, with the rest.
    fn mark(&mut self, snippet: bool) -> Result<Mark> {
        let field = self.ident()?;
        let mut words = None;
        if snippet {
            self.expect(Tok::Comma)?;
            words = Some(self.int_in("a snippet's length in words", 1, u32::MAX)?);
        }
        let mut args = Vec::new();
        let column = self.column;
        while matches!(self.peek(), Tok::Comma) {
            self.skip();
            args.push(self.expr()?);
        }
        // Texts, whatever they are made of.
        self.column = column;
        self.expect(Tok::RParen)?;
        Ok(Mark {
            field,
            snippet: words,
            args,
        })
    }

    /// A select list: `*`, fields, or -- once any item calls an aggregate
    /// -- an aggregating list, whose items are folded over the rows or are
    /// the group's keys. An item is an expression, named with `as`; a
    /// field, or an aggregate of one, answers under the text it was
    /// written as when it is not named (`label_of`), and anything else
    /// needs `as`. `count` needs its parentheses there: bare, it is a field
    /// of that name. `highlight()` and `snippet()` go among the fields, or
    /// after a `*`.
    fn select_list(&mut self) -> Result<SelectList> {
        let mut out = SelectList::default();
        let star = matches!(self.peek(), Tok::Star);
        if star {
            self.skip();
            if !matches!(self.peek(), Tok::Comma) {
                return Ok(out);
            }
            self.skip();
        }
        // Each item as written, and where; a mark's is its label, at `MAX`.
        let mut items: Vec<(Expr, Option<String>, usize)> = Vec::new();
        let mut names = Vec::new();
        loop {
            let at = self.pos();
            // A place among the tokens, one on.
            #[allow(clippy::arithmetic_side_effects)]
            let mark = match (self.peek(), self.toks.get(self.i + 1).map(|t| &t.tok)) {
                (Tok::Ident(n), Some(Tok::LParen)) => {
                    let low = n.to_ascii_lowercase();
                    matches!(low.as_str(), "highlight" | "snippet").then_some(low)
                }
                _ => None,
            };
            if let Some(low) = mark {
                // Past the name and the `(` found here.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 2;
                }
                let mark = self.mark(low == "snippet")?;
                // SQL's `highlight(t) as found`, or with no `as`: a mark is
                // read back under its label alone, which "unknown command
                // `as`" did not say.
                let named = self.i;
                if self.peek_kw("as") || self.names_item() && self.bare_alias().is_some() {
                    self.i = named;
                    return self.err(format!(
                        "the column is named `{}` and takes no other name",
                        mark.label()
                    ));
                }
                items.push((Expr::Lit(Value::Null), Some(mark.label()), usize::MAX));
                out.marks.push(mark);
            } else if star {
                return self.err("after `*` the list takes `highlight()` and `snippet()` alone");
            } else {
                // SQL's `select (select name from products where id =
                // product_id) as name`: another collection's row beside
                // each, a join's.
                if self.scalar_ahead() {
                    return self.err(ITEM_QUERY);
                }
                let ti = self.i;
                // `o.*`, whose table the `from` names ([`Self::starred`]).
                let every = matches!(self.peek(), Tok::Every(_));
                let e = match self.peek() {
                    Tok::Every(o) => {
                        let o = Expr::Field(o.clone());
                        self.skip();
                        o
                    }
                    _ => self.expr()?,
                };
                // `select "name"`: SQL's column, text here.
                if self.quote > ti {
                    self.item(ti, &e)?;
                }
                let name = match matches!(self.peek(), Tok::Ident(_)) {
                    true if self.eat_kw("as") => Some(self.ident()?),
                    true => {
                        let (at, name) = (self.i, self.item_alias());
                        if name.is_some() {
                            self.named_by(at)?;
                        }
                        name
                    }
                    false => None,
                };
                out.every |= every;
                match &e {
                    Expr::Field(o) if every && name.is_some() => return Err(self.star(o)),
                    _ => items.push((e, name, at)),
                }
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        let aggregates = items.iter().any(|(e, ..)| e.has_aggregate());
        for (e, name, at) in items {
            if let (Some(label), usize::MAX) = (&name, at) {
                names.push(label.clone());
                continue;
            }
            let plain = matches!((&e, &name), (Expr::Field(_), None));
            let name = match name.or_else(|| label_of(&e)) {
                Some(n) => n,
                None => {
                    // At the text's end, an `as` on the next line names it.
                    self.cut |= self.at_eof();
                    // `at + 7d as due` ends its list at the `d`, which the
                    // refusal is of.
                    if !self.runs_on(self.i) {
                        let first = self.toks.iter().position(|t| t.pos >= at);
                        self.i = first.unwrap_or(self.i);
                    }
                    return self.err(
                        "an item that is not a field or an aggregate of one answers under a \
                         name: `<expr> as <name>`",
                    );
                }
            };
            if aggregates {
                out.aggregate.push(Column { expr: e, name });
                continue;
            }
            names.push(name.clone());
            if !plain {
                out.computed.push(Column { expr: e, name });
            }
        }
        if aggregates {
            return Ok(out);
        }
        if !star {
            out.project = Some(names);
        }
        Ok(out)
    }

    fn set(&mut self) -> Result<Statement> {
        self.skip(); // set / update
        let at = self.i;
        let collection = self.ident()?;
        // SQL's `update <name> set a = 1, b = b + 1`, the pairs FennecQL's
        // object holds.
        let sql = self.eat_kw("set");
        let set = match sql && !matches!(self.peek(), Tok::LBrace) {
            true => self.assignments()?,
            false => self.document()?,
        };
        let (filter, require, pick) = self.write_clauses(at, sql)?;
        Ok(Statement::Update {
            collection,
            set,
            filter,
            require,
            pick,
        })
    }

    fn del(&mut self) -> Result<Statement> {
        self.skip(); // del / delete
        let sql = self.eat_kw("from");
        let at = self.i;
        let collection = self.ident()?;
        let (filter, require, pick) = self.write_clauses(at, sql)?;
        Ok(Statement::Delete {
            collection,
            filter,
            require,
            pick,
        })
    }

    /// The clauses of a `set` after its object and of a `del` after its
    /// collection, in any order as a `get`'s are: `where`, `require`, and
    /// the `order`, `limit` and `returning` that make it pick its rows and
    /// answer them -- a job queue's claim,
    /// `set jobs {owner: $1, run_at: now() + 30000} where run_at <= now()
    /// order run_at limit 10 returning *`. `sql`: of a statement in SQL's
    /// order.
    #[allow(clippy::type_complexity)]
    fn write_clauses(
        &mut self,
        at: usize,
        sql: bool,
    ) -> Result<(Option<Expr>, Option<Require>, Option<Box<Pick>>)> {
        let (mut filter, mut require, mut pick) = (None, None, Pick::default());
        let mut seen = 0;
        while let Some(clause) = self.clause(WRITES, &mut seen)? {
            match clause {
                Clause::Where => {
                    // The row an `exists` reads around it is the collection's.
                    let outer = std::mem::replace(&mut self.outer, Around::At(at));
                    let e = self.condition();
                    self.outer = outer;
                    filter = Some(e?);
                }
                Clause::Order => {
                    self.order_list(&mut pick.order, None)?;
                    if pick.order.iter().any(crate::join::sort_is_distance) {
                        return self.err(
                            "pgvector's distance ranks a `get`: `where id in (get ... near \
                             <field> <vector> limit 1)`",
                        );
                    }
                }
                Clause::Limit => pick.limit = Some(self.count("limit")?),
                Clause::Returning => pick.returning = Some(self.projection_list()?),
                Clause::Require => require = Some(self.require()?),
                // None of `WRITES`.
                _ => break,
            }
        }
        if sql {
            self.columns();
        }
        // `near` ranks a `get`'s rows, scores and all; a write picks its
        // rows by `order`, which takes the distance as a key.
        if self.peek_kw("near") {
            return self.err(
                "a write picks its rows with `order`: `order distance(<field>, <point>) limit 1` \
                 for the nearest, or `where id in (get ... near <field> <vector> limit 1)`",
            );
        }
        let picks = pick.picks() || pick.returning.is_some();
        Ok((filter, require, picks.then(|| Box::new(pick))))
    }

    // ---------------------------------------------------- named statements

    /// Whether a definition's `check` or body is being read: never
    /// without named statements, so the module's parser asks nothing.
    fn defining(&self) -> bool {
        cfg!(feature = "statements") && self.def.is_some()
    }

    /// `put <c> $docs` in a definition's body: a parameter's documents,
    /// which the body refuses by its tree. Whether it read one.
    #[cfg(feature = "statements")]
    fn named_documents(&mut self, docs_param: &mut Option<usize>) -> Result<bool> {
        if !matches!(self.peek(), Tok::Named(_)) {
            return Ok(false);
        }
        *docs_param = Some(self.named_documents_param()?);
        Ok(true)
    }

    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn named_documents_param(&mut self) -> Result<usize> {
        let Tok::Named(n) = self.peek().clone() else {
            return self.err("a parameter's documents");
        };
        let i = self.named(&n)?;
        self.skip();
        Ok(i)
    }

    /// `$from` read as a value: the parameter it names. Out of line, as
    /// every path only a definition takes: inside `primary`, which every
    /// value of every text passes, it weighed on the texts that hold none.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn named_param(&mut self, n: &str) -> Result<Expr> {
        let i = self.named(n)?;
        self.skip();
        Ok(Expr::Param(i))
    }

    /// `$<i>` in a definition past the parameters it declares.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn past_params(&self, i: usize, declared: usize) -> Error {
        // `$n` is parameter `n - 1`, the lexer's, which refuses `$0`: short
        // of `usize::MAX`.
        #[allow(clippy::arithmetic_side_effects)]
        let n = i + 1;
        if self.def.as_deref().is_some_and(|d| d.bound.is_some()) {
            return self.error(BOUND_VALUES);
        }
        if self.def.as_deref().is_some_and(|d| d.scheduled) {
            return self.error(fennec_core::named::SCHEDULED_VALUES);
        }
        match self.def.as_deref().map(|d| d.hooked) {
            Some(Hooked::Condition) => {
                return self.error(fennec_core::named::HOOKED_CONDITION_VALUES)
            }
            Some(Hooked::Body) => {
                return self.error(&format!(
                    "`${n}`: the statement declares {declared} parameters, each read from the \
                     event, by name or by place"
                ))
            }
            _ => {}
        }
        self.error(&format!(
            "`${n}`: the statement declares {declared} parameters, read by name or by place, and \
             its claims by name, `$jwt.<claim>`"
        ))
    }

    /// SQL's `select transfer(...)` and `select * from transfer(...)`,
    /// refused: `sql` where the list and its `from` were read.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn routine_read(&self, sql: bool, c: &str) -> Error {
        self.error(&match sql {
            true => format!(
                "`{c}(...)` names no collection: a routine's rows are no table here, and a named \
                 statement runs with `call {c}(...)`"
            ),
            false => format!(
                "`{c}(...)` names no collection: a function reads a collection's rows, `select \
                 {c}(...) from <collection>`, and a named statement runs with `call {c}(...)`"
            ),
        })
    }

    #[cfg(not(feature = "statements"))]
    fn named_documents(&mut self, _: &mut Option<usize>) -> Result<bool> {
        Ok(false)
    }

    /// A named statement's name, next: one `call_<name>` fits a model's
    /// tool name with, and no word a statement begins with.
    #[cfg(feature = "statements")]
    fn statement_name(&mut self) -> Result<String> {
        let at = self.i;
        let name = self.ident()?;
        if !fennec_core::named::valid_name(&name) || is_command(&name) {
            self.i = at;
            return self.err(fennec_core::named::name_refused(&name));
        }
        Ok(name)
    }

    /// The parameter, or the claim, `$<n>` names: its place among the
    /// definition's parameters, or past them among its claims. Refused
    /// outside a definition, where parameters are numbered.
    #[cfg(feature = "statements")]
    fn named(&self, n: &str) -> Result<usize> {
        let Some(d) = self.def.as_deref() else {
            return self.err(format!(
                "`${n}` names a named statement's parameter; a statement sent alone numbers \
                 them, `$1`"
            ));
        };
        self.named_in(d, n)
    }

    #[cfg(feature = "statements")]
    fn named_in(&self, d: &Names, n: &str) -> Result<usize> {
        if d.bound.is_some() {
            return self.err(BOUND_VALUES);
        }
        if d.scheduled {
            return self.err(fennec_core::named::SCHEDULED_VALUES);
        }
        if d.hooked == Hooked::Condition {
            return self.err(fennec_core::named::HOOKED_CONDITION_VALUES);
        }
        if d.hooked == Hooked::Body && (n == "jwt" || n.starts_with("jwt.")) {
            return self.err(fennec_core::named::HOOKED_VALUES);
        }
        if n == "jwt" {
            return self
                .err("`$jwt` is the caller's token: a body reads a claim it declares, `$jwt.sub`");
        }
        if let Some(claim) = n.strip_prefix("jwt.") {
            if let Some((top, _)) = claim.split_once('.') {
                return self.err(format!(
                    "`${n}`: a claim is read whole, `$jwt.{top}`, and no path into it"
                ));
            }
            return match d.claims.iter().position(|c| c == claim) {
                // Two counts of the definition's names, each a token's.
                #[allow(clippy::arithmetic_side_effects)]
                Some(k) => Ok(d.params.len() + k),
                None => self.err(format!(
                    "`${n}` names no claim the statement declares: `claims ({claim} text)`"
                )),
            };
        }
        if n.contains('.') {
            return self.err(format!(
                "`${n}`: a parameter is read whole, and no path into it"
            ));
        }
        match d.params.iter().position(|p| p == n) {
            Some(i) => Ok(i),
            None => self.err(format!("`${n}` names no parameter the statement declares")),
        }
    }

    /// `create [or replace] statement ...`, at `statement`: the signature,
    /// then `as` and the body, which is held to what a body may hold
    /// ([`Definition::refused`]). The definition is the text's: no schema
    /// is read here, and nothing runs it yet.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn create_statement(&mut self, replace: bool) -> Result<Statement> {
        use fennec_core::named::*;
        if self.def.is_some() {
            return self.err(
                "a body defines no statement: a schema change is the server token's, and a \
                 statement holding one would hand it to every caller",
            );
        }
        self.skip();
        let at = self.i;
        let name = self.statement_name()?;
        if self.peek_kw("after") {
            return self.bound_statement(replace, name, at);
        }
        if self.peek_among(&["every", "at"]) {
            return self.scheduled_statement(replace, name, at);
        }
        if self.peek_kw("before") {
            return self.err(BEFORE);
        }
        if self.peek_kw("on") {
            if let Some(why) = self.on_hook() {
                return why;
            }
            if self.next_kw("hook") {
                return self.hooked_statement(replace, name, at, Vec::new(), 0, None);
            }
        }
        if !matches!(self.peek(), Tok::LParen) {
            return Err(self.taught(
                "a statement's parameters follow its name in parentheses, `()` for none: \
                 `create statement purge() ...`",
            ));
        }
        let paren = self.i;
        self.skip();
        let mut params: Vec<Param> = Vec::new();
        // Where the first parameter reading no part of a webhook's event
        // stands, and the first `from` (`from event.<path>`): what each
        // reads is read again by `hooked_statement`, which alone keeps it,
        // where `on hook` follows the parentheses.
        let (mut bare, mut from_at) = (None, None);
        while !matches!(self.peek(), Tok::RParen) {
            if params.len() == MAX_PARAMS {
                return self.err(format!(
                    "a statement declares at most {MAX_PARAMS} parameters"
                ));
            }
            let at = self.i;
            let mut source = None;
            let p = self.param(&mut source)?;
            if params.iter().any(|q| q.name == p.name) {
                self.i = at;
                return self.err(format!("`${}` is declared twice", p.name));
            }
            params.push(p);
            match source {
                Some((_, word)) => from_at.get_or_insert(word),
                None => bare.get_or_insert(at),
            };
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        if self.peek_kw("on") && self.next_kw("hook") {
            return self.hooked_statement(replace, name, at, params, paren, bare);
        }
        let (mut claims, mut public, mut scans) = (None, false, false);
        let (mut comment, mut check) = (None, None);
        let twice = |p: &Parser, what: &str| p.err(format!("`{what}` is written once"));
        loop {
            if self.peek_kw("claims") {
                if claims.is_some() {
                    return twice(self, "claims");
                }
                if check.is_some() {
                    return self.err("`claims` goes before `check`, which reads them");
                }
                self.skip();
                claims = Some(self.claims()?);
            } else if self.peek_kw("public") {
                if public {
                    return twice(self, "public");
                }
                self.skip();
                public = true;
            } else if self.peek_kw("scans") {
                if scans {
                    return twice(self, "scans");
                }
                self.skip();
                scans = true;
            } else if self.peek_kw("comment") {
                if comment.is_some() {
                    return twice(self, "comment");
                }
                self.skip();
                comment = Some(self.quoted_text(
                    "`comment` takes what the statement does, in quotes: `comment 'Moves an \
                     amount between two accounts'`",
                )?);
            } else if self.peek_kw("check") {
                if check.is_some() {
                    return twice(self, "check");
                }
                self.skip();
                let claims: &[Claim] = claims.as_deref().unwrap_or_default();
                self.def = Some(Box::new(Names::of(&params, claims)));
                let at = self.i;
                let e = self.condition();
                self.def = None;
                let e = e?;
                if let Some(why) = check_refused(&e) {
                    self.i = at;
                    return self.err(why);
                }
                check = Some(e);
            } else if self.peek_kw("after") {
                // Bound to writes: its values are the row's, so the
                // parentheses are what is refused.
                self.i = paren;
                return self.err(BOUND_VALUES);
            } else if self.peek_among(&["every", "at"]) {
                // Run by the clock: no one hands it a value.
                self.i = paren;
                return self.err(fennec_core::named::SCHEDULED_VALUES);
            } else if self.peek_kw("before") {
                return self.err(BEFORE);
            } else if self.peek_kw("on") {
                // `on hook` right after the parentheses was a webhook
                // consumer's; here it is past another clause.
                if let Some(why) = self.on_hook() {
                    return why;
                }
                if self.next_kw("hook") {
                    return self.err(HOOK_PLACE);
                }
                break;
            } else {
                break;
            }
        }
        // A parameter reading a webhook's event, and no hook to take one
        // from: refused at its `from` where a word follows, and where the
        // text ends -- or ends at `on` -- left to the next line, which may
        // hold `hook`.
        if let Some(word) = from_at {
            if !self.at_eof() && !self.peek_kw("on") {
                self.i = word;
                return self.err(FROM_UNHOOKED);
            }
        }
        let claims = claims.unwrap_or_default();
        if !self.eat_kw("as") {
            return Err(self.taught(
                "a statement's body follows `as`: `as get ...`, or `as begin <statement>; ... \
                 end`",
            ));
        }
        self.def = Some(Box::new(Names::of(&params, &claims)));
        let body = self.body();
        self.def = None;
        let (body, starts, block) = body?;
        let def = Definition {
            name,
            replace,
            params,
            claims,
            public,
            scans,
            comment,
            check,
            body,
            block,
            text: String::new(),
            after: None,
            schedule: None,
            hook: None,
        };
        self.defined(def, &starts, at)
    }

    /// `def`, read, held to what its tree alone refuses
    /// ([`Definition::refused`]), placed at the statement of the body it is
    /// about or at the name.
    #[cfg(feature = "statements")]
    fn defined(
        &mut self,
        def: fennec_core::named::Definition,
        starts: &[usize],
        at: usize,
    ) -> Result<Statement> {
        if let Some((which, why)) = def.refused() {
            // A body the text's end cut short may yet read: a `where`, a
            // list, a claim on the next line.
            self.cut |= self.at_eof();
            self.i = which.and_then(|k| starts.get(k).copied()).unwrap_or(at);
            return self.err(why);
        }
        Ok(Statement::CreateStatement(Box::new(def)))
    }

    /// `create [or replace] statement <name> after <event> [or <event> ...]
    /// <collection> [where <condition>] [comment '<text>'] [scans] as
    /// <body>`, at `after`: a statement bound to a collection's writes,
    /// with no parameters, claims, `check` or `public` -- its values are
    /// the row's, `new.<field>` and `old.<field>`, numbered as places in
    /// the body. Out of line, as every path only a definition takes.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn bound_statement(&mut self, replace: bool, name: String, at: usize) -> Result<Statement> {
        use fennec_core::named::{Binding, Definition};
        self.skip();
        let mut events = 0u8;
        loop {
            let event = self.i;
            // SQL's `update` and `delete` are `set` and `del` here, as
            // they are as statements.
            let bit = if self.eat_kw("insert") {
                Binding::INSERT
            } else if self.eat_kw("set") || self.eat_kw("update") {
                Binding::SET
            } else if self.eat_kw("del") || self.eat_kw("delete") {
                Binding::DEL
            } else {
                return Err(self.taught(
                    "a statement is bound after what happens to a row, `insert`, `set` or \
                     `del`: `after set orders`, `after insert or del likes`",
                ));
            };
            if events & bit != 0 {
                self.i = event;
                return self.err(format!("`{}` is named twice", Binding::events_named(bit)));
            }
            events |= bit;
            if !self.eat_kw("or") {
                break;
            }
        }
        // PostgreSQL's `after update on orders`: unconsumed, as SQL's
        // words with no FennecQL meaning are.
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        if self.peek_kw("on")
            && matches!(self.toks.get(self.i + 1).map(|t| &t.tok),
                Some(Tok::Ident(w)) if !among(w, &["where", "as", "comment", "scans"]))
        {
            return self.err(
                "a bound statement names its collection after its events, with no `on`: \
                 `after set orders`",
            );
        }
        let named = self.i;
        let collection = self.ident()?;
        if fennec_core::declared::own(&collection) {
            self.i = named;
            return self.err(format!(
                "`{collection}` is the database's own: no statement is bound to a collection \
                 whose name starts with `_`"
            ));
        }
        let bound = |condition| {
            Some(Box::new(Names {
                bound: Some(Bound {
                    events,
                    condition,
                    places: Vec::new(),
                }),
                ..Names::of(&[], &[])
            }))
        };
        let mut condition = None;
        if self.peek_kw("when") {
            return self.err(
                "a bound statement's condition is its `where`: `after set orders where \
                 new.status = 'paid'`",
            );
        }
        if self.eat_kw("where") {
            self.def = bound(true);
            let from = self.i;
            let e = self.condition();
            self.def = None;
            let e = e?;
            if let Some(why) = fennec_core::named::condition_refused(&e) {
                self.i = from;
                return self.err(why);
            }
            condition = Some(e);
        }
        let (mut comment, mut scans) = (None, false);
        loop {
            if self.peek_kw("comment") {
                if comment.is_some() {
                    return self.err("`comment` is written once");
                }
                self.skip();
                comment = Some(self.quoted_text(
                    "`comment` takes what the statement does, in quotes: `comment 'A ledger \
                     line for each order paid'`",
                )?);
            } else if self.peek_kw("scans") {
                if scans {
                    return self.err("`scans` is written once");
                }
                self.skip();
                scans = true;
            } else if self.peek_among(&["claims", "check", "public"]) {
                return self.err(BOUND_VALUES);
            } else if self.peek_among(&["every", "at"]) {
                return self.err(fennec_core::named::SCHEDULED_AND_BOUND);
            } else if self.peek_kw("on") && self.hook_after() {
                return self.err(fennec_core::named::HOOKED_AND_OTHER);
            } else {
                break;
            }
        }
        if !self.eat_kw("as") {
            return Err(self.taught(
                "a bound statement's body follows its collection, its `where` and `as`: `as \
                 insert ledger {order: new.id}`, or `as begin <statement>; ... end`",
            ));
        }
        self.def = bound(false);
        let body = self.body();
        let places = self
            .def
            .take()
            .and_then(|d| d.bound)
            .map(|b| b.places)
            .unwrap_or_default();
        let (body, starts, block) = body?;
        let def = Definition {
            name,
            replace,
            params: Vec::new(),
            claims: Vec::new(),
            public: false,
            scans,
            comment,
            check: None,
            body,
            block,
            text: String::new(),
            after: Some(Box::new(Binding {
                collection,
                events,
                condition,
                places,
            })),
            schedule: None,
            hook: None,
        };
        self.defined(def, &starts, at)
    }

    /// `create [or replace] statement <name> (every <interval> | at
    /// '<cron>') [in '<zone>'] [comment '<text>'] [scans] as <body>`, at
    /// `every` or `at`: a statement run by the clock, with no parameters,
    /// claims, `check` or `public` -- no one calls it -- whose body reads
    /// `slot()`. The schedule is read into what it means, `bucket`'s
    /// interval or cron's masks, each refusal the text alone answers at
    /// the word it is about. Out of line, as every path only a definition
    /// takes.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn scheduled_statement(&mut self, replace: bool, name: String, at: usize) -> Result<Statement> {
        use fennec_core::named::{
            Cron, Definition, Schedule, When, SCHEDULED_AND_BOUND, SCHEDULED_VALUES,
        };
        let when = if self.eat_kw("every") {
            let from = self.i;
            // A place among the tokens, one on.
            #[allow(clippy::arithmetic_side_effects)]
            let (n, unit) = match (self.peek(), self.toks.get(self.i + 1).map(|t| &t.tok)) {
                (Tok::Int(n), Some(Tok::Ident(u)))
                    if !among(u, &["as", "in", "comment", "scans"]) =>
                {
                    (*n, self.unit(*n, u)?)
                }
                (Tok::Int(_), next) => {
                    // `every 1` at the text's end: the unit may be the next
                    // line's, so the shell goes on rather than refuse.
                    self.cut |= matches!(next, Some(Tok::Eof) | None);
                    return Err(self.taught(
                        "`every` takes an interval, a whole number and its unit: `every 15m`, \
                         `every 1h`, `every 1d`, `every 1w`, `every 1mo`",
                    ));
                }
                _ => {
                    return Err(self.taught(
                        "`every` takes an interval, a whole number and its unit: `every 15m`, \
                         `every 1h`, `every 1d`, `every 1w`, `every 1mo`",
                    ))
                }
            };
            match fennec_core::named::period(n, &unit) {
                Ok(iv) => {
                    // Past the number and its unit, found here.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.i += 2;
                    }
                    When::Every(iv)
                }
                Err(why) => {
                    self.i = from;
                    return self.err(why);
                }
            }
        } else {
            self.skip();
            let from = self.i;
            let cron = self.quoted_text(
                "`at` takes a cron expression in quotes, its five fields `minute hour \
                 day-of-month month day-of-week`: `at '0 3 * * *'`",
            )?;
            match Cron::read(&cron) {
                Ok(c) => When::At(c),
                Err(why) => {
                    self.i = from;
                    return self.err(why);
                }
            }
        };
        let mut zone = None;
        if self.eat_kw("in") {
            let from = self.i;
            let z = self.quoted_text(
                "`in` names the clock the schedule reads, in quotes: one of IANA's zones, `in \
                 'Europe/Berlin'`, or an offset, `in '+03:00'`",
            )?;
            // The binary's table, as `bucket` reads it: a zone it lacks is
            // a clock no run of this build could read. The tree holds the
            // zone read, never its spelling: `'utc'` is no zone, as `'Z'`
            // and `'+00:00'` are, and `'europe/berlin'` `Europe/Berlin`.
            match fennec_core::tz::spelled(&z) {
                Ok(read) => zone = read,
                Err(_) => {
                    self.i = from;
                    return self.err(format!(
                        "`'{z}'` is no time zone this build holds: one of IANA's by its name, \
                         `'Europe/Berlin'`, or an offset, `'+03:00'`"
                    ));
                }
            }
        }
        let (mut comment, mut scans) = (None, false);
        loop {
            if self.peek_kw("comment") {
                if comment.is_some() {
                    return self.err("`comment` is written once");
                }
                self.skip();
                comment = Some(self.quoted_text(
                    "`comment` takes what the statement does, in quotes: `comment 'Lapses each \
                     hold whose time is up'`",
                )?);
            } else if self.peek_kw("scans") {
                if scans {
                    return self.err("`scans` is written once");
                }
                self.skip();
                scans = true;
            } else if self.peek_among(&["claims", "check", "public"])
                || matches!(self.peek(), Tok::LParen)
            {
                return self.err(SCHEDULED_VALUES);
            } else if self.peek_kw("after") {
                return self.err(SCHEDULED_AND_BOUND);
            } else if self.peek_kw("on") && self.hook_after() {
                return self.err(fennec_core::named::HOOKED_AND_OTHER);
            } else if self.peek_among(&["every", "at"]) {
                return self.err(
                    "a statement has one schedule: two times are two statements, or one cron \
                     expression naming both, `at '0 9,17 * * *'`",
                );
            } else if self.peek_kw("in") {
                return self.err(
                    "`in '<zone>'` follows the schedule whose clock it names: `every 1d in \
                     'Europe/Berlin' comment '...'`",
                );
            } else {
                break;
            }
        }
        if !self.eat_kw("as") {
            return Err(self.taught(
                "a scheduled statement's body follows its schedule and `as`: `as del sessions \
                 where until < now()`, or `as begin <statement>; ... end`",
            ));
        }
        self.def = Some(Box::new(Names {
            scheduled: true,
            ..Names::of(&[], &[])
        }));
        let body = self.body();
        self.def = None;
        let (body, starts, block) = body?;
        let def = Definition {
            name,
            replace,
            params: Vec::new(),
            claims: Vec::new(),
            public: false,
            scans,
            comment,
            check: None,
            body,
            block,
            text: String::new(),
            after: None,
            schedule: Some(Box::new(Schedule { when, zone })),
            hook: None,
        };
        self.defined(def, &starts, at)
    }

    /// Whether the token after this one is the word `kw`.
    #[cfg(feature = "statements")]
    // A place among the tokens, one on.
    #[allow(clippy::arithmetic_side_effects)]
    fn next_kw(&self, kw: &str) -> bool {
        matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Ident(w)) if w.eq_ignore_ascii_case(kw))
    }

    /// At `on` past a binding's or a schedule's clauses: whether `hook`
    /// follows, or the text's end, marked cut short -- `hook` may be the
    /// next line's -- where a statement run two ways is refused in the
    /// hook's words, as the plain form leaves `on` open at a line's end.
    #[cfg(feature = "statements")]
    fn hook_after(&mut self) -> bool {
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let end = matches!(
            self.toks.get(self.i + 1).map(|t| &t.tok),
            Some(Tok::Eof) | None
        );
        self.cut |= end;
        end || self.next_kw("hook")
    }

    /// At `on` in a definition: `None` before `hook`, and before the
    /// text's end, which is marked cut short -- `hook` may be the next
    /// line's. Before any other word, the refusal naming the form, at
    /// that word.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn on_hook(&mut self) -> Option<Result<Statement>> {
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let next = self.toks.get(self.i + 1).map(|t| &t.tok);
        match next {
            Some(Tok::Eof) | None => {
                self.cut = true;
                None
            }
            _ if self.next_kw("hook") => None,
            _ => {
                // Past `on`, a word after it.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 1;
                }
                Some(self.err(
                    "`on` names the hook whose events a statement takes: `on hook stripe`, the \
                     path its sender is told, `/_hooks/stripe`",
                ))
            }
        }
    }

    /// `create [or replace] statement <name> [($p <type> from <source>,
    /// ...)] on hook <hook> [where <condition>] [comment '<text>'] [check
    /// <expr>] [scans] as <body>`, at `on`: a statement taking the events
    /// another service sends, called by no token -- no claims, `$jwt` or
    /// `public` -- each parameter reading a part of the event, read again
    /// from the parentheses at `paren` for it (`bare`, where the first
    /// that reads none stands), its condition the event's paths and
    /// literals alone. Out of line, as every path only a definition takes:
    /// kept by `create_statement`, what the parameters read was a vector
    /// its every return dropped.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn hooked_statement(
        &mut self,
        replace: bool,
        name: String,
        at: usize,
        params: Vec<fennec_core::named::Param>,
        paren: usize,
        bare: Option<usize>,
    ) -> Result<Statement> {
        use fennec_core::named::{
            hook_condition_refused, hook_name_refused, valid_name, Definition, Param, Webhook,
            HOOKED_AND_OTHER, HOOKED_PARAMS, HOOKED_VALUES,
        };
        if let Some(dollar) = bare {
            self.i = dollar;
            return self.err(HOOKED_PARAMS);
        }
        // What each parameter reads, its list read again: read once
        // already, it reads alike.
        let on = self.i;
        let mut sources = Vec::with_capacity(params.len());
        self.i = paren;
        for _ in &params {
            // Past the `(` or the `,` of a list read once already, before
            // `on`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.i += 1;
            }
            let mut source = None;
            self.param(&mut source)?;
            sources.extend(source.map(|(s, _)| s));
        }
        // Past `on` and `hook`, both found here by the callers.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.i = on + 2;
        }
        let named = self.i;
        let hook = self.ident()?;
        if !valid_name(&hook) {
            self.i = named;
            return self.err(hook_name_refused(&hook));
        }
        // The condition names no parameter, by name or by place: each is
        // refused where it stands.
        let names = |hooked| {
            let params: &[Param] = match hooked {
                Hooked::Body => &params,
                _ => &[],
            };
            Some(Box::new(Names {
                hooked,
                ..Names::of(params, &[])
            }))
        };
        let mut condition = None;
        if self.eat_kw("where") {
            self.def = names(Hooked::Condition);
            let from = self.i;
            let e = self.condition();
            self.def = None;
            let e = e?;
            if let Some(why) = hook_condition_refused(&e) {
                self.i = from;
                return self.err(why);
            }
            condition = Some(e);
        }
        let (mut comment, mut check, mut scans) = (None, None, false);
        let twice = |p: &Parser, what: &str| p.err(format!("`{what}` is written once"));
        loop {
            if self.peek_kw("comment") {
                if comment.is_some() {
                    return twice(self, "comment");
                }
                self.skip();
                comment = Some(self.quoted_text(
                    "`comment` takes what the statement does, in quotes: `comment 'Marks the order \
                     an intent paid'`",
                )?);
            } else if self.peek_kw("check") {
                if check.is_some() {
                    return twice(self, "check");
                }
                self.skip();
                self.def = names(Hooked::Body);
                let from = self.i;
                let e = self.condition();
                self.def = None;
                let e = e?;
                if let Some(why) = fennec_core::named::check_refused(&e) {
                    self.i = from;
                    return self.err(why);
                }
                check = Some(e);
            } else if self.peek_kw("scans") {
                if scans {
                    return twice(self, "scans");
                }
                self.skip();
                scans = true;
            } else if self.peek_among(&["claims", "public"]) {
                return self.err(HOOKED_VALUES);
            } else if self.peek_among(&["after", "every", "at"]) {
                return self.err(HOOKED_AND_OTHER);
            } else if self.peek_kw("before") {
                return self.err(BEFORE);
            } else if self.peek_kw("on") && self.next_kw("hook") {
                return self.err(
                    "a statement takes one hook's events: two hooks are two statements, each \
                     `on hook <name>`",
                );
            } else if self.peek_kw("where") {
                return self.err(
                    "a hook's condition follows its name: `on hook stripe where event.type = \
                     'payment_intent.succeeded' comment '...'`",
                );
            } else if matches!(self.peek(), Tok::LParen) {
                return self.err(
                    "a webhook consumer's parameters follow its name, before `on hook`: `create \
                     statement <n>($p text from event.id) on hook stripe as ...`",
                );
            } else {
                break;
            }
        }
        if !self.eat_kw("as") {
            return Err(self.taught(
                "a webhook consumer's body follows its hook, its `where` and `as`: `as set orders \
                 {status: 'paid'} where ref = $order require 1`, or `as begin <statement>; ... \
                 end`",
            ));
        }
        self.def = names(Hooked::Body);
        let body = self.body();
        self.def = None;
        let (body, starts, block) = body?;
        let def = Definition {
            name,
            replace,
            params,
            claims: Vec::new(),
            public: false,
            scans,
            comment,
            check,
            body,
            block,
            text: String::new(),
            after: None,
            schedule: None,
            hook: Some(Box::new(Webhook {
                name: hook,
                condition,
                sources,
            })),
        };
        self.defined(def, &starts, at)
    }

    /// After `from` in a parameter, `$name <type>` read: what of a
    /// webhook's event it reads ([`event_part`]), where its `from` stands
    /// and where its path does. Held to the type at the path's word
    /// ([`fennec_core::named::source_refused`]) once the parameter is
    /// read, with its default. Out of line: a definition's alone.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn hook_source(&mut self) -> Result<(fennec_core::named::Source, usize, usize)> {
        let from = self.i;
        self.skip();
        let at = self.i;
        let source = match self.peek() {
            Tok::Ident(path) | Tok::Keys(path) | Tok::Every(path) => event_part(path),
            _ => Err(false),
        };
        match source {
            Ok(s) => {
                self.skip();
                Ok((s, from, at))
            }
            Err(true) => self.err(
                "of the hook's own values a parameter reads `hook.id`, the event's key, `hook.at`, \
                 the time its signature covers, and `hook.event`, GitHub's event's name",
            ),
            Err(false) => Err(self.taught(FROM_FORMS)),
        }
    }

    /// A name in a webhook consumer's condition or body, `name` stepped
    /// past: no row is new or old, and in the condition the event's path,
    /// `event.<key>...`, or `hook.event` ([`event_part`]), kept with
    /// `event.` and `hook.` in lower case so `EVENT.type` is `event.type`'s
    /// tree -- its keys held to what a path names by
    /// [`fennec_core::named::hook_condition_refused`]. In the body, the
    /// field it names, as anywhere: `event.type` is the path `type` into a
    /// collection's field `event`.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn hooked_field(&mut self, name: String, condition: bool) -> Result<Expr> {
        use fennec_core::named::Source;
        // Back over the name the caller stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        if row_field(&name).is_some() {
            self.i -= 1;
            return self.err(hooked_row(&name));
        }
        if !condition {
            return Ok(Expr::Field(name));
        }
        let why = match event_part(&name) {
            Ok(Source::Event(keys)) if !keys.is_empty() => {
                return Ok(Expr::Field(format!("event.{keys}")))
            }
            Ok(Source::HookEvent) => return Ok(Expr::Field("hook.event".into())),
            Ok(Source::Event(_)) => {
                "the whole event is a parameter's, `$e json from event`: a hook's condition reads \
                 a path into it, `event.type`"
            }
            Ok(_) | Err(true) => {
                "of the hook's own values a condition reads `hook.event` -- `hook.id` and \
                 `hook.at` are a parameter's, `$key text from hook.id`"
            }
            Err(false) => {
                "a hook's condition reads the event, `event.<path>`, and `hook.event` -- a bare \
                 name has no row to be read from"
            }
        };
        // Back over the name the caller stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.i -= 1;
        }
        self.err(format!("`{name}`: {why}"))
    }

    /// `event.metadata."order-id"` where a value stands: in a webhook
    /// consumer's condition the event's path, as a name is; in its body
    /// refused naming where a hook reads one; anywhere else refused as
    /// SQL's quoted name is ([`Parser::quoted`]) -- `o."total"` is
    /// written `o.total` -- and a key no name reads as, told what reads it.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn keys_field(&mut self, path: String) -> Result<Expr> {
        let hooked = self.def.as_deref().map(|d| d.hooked);
        if hooked == Some(Hooked::Condition) {
            self.skip();
            return self.hooked_field(path, true);
        }
        let named = |key: &str| {
            let mut c = key.chars();
            c.next().is_some_and(|c| c.is_alphabetic() || c == '_')
                && c.all(|c| c.is_alphanumeric() || c == '_')
        };
        self.err(match hooked {
            Some(Hooked::Body) => "a quoted key reads a webhook's event, in its condition and its \
                                   parameters' `from`: the body reads the event through its \
                                   parameters, `$id text from event.metadata.\"order-id\"`"
                .to_string(),
            _ => match path.split('.').find(|k| !named(k)) {
                Some(key) => format!(
                    "`{key}` is a key no path names, which are a letter or `_`, then letters, \
                     digits and `_`: read the whole field, `select {}`, or over REST the key as \
                     it stands, `?{path}=eq.1`",
                    path.split('.').next().unwrap_or_default()
                ),
                None => format!("`{path}`, its keys bare, not in double quotes: {QUOTED}"),
            },
        })
    }

    /// `slot()` in a definition, its `(` read: the instant of the slot a
    /// scheduled statement runs for, read in its body alone, as `new.` is
    /// in a binding's. Out of a definition it is what it is on main, a
    /// call the engine finds no function for.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn slot(&mut self) -> Result<Expr> {
        // Back over `slot(`, which `primary` stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        if !self.def.as_deref().is_some_and(|d| d.scheduled) {
            self.i -= 2;
            return self.err(
                "`slot()` is the instant of the slot a scheduled statement runs for, read in its \
                 body alone: `create statement <name> every 1d as set plans {period: slot()} ...`",
            );
        }
        if !matches!(self.peek(), Tok::RParen) {
            return self.err("`slot()` takes no argument: it is the instant of the run's slot");
        }
        self.skip();
        Ok(Expr::Call("slot".into(), Vec::new()))
    }

    /// `new.<field>` or `old.<field>` in a bound statement, `name` stepped
    /// past: in its condition the row's field, as written; in its body a
    /// place, `Expr::Param(k)`. Each refused where an event it is bound to
    /// has no such row, and a bare name in the condition, which has no row
    /// to be read from. Anywhere else in a definition, the field.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn defined_field(&mut self, name: String) -> Result<Expr> {
        use fennec_core::named::{Binding, Place};
        // Back over the name `primary` stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        if row_field(&name).is_some() && self.def.as_deref().is_some_and(|d| d.scheduled) {
            self.i -= 1;
            return self.err(scheduled_row(&name));
        }
        match self.def.as_deref().map(|d| d.hooked) {
            Some(Hooked::Condition) => return self.hooked_field(name, true),
            Some(Hooked::Body) => return self.hooked_field(name, false),
            _ => {}
        }
        let Some((events, condition)) = self
            .def
            .as_deref()
            .and_then(|d| d.bound.as_ref())
            .map(|b| (b.events, b.condition))
        else {
            return Ok(Expr::Field(name));
        };
        let (old, field) = match row_field(&name) {
            Some(read) => read,
            _ if condition => {
                // Back over the name `primary` stepped past.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i -= 1;
                }
                return self.err(format!(
                    "`{name}`: a bound statement's condition reads the row as written, \
                     `new.<field>`, and as it stood, `old.<field>` -- a bare name has no row to \
                     be read from"
                ));
            }
            _ => return Ok(Expr::Field(name)),
        };
        let bound = Binding::events_named(events);
        // Back over the name `primary` stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        if old && events & Binding::INSERT != 0 {
            self.i -= 1;
            return self.err(format!(
                "`{name}`: a row made has no row before it, and this statement is bound after \
                 `{bound}` -- `old.` is read where every event is `set` or `del`"
            ));
        }
        // Back over the name `primary` stepped past.
        #[allow(clippy::arithmetic_side_effects)]
        if !old && events & Binding::DEL != 0 {
            self.i -= 1;
            return self.err(format!(
                "`{name}`: a row taken out leaves none, and this statement is bound after \
                 `{bound}` -- `new.` is read where every event is `insert` or `set`"
            ));
        }
        if condition {
            // Kept lower-case, as the body's places are, so `NEW.s` is
            // `new.s`'s tree and digest.
            let row = if old { "old." } else { "new." };
            return Ok(Expr::Field(match name.starts_with(row) {
                true => name,
                false => format!("{row}{field}"),
            }));
        }
        let field = field.to_string();
        let Some(b) = self.def.as_deref_mut().and_then(|d| d.bound.as_mut()) else {
            return Ok(Expr::Field(name));
        };
        let k = match b
            .places
            .iter()
            .position(|p| p.old == old && p.field == field)
        {
            Some(k) => k,
            // One place at least, the `push`'s.
            #[allow(clippy::arithmetic_side_effects)]
            None => {
                b.places.push(Place { old, field });
                b.places.len() - 1
            }
        };
        Ok(Expr::Param(k))
    }

    /// An inner `get` in a bound statement's condition, at its `get`: the
    /// condition reads the row alone, refused here before the inner get's
    /// own names would be as bare ones.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn condition_reads_elsewhere(&self) -> Result<()> {
        let bound = self.def.as_deref().and_then(|d| d.bound.as_ref());
        if bound.is_some_and(|b| b.condition) {
            return self.err(
                "a bound statement's condition reads the row alone: a read of another \
                 collection is its body's guard, `get ... require 1 else '<why>'`",
            );
        }
        if self
            .def
            .as_deref()
            .is_some_and(|d| d.hooked == Hooked::Condition)
        {
            return self.err(
                "a hook's condition reads the event alone: a read of a collection is its body's \
                 guard, `get ... require 1 else '<why>'`",
            );
        }
        Ok(())
    }

    /// A name where a bound statement's body takes one -- a list's, a
    /// key's -- that is the row's: `new.` and `old.` are values, read where
    /// a value stands.
    #[cfg(feature = "statements")]
    #[cold]
    #[inline(never)]
    fn pair_named(&mut self, name: &str) -> Result<()> {
        // Back over the key `pairs` read.
        #[allow(clippy::arithmetic_side_effects)]
        if row_field(name).is_some() && self.def.as_deref().is_some_and(|d| d.scheduled) {
            self.i -= 1;
            return self.err(scheduled_row(name));
        }
        // Back over the key `pairs` read.
        #[allow(clippy::arithmetic_side_effects)]
        if row_field(name).is_some() && self.def.as_deref().is_some_and(|d| d.hooked != Hooked::No)
        {
            self.i -= 1;
            return self.err(hooked_row(name));
        }
        let bound = self.def.as_deref().is_some_and(|d| d.bound.is_some());
        // Back over the key `pairs` read.
        #[allow(clippy::arithmetic_side_effects)]
        if bound && row_field(name).is_some() {
            self.i -= 1;
            return self.err(format!(
                "`{name}` is a value of the row the write wrote, read where a value stands \
                 (`{{order: {name}}}`, `where id = {name}`), and names no field here"
            ));
        }
        Ok(())
    }

    #[cfg(not(feature = "statements"))]
    fn create_statement(&mut self, _replace: bool) -> Result<Statement> {
        self.err(UNBUILT)
    }

    /// `$name type [from <source>] [= <literal>]`; what of a webhook's
    /// event it reads, where it says, and where its `from` stands, into
    /// `source`.
    #[cfg(feature = "statements")]
    fn param(
        &mut self,
        source: &mut Option<(fennec_core::named::Source, usize)>,
    ) -> Result<fennec_core::named::Param> {
        let name = match self.peek() {
            Tok::Named(n) if n == "jwt" || n.starts_with("jwt.") => {
                return self.err(
                    "`$jwt` is the caller's token: a claim is declared in `claims (sub text)`",
                )
            }
            Tok::Named(n) if fennec_core::named::valid_name(n) => n.clone(),
            Tok::Named(n) => {
                let n = n.clone();
                return self.err(format!(
                    "`${n}` is no parameter's name: ASCII letters, digits and `_`, at most {} \
                     bytes",
                    fennec_core::named::MAX_NAME
                ));
            }
            Tok::Ident(n) => {
                let n = n.clone();
                return self.err(format!("a parameter is named with its `$`: `${n} <type>`"));
            }
            _ => {
                return Err(self.taught(
                    "a parameter is `$<name> <type>`, read in the body as `$<name>` or by its \
                     place, `$1`",
                ))
            }
        };
        self.skip();
        let ty = self.data_type()?;
        // `from event.<path>`: a webhook consumer's, what of its event the
        // parameter reads.
        let from = match self.peek_kw("from") {
            true => Some(self.hook_source()?),
            false => None,
        };
        let mut default = None;
        if matches!(self.peek(), Tok::Eq) {
            self.skip();
            let (mark, at) = (self.depth, self.i);
            let e = self.deepen().and_then(|_| self.operand());
            self.depth = mark;
            default = match e? {
                Expr::Lit(v) => Some(v),
                _ => {
                    self.i = at;
                    return self.err("a parameter's default is a literal: `$n int = 10`");
                }
            };
            if self.peek_kw("from") {
                return self.err(
                    "a parameter's `from` goes before its default: `$order text from \
                     event.data.object.metadata.order = ''`",
                );
            }
        }
        let p = fennec_core::named::Param { name, ty, default };
        // The call's own check, asked here once: a default its type does not
        // take was refused at the call that left it out, a schedule's or a
        // hook's long after. A stored definition reads as it did.
        if let Some(v) = p.default.clone().filter(|_| !crate::stored()) {
            if let Err(why) = p.read("the default of", v) {
                return self.err(why);
            }
        }
        if let Some((s, word, at)) = from {
            if let Some(why) = fennec_core::named::source_refused(&p, &s) {
                self.i = at;
                return self.err(why);
            }
            *source = Some((s, word));
        }
        Ok(p)
    }

    /// `(<name> <type> [from "<claim>"], ...)` after `claims`: the token's
    /// claims the body reads as `$jwt.<name>`.
    #[cfg(feature = "statements")]
    fn claims(&mut self) -> Result<Vec<fennec_core::named::Claim>> {
        use fennec_core::named::{valid_name, Claim, MAX_CLAIMS};
        self.expect(Tok::LParen)?;
        if matches!(self.peek(), Tok::RParen) {
            return self.err("`claims` declares the claims the body reads: `claims (sub text)`");
        }
        let mut out: Vec<Claim> = Vec::new();
        loop {
            if out.len() == MAX_CLAIMS {
                return self.err(format!("a statement declares at most {MAX_CLAIMS} claims"));
            }
            let at = self.i;
            let name = self.ident()?;
            if !valid_name(&name) {
                self.i = at;
                return self.err(format!(
                    "`{name}` is no claim's name here: give it one, `groups [text] from \
                     \"{name}\"`"
                ));
            }
            let ty = self.data_type()?;
            let mut from = None;
            if self.eat_kw("from") {
                from = Some(self.quoted_text(
                    "`from` names the token's claim in quotes: `from \"cognito:groups\"`",
                )?);
            }
            let claim = Claim {
                from: from.filter(|f| *f != name),
                name,
                ty,
            };
            if let Some(c) = out
                .iter()
                .find(|c| c.name == claim.name || c.claim() == claim.claim())
            {
                self.i = at;
                return self.err(format!("the claim `{}` is declared twice", c.claim()));
            }
            out.push(claim);
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        Ok(out)
    }

    /// A text in quotes, not empty, next; refused with `why` otherwise --
    /// at the text's end as cut short, which a next line moves.
    #[cfg(feature = "statements")]
    fn quoted_text(&mut self, why: &str) -> Result<String> {
        match self.peek() {
            Tok::Single(t) | Tok::Str(t) if !t.is_empty() => {
                let t = t.clone();
                self.skip();
                Ok(t)
            }
            _ => Err(self.taught(why)),
        }
    }

    /// After `as`: one statement, or `begin`, statements cut by `;`, and
    /// `end` -- with where each began, and whether it was `begin ... end`.
    /// At the text's end before `end`, refused as cut short, which the
    /// shell reads as "go on": no bracket of the lexer's holds it open.
    #[cfg(feature = "statements")]
    #[allow(clippy::type_complexity)]
    fn body(&mut self) -> Result<(Vec<Statement>, Vec<usize>, bool)> {
        if !self.eat_kw("begin") {
            let at = self.i;
            return Ok((vec![self.statement()?], vec![at], false));
        }
        let (mut out, mut starts) = (Vec::new(), Vec::new());
        loop {
            self.semis();
            if self.eat_kw("end") {
                return Ok((out, starts, true));
            }
            if self.at_eof() {
                return Err(self.taught("a body begun with `begin` ends with `end`"));
            }
            if out.len() == fennec_core::named::MAX_BODY {
                return self.err(format!(
                    "a body holds at most {} statements",
                    fennec_core::named::MAX_BODY
                ));
            }
            starts.push(self.i);
            out.push(self.statement()?);
            if !matches!(self.peek(), Tok::Semi) && !self.peek_kw("end") {
                return Err(self.taught("a body's statements are cut by `;`, and `end` closes it"));
            }
        }
    }

    /// `call <name> [{...} | $n] [as {...} | as $n]`, and SQL's `CALL
    /// <name>(<arguments>)`: the arguments are values, matched to the
    /// signature by the engine, since the parser reads no schema.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn call_statement(&mut self) -> Result<Statement> {
        use fennec_core::named::{Args, Call};
        let at = self.i;
        self.skip();
        let name = match self.statement_name() {
            Ok(name) => name,
            // `call` at the text's end: a name to come, or the alias of the
            // statement before it (`select a call`, with `from t` to come),
            // which reserves no word. Not consumed, and cut short, so the
            // reading holds the two together until the next line says.
            Err(e) if self.at_eof() => {
                self.i = at;
                self.cut = true;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        // `call transfer` at a line's end: its document may come on the
        // next.
        self.cut |= self.at_eof();
        let args = match self.peek() {
            Tok::LBrace => Args::Named(self.call_document()?),
            Tok::Param(i) => {
                let i = *i;
                self.skip();
                Args::Param(i)
            }
            Tok::Named(n) => {
                let n = n.clone();
                let i = self.named(&n)?;
                self.skip();
                Args::Param(i)
            }
            Tok::LParen => self.sql_arguments()?,
            _ => Args::None,
        };
        let claims = match self.eat_kw("as") {
            false => None,
            true => Some(match self.peek() {
                Tok::LBrace => Args::Named(self.call_document()?),
                Tok::Param(i) => {
                    let i = *i;
                    self.skip();
                    Args::Param(i)
                }
                _ => {
                    return Err(self.taught(
                        "`as` takes the claims a call is made with: `as {sub: 'alice'}`, or a \
                         parameter holding them, `as $2`",
                    ))
                }
            }),
        };
        Ok(Statement::Call(Box::new(Call { name, args, claims })))
    }

    #[cfg(not(feature = "statements"))]
    fn call_statement(&mut self) -> Result<Statement> {
        self.err(UNBUILT)
    }

    /// `{from: 1, to: $2}`: a call's arguments, or its claims, by name --
    /// each a value, none twice.
    #[cfg(feature = "statements")]
    fn call_document(&mut self) -> Result<Vec<(String, Expr)>> {
        let at = self.i;
        let pairs = self.object()?;
        // Those before each looked up once they are many, as a document's are
        // ([`Self::fields_once`]): 130 982 names, a megabyte that any caller
        // sends, were each compared with every other for a minute.
        let mut met = Places::default();
        for (k, (name, e)) in pairs.iter().enumerate() {
            let why = if name.contains('.') {
                format!("`{name}`: an argument is named by its parameter, and no path")
            } else if met.find(&pairs[..k], name, |(n, _)| n).is_some() {
                format!("`{name}` is given twice")
            } else if let Some(why) = not_a_value(e) {
                why
            } else {
                #[cfg(target_arch = "wasm32")]
                met.room()?;
                met.add(&pairs[..=k], |(n, _)| n);
                continue;
            };
            self.i = at;
            return self.err(why);
        }
        Ok(pairs)
    }

    /// SQL's `(1, 2, amount => 300)` after `CALL <name>`: by place, then
    /// any by name, as PostgreSQL's -- all by name the call `{...}` makes,
    /// none the call with no arguments.
    #[cfg(feature = "statements")]
    fn sql_arguments(&mut self) -> Result<fennec_core::named::Args> {
        use fennec_core::named::Args;
        self.expect(Tok::LParen)?;
        let (mut placed, mut named) = (Vec::new(), Vec::<(String, Expr)>::new());
        let mut met = Places::default();
        while !matches!(self.peek(), Tok::RParen) {
            let at = self.i;
            // A place among the tokens, one and two on.
            #[allow(clippy::arithmetic_side_effects)]
            let by_name = matches!(self.peek(), Tok::Ident(_))
                && matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Eq))
                && matches!(self.toks.get(self.i + 2).map(|t| &t.tok), Some(Tok::Gt));
            let key = match by_name {
                true => {
                    let k = self.ident()?;
                    // Past the `=` and the `>` found after the name.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.i += 2;
                    }
                    Some(k)
                }
                false => None,
            };
            let e = self.expr()?;
            if let Some(why) = not_a_value(&e) {
                self.i = at;
                return self.err(why);
            }
            match key {
                Some(k) if met.find(&named, &k, |(n, _)| n).is_some() => {
                    self.i = at;
                    return self.err(format!("`{k}` is given twice"));
                }
                Some(k) => {
                    #[cfg(target_arch = "wasm32")]
                    met.room()?;
                    named.push((k, e));
                    met.add(&named, |(n, _)| n);
                }
                None if !named.is_empty() => {
                    self.i = at;
                    return self.err(
                        "an argument by place goes before those by name: `CALL transfer(1, 2, \
                         amount => 300)`",
                    );
                }
                None => placed.push(e),
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        Ok(match (placed.is_empty(), named.is_empty()) {
            (true, true) => Args::None,
            (true, false) => Args::Named(named),
            _ => Args::Placed(placed, named),
        })
    }

    // -------------------------------------------------------- expression grammar
    // expr    := or
    // or      := and ( "or" and )*
    // and     := not ( "and" not )*
    // not     := "not" not | cmp
    // cmp     := arith ( op arith )?   (arith below)
    // primary := literal | ident | call | "(" expr ")" | list

    // How deep the tree is, known as it is built. A node stands at a
    // level, `depth`, one under its parent's; a value, a field and a
    // parameter stand at none. A node built over what was read before it
    // -- `a or b`'s `or` over `a`, `n = 1`'s comparison over `n`, `x is
    // not null`'s two over `x` -- is stacked over it ([`Parser::sink`]):
    // every level what was read holds goes one down, `peak` with them, and
    // what follows the operator is read under it ([`Parser::under`]). So
    // `peak` is the tree's depth, and the limit refuses a node past it as
    // it stands: the depth of a chain was given back where the chain
    // ended, and parentheses around a chain around parentheses added their
    // chains -- 511 + 510 + ... + 1 levels of `+` in 263 KB of text --
    // which every reader past the parser ended a connection's 8 MiB on. A
    // `(` is no node: what it holds stands where it stands. It is a level
    // of the parser's own recursion, as a node read under another is, and
    // the two are held to the limit together, as the base held them:
    // counted a level of the tree, a `(` refused `(n is not null or ...)`
    // of 511 terms, a tree of 512, and halved the nesting of a serializer
    // that writes each operator in its own, `((n = 1 or n = 2) or n = 3)`.

    /// One level down, for what an expression's operand, a `not` or a
    /// call's arguments read next: refused where the parser's recursion,
    /// the levels and the `(`s open, reaches the limit.
    fn deepen(&mut self) -> Result<()> {
        // Levels, each a few past `MAX_EXPR_DEPTH` at most.
        #[allow(clippy::arithmetic_side_effects)]
        if self.depth + self.parens >= MAX_EXPR_DEPTH {
            return Err(self.error(TOO_DEEP));
        }
        // Below `MAX_EXPR_DEPTH`, the test above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth += 1;
        }
        Ok(())
    }

    /// What a `(` holds, its `(` read: read where the `(` stands, in a
    /// scope of its own, one more frame of the parser's recursion
    /// ([`Parser::deepen`]'s bound).
    fn parenthesized(&mut self) -> Result<Expr> {
        // Levels, each a few past `MAX_EXPR_DEPTH` at most.
        #[allow(clippy::arithmetic_side_effects)]
        if self.depth + self.parens >= MAX_EXPR_DEPTH {
            return Err(self.error(TOO_DEEP));
        }
        // Below `MAX_EXPR_DEPTH`, the test above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.parens += 1;
        }
        let outer = self.scope();
        let out = self.or_expr();
        // A double-quoted text alone in brackets, which ends at it.
        if self.quote == self.i && matches!(out, Ok(Expr::Lit(_))) {
            self.column();
        }
        self.close(outer);
        // The `(` taken above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.parens -= 1;
        }
        out
    }

    /// A node stands here: the tree is at least as deep as its level.
    fn stand(&mut self) -> Result<()> {
        if self.depth > MAX_EXPR_DEPTH {
            return Err(self.error(TOO_DEEP));
        }
        self.peak = self.peak.max(self.depth);
        Ok(())
    }

    /// A node stands here, and what follows is read a level down under it:
    /// a `not`'s, in one call, so that `not_expr`'s frame, one a `not`,
    /// holds no more than it did.
    fn stand_over(&mut self) -> Result<()> {
        self.stand()?;
        self.deepen()
    }

    /// `k` nodes are built here over what this scope read so far, the
    /// operand before their operator, which goes `k` levels down: refused
    /// where that takes the tree past the limit. Whatever a scope reads is
    /// read from its start, so what it read is that operand alone.
    fn sink(&mut self, k: usize) -> Result<()> {
        // Levels, each a few past `MAX_EXPR_DEPTH` at most, and `k` 1 to 3.
        #[allow(clippy::arithmetic_side_effects)]
        let p = self.peak.max(self.depth.saturating_sub(1)) + k;
        if p > MAX_EXPR_DEPTH {
            return Err(self.error(TOO_DEEP));
        }
        self.peak = p;
        Ok(())
    }

    /// A scope of its own for what is read from here: the deepest level
    /// found before it, for [`Parser::close`]. A scope begins where an
    /// expression does and where an operand after its operator does: what
    /// the next operator stacks a node over is what was read since.
    fn scope(&mut self) -> usize {
        std::mem::replace(&mut self.peak, self.depth.saturating_sub(1))
    }

    /// The scope begun with [`Parser::scope`] ends: the deepest level is
    /// what it found or what was found before it.
    fn close(&mut self, outer: usize) {
        self.peak = self.peak.max(outer);
    }

    /// An operand `k` levels under here, read by `read` in a scope of its
    /// own: what follows an operator whose `k` nodes [`Parser::sink`]
    /// built over what came before it.
    #[inline(never)]
    fn under(&mut self, k: usize, read: fn(&mut Self) -> Result<Expr>) -> Result<Expr> {
        // `k` 1 to 3 levels, past a level `sink` or `stand` held to
        // `MAX_EXPR_DEPTH`: one past it at most.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth += k;
        }
        let outer = self.scope();
        let out = read(self);
        self.close(outer);
        // The levels taken above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth -= k;
        }
        out
    }

    /// An operator's `k` nodes over what came before it
    /// ([`Parser::sink`]), and what follows it read under them
    /// ([`Parser::under`]): one call where a binary operator is read, so
    /// that each holds a call and not the two inlined.
    #[inline(never)]
    fn over(&mut self, k: usize, read: fn(&mut Self) -> Result<Expr>) -> Result<Expr> {
        self.sink(k)?;
        self.under(k, read)
    }

    fn expr(&mut self) -> Result<Expr> {
        // The browser module stops reading where the call gave its reserve
        // up: each value a document's (`engine/room.rs`). Natively a
        // request stops at its budget of values, charged sixteen
        // expressions ahead, at most fifteen more than a text reads.
        #[cfg(target_arch = "wasm32")]
        fennec_core::engine::read_on()?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.ahead == 0 {
                fennec_core::engine::charge(16)?;
                self.ahead = 16;
            }
            // Above 0: made 16 just above where it was 0.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.ahead -= 1;
            }
        }
        self.deepen()?;
        let outer = self.scope();
        let out = self.or_expr();
        #[cfg(debug_assertions)]
        if self.depth == 1 {
            self.counted(&out);
        }
        self.close(outer);
        // The level `deepen` took.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth -= 1;
        }
        out
    }

    /// What the walk of a finished tree measures is at most what `peak`
    /// counted as it was built: a debug build -- the tests, the fuzzer --
    /// asks it of every expression a statement holds at its top. Out of
    /// line, so that `expr`, a frame every level of calls holds, keeps
    /// the size it was in a debug build.
    #[cfg(debug_assertions)]
    #[cold]
    #[inline(never)]
    fn counted(&self, out: &Result<Expr>) {
        if let Ok(e) = out {
            let d = e.depth();
            assert!(d <= self.peak, "a tree {d} deep counted {}", self.peak);
        }
    }

    /// An expression where a condition stands: a `where`'s, a `having`'s, a
    /// `when`'s, a `filter`'s, a definition's `check` and its `where`.
    fn condition(&mut self) -> Result<Expr> {
        let e = self.expr()?;
        self.tested(&e)?;
        Ok(e)
    }

    /// `e`, read where a test stands -- a condition, a side of an `and` or
    /// an `or`, what a `not` turns -- is one. A value is none: every one but
    /// `0`, `""` and `[]` held, so the English `or`, `del t where b = 'y' or
    /// 'z'`, was every row's delete, and a policy's `owner = $jwt.sub or
    /// $jwt.admin` showed them all to a token whose `admin` was the text
    /// `false`. A field alone stays (`where ready`), its type its schema's,
    /// and a call; `true`, `false` and `null` say what they are.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn tested(&mut self, e: &Expr) -> Result<()> {
        match e {
            Expr::Lit(_) | Expr::Param(_) | Expr::Arith(..) => return self.no_test(e),
            Expr::Call(..) if self.quote > 0 => self.no_call(e),
            _ => {}
        }
        Ok(())
    }

    /// A call alone where a test stands, a double-quoted text read before
    /// here: one of such texts that reads neither a field nor a parameter is
    /// none ([`Self::side`]). `where coalesce("isActive", false)` held for
    /// every row.
    #[cold]
    #[inline(never)]
    fn no_call(&mut self, e: &Expr) {
        // Its tokens, back from the `)` it ends at to the `(` that closes.
        let (mut from, mut open) = (self.i, 0usize);
        while let Some(at) = from.checked_sub(1) {
            from = at;
            open = match self.toks[at].tok {
                Tok::RParen => open.saturating_add(1),
                Tok::LParen => open.saturating_sub(1),
                _ => open,
            };
            if open == 0 {
                break;
            }
        }
        self.alongside(0, from, e);
    }

    /// [`Self::tested`]'s refusal, out of line. A parameter alone holds what
    /// a request binds, the text `0` among it, but in a definition, where
    /// one declared `bool` is a test, as a bound statement's `new.f` is, the
    /// row's field. A stored definition's text reads as it did
    /// (`crate::stored`).
    #[cold]
    #[inline(never)]
    fn no_test(&self, e: &Expr) -> Result<()> {
        if crate::stored() {
            return Ok(());
        }
        let (mut value, mut or) = (String::from("<value>"), String::new());
        match e {
            Expr::Lit(Value::Bool(_) | Value::Null) => return Ok(()),
            Expr::Lit(v @ (Value::Text(_) | Value::Int(_) | Value::Float(_))) => {
                value.clear();
                fennec_core::json::value_into(&mut value, v);
                // `where "active"`, SQL's quoted column: which of the two
                // was meant, the text does not say.
                if let (Value::Text(t), Some(Tok::Str(_))) = (v, self.before()) {
                    or = format!(", or `{t}` where a field is meant");
                }
            }
            #[cfg(feature = "statements")]
            Expr::Param(i) if self.defining() => {
                let test = |d: &Names| d.bound.is_some() || d.tests.get(*i) == Some(&true);
                if self.def.as_deref().is_some_and(test) {
                    return Ok(());
                }
                or.push_str(", or declare it `bool`");
            }
            Expr::Param(i) => {
                value = Tok::Param(*i).describe();
                or = format!(", or `{value} = true`");
            }
            _ => {}
        }
        Err(self.taught(&format!(
            "a value alone is no test: write `<a> = {value}`{or}"
        )))
    }

    // `a or b or c` leans left: `Or(Or(a, b), c)`. Read in a loop, each
    // `or` stacked over what came before it.
    fn or_expr(&mut self) -> Result<Expr> {
        let mut left = self.and_expr()?;
        while self.peek_kw("or") {
            self.tested(&left)?;
            self.skip();
            let right = self.over(1, Self::and_expr)?;
            self.tested(&right)?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and_expr(&mut self) -> Result<Expr> {
        let mut left = self.not_expr()?;
        while self.peek_kw("and") {
            self.tested(&left)?;
            self.skip();
            let right = self.over(1, Self::not_expr)?;
            self.tested(&right)?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn not_expr(&mut self) -> Result<Expr> {
        if self.eat_kw("not") {
            self.stand_over()?;
            let out =
                (self.not_expr()).and_then(|e| self.tested(&e).map(|_| Expr::Not(Box::new(e))));
            // The level `stand_over` took.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth -= 1;
            }
            return out;
        }
        self.cmp_expr()
    }

    fn cmp_expr(&mut self) -> Result<Expr> {
        let at = self.i;
        // SQL's `(select max(at) from t) = x`.
        if self.scalar_ahead() {
            return self.scalar(None);
        }
        let left = self.arith()?;
        // A double-quoted text on the left: SQL's quoted column, FennecQL's
        // text. Beside values the test answers the same for every row --
        // `where "name" = 'a'` all of them or none -- and is refused
        // ([`Self::side`]).
        let lq = self.quote > at;
        let op = match self.peek() {
            Tok::Eq => Some(CmpOp::Eq),
            Tok::Ne => Some(CmpOp::Ne),
            Tok::Lt => Some(CmpOp::Lt),
            Tok::Le => Some(CmpOp::Le),
            Tok::Gt => Some(CmpOp::Gt),
            Tok::Ge => Some(CmpOp::Ge),
            _ => None,
        };
        if op.is_some() || matches!(self.peek(), Tok::Tilde) {
            self.skip();
            return self.compared(at, lq, left, op);
        }
        // A word a test is named by -- `not`, `has`, `in`, `is`, `like`,
        // `ilike`, `between` -- by its first letter, before the call: the
        // words that follow an operand most, `and`, `or`, `where`, `order`
        // and `as`, called it for nothing, a parse of a filtered `get` 2%
        // slower.
        match self.peek() {
            Tok::Ident(w)
                if matches!(
                    w.as_bytes().first().map(|b| b | 0x20),
                    Some(b'n' | b'h' | b'i' | b'l' | b'b')
                ) =>
            {
                self.worded(at, lq, left)
            }
            // PostgreSQL's `@@`.
            Tok::At => self.err(FULLTEXT),
            // pgvector's distance, outside the `order by` it ranks.
            Tok::Distance(_) => self.err(DISTANCE),
            _ => Ok(left),
        }
    }

    /// `left <op> right`, its operator read -- `~` where `op` is `None`.
    /// Out of line, so that `cmp_expr`, a frame every level of
    /// parentheses holds, does not hold what a comparison's right side
    /// takes: in a debug build, held there, it was 384 bytes more a level.
    #[inline(never)]
    fn compared(&mut self, at: usize, lq: bool, left: Expr, op: Option<CmpOp>) -> Result<Expr> {
        // The operator stands just before.
        let r = self.i;
        #[allow(clippy::arithmetic_side_effects)]
        let l = (at, r - 1);
        let Some(op) = op else {
            let right = self.over(1, Self::arith)?;
            if lq {
                self.left(l, &left, std::slice::from_ref(&right));
            }
            if self.quote > r {
                self.beside(&left, r, &right);
            }
            // PostgreSQL's `~` is a regular expression, FennecQL's text
            // contained: `email ~ '@example\.org$'` ran, matched nothing,
            // and agents told their users no such rows existed.
            if matches!(&right, Expr::Lit(Value::Text(t)) if regex_like(t)) {
                return self.err(
                    "`~` finds the text as written, not a regular expression: `like 'abc%'`, \
                     `like '%abc'` or `like 'a%b'`",
                );
            }
            return Ok(Expr::Like(Box::new(left), Box::new(right)));
        };
        if op == CmpOp::Eq && self.scalar_ahead() {
            if lq {
                self.left(l, &left, &[]);
            }
            return self.scalar(Some(left));
        }
        // SQL's `= any($1)`, by a word of three letters: a comparison
        // with a value or a parameter asks nothing more.
        if matches!(self.peek(), Tok::Ident(w) if w.len() == 3) {
            if let Some((i, all)) = self.any_param(op)? {
                if lq {
                    self.left(l, &left, &[]);
                }
                // 1 or 2 levels.
                #[allow(clippy::arithmetic_side_effects)]
                self.sink(1 + all as usize)?;
                let e = Expr::InParam(Box::new(left), i);
                return Ok(if all { Expr::Not(Box::new(e)) } else { e });
            }
        }
        let right = self.over(1, Self::arith)?;
        if lq {
            self.left(l, &left, std::slice::from_ref(&right));
        }
        if self.quote > r {
            self.beside(&left, r, &right);
        }
        Ok(Expr::Cmp(op, Box::new(left), Box::new(right)))
    }

    /// Whether SQL's scalar subquery, `(select ...)`, comes next: asked
    /// of every comparison, so in line -- out of line, a call each, a read
    /// by id's parse was 1-2% slower.
    #[inline(always)]
    // A place among the tokens, one on.
    #[allow(clippy::arithmetic_side_effects)]
    fn scalar_ahead(&self) -> bool {
        matches!(self.peek(), Tok::LParen)
            && matches!(self.toks.get(self.i + 1).map(|t| &t.tok),
                Some(Tok::Ident(k)) if k.eq_ignore_ascii_case("select") || k.eq_ignore_ascii_case("get"))
    }

    /// SQL's `x = (select max(at) from t)`, the `(` next: `x in (get t
    /// select max(at))`, where the query answers one row at most -- an
    /// aggregate with no group, or `limit 1` -- as SQL's comparison takes
    /// one. A query that may answer more is refused: SQL refuses it at
    /// the second row. `left` None: the query is on the left, the value
    /// after its `=`.
    #[inline(never)]
    fn scalar(&mut self, left: Option<Expr>) -> Result<Expr> {
        self.skip();
        // The `in` it is stands here, over what was read before its `=`,
        // and the query's expressions are read a level under it.
        match left.is_some() {
            true => self.sink(1)?,
            false => self.stand()?,
        }
        let sel = self.inner_get()?;
        self.expect(Tok::RParen)?;
        let one = (!sel.aggregate.is_empty() && sel.group.is_empty())
            || matches!(sel.limit, Some(Count::N(0 | 1)));
        if !one {
            return self.err(
                "`= (select ...)` compares one value, and the query may answer several: `x in \
                 (select ...)` takes each, `limit 1` answers one",
            );
        }
        let left = match left {
            Some(l) => l,
            None => {
                self.expect(Tok::Eq)?;
                let r = self.i;
                let e = self.under(1, Self::arith)?;
                if self.quote > r {
                    self.alongside(0, r, &e);
                }
                e
            }
        };
        Ok(Expr::InSelect(Box::new(left), Box::new(sel)))
    }

    /// The trees of `sel`, a join's terms laid out again `room` levels
    /// deep at most under where its `get` stands, counted where they
    /// stand: the deepest of them that far under the `get`'s level.
    #[inline(never)]
    fn laid_out(&mut self, sel: &Select, room: usize) {
        let mut m = 0;
        // `room` at most `MAX_EXPR_DEPTH`, the caller's.
        #[allow(clippy::arithmetic_side_effects)]
        sel.each_tree(&mut |e| m = m.max(e.depth_within(room + 1)));
        // A level and `m`, at most one past `room`: each a few past
        // `MAX_EXPR_DEPTH` at most.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.peak = self.peak.max(self.depth + m);
        }
    }

    /// The `get` of a subquery, its `get` or `select` next: held to the
    /// depth subqueries nest to, and to the one column it answers.
    fn inner_get(&mut self) -> Result<Select> {
        self.deeper()?;
        #[cfg(feature = "statements")]
        if self.def.is_some() {
            self.condition_reads_elsewhere()?;
        }
        // Below `MAX_SUBQUERY_DEPTH`, `deeper`'s test.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.subqueries += 1;
        }
        let column = self.column;
        let inner = self.get();
        self.column = column;
        // The one taken above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.subqueries -= 1;
        }
        let Statement::Select(sel) = inner? else {
            unreachable!("`get` parses a select")
        };
        if let Err(e) = sel.check_subquery() {
            return self.err(e);
        }
        Ok(sel)
    }

    /// SQL's `exists (select ... from orders o where o.customer_id =
    /// c.id and ...)`, its `(` read: `id in (get orders select customer_id
    /// where ...)`, the one equality between a column of the query's table
    /// and one of the row around it the list, the rest of its `where` the
    /// query's. `not exists` is `not` over it, and keeps a row whose key
    /// is null, as SQL's does.
    #[inline(never)]
    fn exists(&mut self) -> Result<Expr> {
        if !(self.peek_kw("select") || self.peek_kw("get")) {
            return Err(self.taught("`exists` takes a query: `exists (select 1 from orders o where o.customer_id = c.id)`"));
        }
        self.deeper()?;
        self.skip();
        // The list, which `exists` reads nothing of: `select 1`, `*`.
        let mut depth = 0usize;
        while depth > 0 || !self.peek_kw("from") {
            match self.next() {
                // A count of the tokens, each `(` one.
                #[allow(clippy::arithmetic_side_effects)]
                Tok::LParen => depth += 1,
                // Above 0, as its guard reads.
                #[allow(clippy::arithmetic_side_effects)]
                Tok::RParen if depth > 0 => depth -= 1,
                Tok::RParen | Tok::Eof => {
                    return Err(self.taught("an `exists` query reads `from` a collection"))
                }
                _ => {}
            }
        }
        self.skip();
        let collection = self.ident()?;
        let inner = Table {
            collection: collection.clone(),
            alias: self.table_alias()?,
        };
        let outer = std::mem::replace(&mut self.outer, Around::Tables(vec![inner]));
        let around = std::mem::take(&mut self.null_safe);
        let column = std::mem::take(&mut self.column);
        // Below `MAX_SUBQUERY_DEPTH`, `deeper`'s test.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.subqueries += 1;
        }
        let filter = match self.eat_kw("where") {
            true => self.condition().map(Some),
            false => Ok(None),
        };
        // The one taken above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.subqueries -= 1;
        }
        let Around::Tables(here) = std::mem::replace(&mut self.outer, outer) else {
            unreachable!("set just before")
        };
        let mut null_safe = std::mem::replace(&mut self.null_safe, around);
        let filter = filter?;
        self.columns();
        self.column = column;
        // Whether a row exists asks no page: a `limit` of 1 or more changes
        // nothing, and one of 0 -- or a parameter bound to it -- asks of
        // no row, false where read as the list.
        if self.eat_kw("limit") {
            if !matches!(self.peek(), Tok::Int(n) if *n >= 1) {
                return self.err(
                    "an `exists` query's `limit` is a number from 1, which changes nothing: \
                     `limit 0` asks of no row",
                );
            }
            self.skip();
        }
        if !matches!(self.peek(), Tok::RParen) {
            return Err(self.taught("an `exists` query is `select 1 from <collection> where ...`"));
        }
        self.skip();
        let inner = From {
            tables: here,
            joins: Vec::new(),
        };
        let tables = match &self.outer {
            Around::Tables(t) => t.clone(),
            Around::At(at) => match self.toks.get(*at).map(|t| &t.tok) {
                Some(Tok::Ident(c) | Tok::Str(c)) => vec![Table {
                    collection: c.clone(),
                    alias: None,
                }],
                _ => Vec::new(),
            },
            Around::Unmade => Vec::new(),
        };
        let around = From {
            tables,
            joins: Vec::new(),
        };
        // Its `where` laid out again as the list's query: as deep as it
        // reads, held to the levels left under where it stands.
        let room = (MAX_EXPR_DEPTH + 1).saturating_sub(self.depth);
        match crate::join::correlate(&inner, &around, filter, room, &mut null_safe) {
            Ok(e) => {
                // A level and a tree `room` levels deep at most, `correlate`'s.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.peak = self.peak.max(self.depth.saturating_sub(1) + e.depth());
                }
                Ok(e)
            }
            Err(e) => self.err(e),
        }
    }

    /// A test named by a word after its operand `left`, read from `at`:
    /// `has`, `in`, `is [not] null`, and SQL's `like`, `ilike` and
    /// `between`, `not` before any of the last three. Out of line, so that
    /// `cmp_expr`, a frame every level of parentheses holds, stays the
    /// size it was: inlined, the depth test's 512 levels outgrew its 8 MiB
    /// in a debug build.
    #[inline(never)]
    fn worded(&mut self, at: usize, lq: bool, left: Expr) -> Result<Expr> {
        let Tok::Ident(w) = self.peek() else {
            return Ok(left);
        };
        let l = (at, self.i);
        // SQL's `x not in (..)`, `not like`, `not between`: the test, `not`
        // over it -- which no FennecQL text had after an operand.
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let negated = w.eq_ignore_ascii_case("not")
            && matches!(self.toks.get(self.i + 1).map(|t| &t.tok),
                Some(Tok::Ident(k)) if among(k, &["in", "like", "ilike", "between"]));
        // `x not` where the text ends: a test a next line may name, which
        // the shell reads as open where a word of no statement stood.
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let open = w.eq_ignore_ascii_case("not")
            && matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Eof));
        if negated || open {
            self.skip();
        }
        if open {
            return self.err("`not` after a value takes `in`, `like`, `ilike` or `between`");
        }
        // The test stands here, a `not` before it over it: `left` goes
        // under both, and what follows the word is read under them.
        let neg = negated as usize;
        let e = if self.eat_kw("has") {
            let r = self.i;
            let right = self.over(1, Self::arith)?;
            if lq {
                self.left(l, &left, std::slice::from_ref(&right));
            }
            if self.quote > r {
                self.beside(&left, r, &right);
            }
            Expr::Has(Box::new(left), Box::new(right))
        } else if self.eat_kw("in") {
            // 1 or 2 levels.
            #[allow(clippy::arithmetic_side_effects)]
            self.sink(1 + neg)?;
            // A level past one `sink` held to `MAX_EXPR_DEPTH`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth += neg;
            }
            let e = self.in_list(left);
            // The level taken above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth -= neg;
            }
            let e = e?;
            match &e {
                Expr::In(left, items) if lq => self.left(l, left, items),
                Expr::InParam(left, _) | Expr::InSelect(left, _) if lq => self.left(l, left, &[]),
                _ => {}
            }
            e
        } else if self.peek_kw("like") || self.peek_kw("ilike") {
            // SQL's patterns, `%` and `_`: a call, as `case` is
            // (`query::sql_like`), so no walk over an expression grew a
            // variant.
            let name = match self.next() {
                Tok::Ident(w) => w.to_ascii_lowercase(),
                _ => String::new(),
            };
            let mut r = self.i;
            // 1 or 2 levels.
            #[allow(clippy::arithmetic_side_effects)]
            let mut args = vec![left, self.over(1 + neg, Self::arith)?];
            if self.quote > r {
                self.beside(&args[0], r, &args[1]);
            }
            if self.eat_kw("escape") {
                r = self.i;
                // 1 or 2 levels.
                #[allow(clippy::arithmetic_side_effects)]
                args.push(self.under(1 + neg, Self::arith)?);
                if self.quote > r {
                    self.beside(&args[0], r, &args[2]);
                }
            }
            if lq {
                self.left(l, &args[0], &args[1..]);
            }
            Expr::Call(name, args)
        } else if self.eat_kw("between") {
            // SQL's bounds are both in: `>= low and <= high`, the `and`
            // its own before the boolean's, an operand on each side: two
            // nodes over `left`, the `and` and a comparison.
            let mut r = self.i;
            // 2 or 3 levels.
            #[allow(clippy::arithmetic_side_effects)]
            let low = self.over(2 + neg, Self::arith)?;
            if self.quote > r {
                self.beside(&left, r, &low);
            }
            self.expect_kw("and")?;
            r = self.i;
            // 2 or 3 levels.
            #[allow(clippy::arithmetic_side_effects)]
            let high = self.under(2 + neg, Self::arith)?;
            if self.quote > r {
                self.beside(&left, r, &high);
            }
            let bounds = [low, high];
            if lq {
                self.left(l, &left, &bounds);
            }
            let [low, high] = bounds;
            // The operand twice: a field or a value, copied as one -- a
            // copy of any expression was `Expr`'s whole clone, 2 KB of the
            // browser module.
            let twice = match &left {
                Expr::Field(f) => Expr::Field(f.clone()),
                Expr::Param(i) => Expr::Param(*i),
                _ => {
                    self.i = at;
                    return self.err("`between` takes a field: write `x >= a and x <= b`");
                }
            };
            Expr::And(
                Box::new(Expr::Cmp(CmpOp::Ge, Box::new(twice), Box::new(low))),
                Box::new(Expr::Cmp(CmpOp::Le, Box::new(left), Box::new(high))),
            )
        } else if self.eat_kw("is") {
            let negated = self.eat_kw("not");
            // SQL's `is true` and `is false` are `= true` and `= false`, a
            // null neither; `is distinct from` is `!=`, which a null is of
            // any value but null -- FennecQL's `=` and `!=` take a null as
            // a value, as those do.
            if self.eat_kw("distinct") {
                self.expect_kw("from")?;
                let r = self.i;
                let right = self.over(1, Self::arith)?;
                if lq {
                    self.left(l, &left, std::slice::from_ref(&right));
                }
                if self.quote > r {
                    self.beside(&left, r, &right);
                }
                if let (true, Expr::Field(a), Expr::Field(b)) = (negated, &left, &right) {
                    if !crate::stored() {
                        self.null_safe.push((a.clone(), b.clone()));
                    }
                }
                let op = if negated { CmpOp::Eq } else { CmpOp::Ne };
                return Ok(Expr::Cmp(op, Box::new(left), Box::new(right)));
            }
            if lq {
                self.left(l, &left, &[]);
            }
            let e = if self.peek_kw("true") || self.peek_kw("false") {
                // 1 or 2 levels.
                #[allow(clippy::arithmetic_side_effects)]
                self.sink(1 + negated as usize)?;
                let right = self.primary()?;
                Expr::Cmp(CmpOp::Eq, Box::new(left), Box::new(right))
            } else {
                self.expect_kw("null")?;
                // 1 or 2 levels.
                #[allow(clippy::arithmetic_side_effects)]
                self.sink(1 + negated as usize)?;
                Expr::IsNull(Box::new(left))
            };
            return Ok(if negated { Expr::Not(Box::new(e)) } else { e });
        } else {
            return Ok(left);
        };
        Ok(match negated {
            true => Expr::Not(Box::new(e)),
            false => e,
        })
    }

    /// After `in`: `[a, b]`, FennecQL's list; `(get ...)` or `(select ...)`,
    /// a subquery's; or `(a, b)`, SQL's list, read as `[a, b]` -- which no
    /// FennecQL text had, a `(` there taking a subquery alone; or `$1`, a
    /// parameter holding the list ([`Expr::InParam`]), which was refused,
    /// `[` expected. SQL's `in ($1)` stays a list of one value, as SQL
    /// reads it: its list parameter is `= any($1)` ([`Self::any_param`]).
    fn in_list(&mut self, left: Expr) -> Result<Expr> {
        if let Some(i) = self.list_param()? {
            return Ok(Expr::InParam(Box::new(left), i));
        }
        let (open, close) = match self.peek() {
            Tok::LParen => (Tok::LParen, Tok::RParen),
            _ => (Tok::LBracket, Tok::RBracket),
        };
        if open == Tok::LParen
            && {
                // A place among the tokens, one on.
                #[allow(clippy::arithmetic_side_effects)]
                let next = self.toks.get(self.i + 1).map(|t| &t.tok);
                matches!(next,
                Some(Tok::Ident(k)) if k.eq_ignore_ascii_case("get") || k.eq_ignore_ascii_case("select"))
            }
        {
            return self.subquery(left);
        }
        self.expect(open)?;
        let mut items = Vec::new();
        // What `left` reads, asked at the first text and once: by each item,
        // 87 000 of them beside a call of as many arguments were 43 s.
        let mut reads = None;
        loop {
            if self.peek() == &close {
                break;
            }
            let ti = self.i;
            let item = self.expr()?;
            if self.quote > ti {
                let left = match reads {
                    Some(r) => r,
                    None => self.reads(&left),
                };
                reads = Some(left);
                self.alongside(left, ti, &item);
            }
            items.push(item);
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(close)?;
        Ok(Expr::In(Box::new(left), items))
    }

    /// The parameter next, read, where one stands for a list: `$1`, or a
    /// definition's `$ids`, checked as a value's is.
    fn list_param(&mut self) -> Result<Option<usize>> {
        #[cfg(feature = "statements")]
        let named = matches!(self.peek(), Tok::Named(_));
        #[cfg(not(feature = "statements"))]
        let named = false;
        if !named && !matches!(self.peek(), Tok::Param(_)) {
            return Ok(None);
        }
        match self.primary()? {
            Expr::Param(i) => Ok(Some(i)),
            _ => Ok(None),
        }
    }

    /// PostgreSQL's list parameter after `=` or `<>`, the operator read:
    /// `x = any($1)` is `x in $1`, `x <> all($1)` `x not in $1` -- the
    /// parameter's place, and whether it was `all`. `None`, nothing read,
    /// where no `(` follows the word: a field named `any`. Any other `any(`
    /// or `all(` after a comparison is refused naming the `in` to write
    /// ([`ANY`]), its word not read: no build has a function of either
    /// name, and the call it was read as was refused only as it ran.
    /// Handing the operand in and back out instead was 85 bytes more of the
    /// browser module.
    #[cold]
    #[inline(never)]
    fn any_param(&mut self, op: CmpOp) -> Result<Option<(usize, bool)>> {
        let any = self.peek_kw("any");
        // A place among the tokens, three on at most: `k` is 1 to 3.
        #[allow(clippy::arithmetic_side_effects)]
        let tok = |k: usize| self.toks.get(self.i + k).map(|t| &t.tok);
        if !(any || self.peek_kw("all")) || tok(1) != Some(&Tok::LParen) {
            return Ok(None);
        }
        let all = match op {
            CmpOp::Eq if any => Some(false),
            CmpOp::Ne if !any => Some(true),
            _ => None,
        };
        // Where the text ended inside the parentheses, a next line of the
        // shell's may hold the `$1)` that makes it a list parameter.
        let ended = (1..=3).any(|k| matches!(tok(k), None | Some(Tok::Eof)));
        let at = self.i;
        if let (Some(all), Some(&Tok::RParen)) = (all, tok(3)) {
            // Past the word and the `(` found here.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.i += 2;
            }
            if let Some(i) = self.list_param()? {
                // Past the `)` found three on.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 1;
                }
                return Ok(Some((i, all)));
            }
            self.i = at;
        }
        self.cut |= ended;
        self.err(ANY)
    }

    /// What the double-quoted text at `at` is refused with (SQL's quoted
    /// column), which stands where only a field could make the answer depend
    /// on the row, or where who writes SQL's order writes one
    /// ([`Self::column`]): naming both, the column and the text.
    #[cold]
    #[inline(never)]
    fn quoted(&self, at: usize) -> String {
        let name = match &self.toks[at].tok {
            Tok::Str(s) => s.as_str(),
            _ => "",
        };
        // A line's end, which single quotes have no escape for: no column, and
        // shown as it is it would break the words.
        if name.bytes().any(|b| b < b' ') {
            return format!("{QUOTED}; a parameter, `$1`,{AS_TEXT}");
        }
        // As single quotes hold it, a `'` and a `\` each written twice.
        let mut text = String::new();
        for c in name.chars() {
            if matches!(c, '\'' | '\\') {
                text.push(c);
            }
            text.push(c);
        }
        format!("`{name}`, not \"{name}\": {QUOTED}; '{text}'{AS_TEXT}")
    }

    /// The double-quoted text just read stands where SQL's order has a
    /// column: an operand, a call's argument, a `case`'s value, in brackets
    /// of its own, beside no field. `update users set "fullName" =
    /// "firstName" || ' ' || "lastName"` wrote `firstName lastName` into every
    /// row. Noted, since a list is read before the `from` that says whose
    /// order it is in, and refused where that is known ([`Self::columns`]).
    #[cold]
    #[inline(never)]
    fn column(&mut self) {
        if self.column == 0 && !crate::stored() {
            self.column = self.quote;
        }
    }

    /// The text noted, in a statement of SQL's order, is refused.
    fn columns(&mut self) {
        if self.apart == 0 {
            self.apart = self.column;
        }
    }

    /// Refuses the text noted, whatever the order, or by [`Self::columns`].
    #[inline(always)]
    fn settled(&self) -> Result<()> {
        match self.apart {
            0 => Ok(()),
            // Its own words ([`Self::error`]).
            _ => self.err(""),
        }
    }

    /// What `e` reads, a bit each ([`FIELD`], [`CLAIM`], [`PARAM`]). A walk of
    /// its own: the engine's `max_param`, which no other code of the browser
    /// module calls, was 1.9 KB of it.
    fn reads(&self, e: &Expr) -> u8 {
        crate::walked(1);
        let mut all = match e {
            Expr::Field(_) => FIELD,
            Expr::Param(i) | Expr::InParam(_, i) => self.given_as(*i),
            _ => 0,
        };
        e.each_child(&mut |c| all |= self.reads(c));
        all
    }

    /// What the parameter `i` stands for: in a bound statement's body a place
    /// of the row written, `new.status`, the field it is; a claim past those a
    /// definition declares, and in a policy each (`crate::claims`).
    #[inline(always)]
    fn given_as(&self, i: usize) -> u8 {
        #[cfg(feature = "statements")]
        match self.def.as_deref() {
            Some(d) if d.bound.is_some() => return FIELD,
            Some(d) if i >= d.params.len() => return CLAIM,
            None if crate::claims() => return CLAIM,
            _ => {}
        }
        let _ = i;
        PARAM
    }

    /// `e`, read from the tokens `from` up to `to`, among them a double-quoted
    /// text: a side of a condition, an item of a list, a key. One worked out,
    /// `lower("email")`, that reads neither a field nor a parameter is one value
    /// for every row, and beside no field (`apart`) so is the test: `del t where
    /// lower("email") = $1` was all of them or none. It is refused naming the
    /// word; beside a field it is the text it says, `at >=
    /// timestamp("2026-01-01")`. A text alone, in brackets or none, is judged by
    /// what stands beside it: refused where that is one value too (`same`), and
    /// where SQL's order has a column there (`sql`). A stored definition's text
    /// reads as it did (`crate::stored`).
    #[cold]
    #[inline(never)]
    fn side(
        &mut self,
        (from, to): (usize, usize),
        e: &Expr,
        (same, apart, sql): (bool, bool, bool),
    ) {
        let toks = self.toks.get(from..to).unwrap_or_default();
        let text = |t: &Token| matches!(t.tok, Tok::Str(_));
        let Some(first) = toks.iter().position(text).filter(|_| !crate::stored()) else {
            return;
        };
        // Places among the tokens: brackets around it are as many before the
        // text as after it.
        #[allow(clippy::arithmetic_side_effects)]
        let (past, alone) = (from + first + 1, toks.len() == 2 * first + 1);
        let alone = alone && matches!(e, Expr::Lit(_));
        let one = match alone {
            true => same,
            false => apart && self.reads(e) == 0,
        };
        if one && self.apart == 0 {
            self.apart = past;
        }
        if alone && sql && self.column == 0 {
            self.column = past;
        }
    }

    /// [`Self::side`] of an item of a list or a key, `e` read from the token
    /// `from` up to here: beside nothing, and refused at once, as a list that is
    /// refused is not read again as a collection's name.
    #[cold]
    #[inline(never)]
    fn item(&mut self, from: usize, e: &Expr) -> Result<()> {
        self.alongside(0, from, e);
        self.settled()
    }

    /// [`Self::side`] of `right`, read from the token `from` up to here beside
    /// `left`.
    #[cold]
    #[inline(never)]
    fn beside(&mut self, left: &Expr, from: usize, right: &Expr) {
        self.alongside(self.reads(left), from, right);
    }

    /// [`Self::beside`] what reads `left` ([`Self::reads`]), 0 for nothing
    /// there: a text alone is the text it says beside a field, a policy's
    /// `$jwt.role = "admin"` and any other parameter, which in SQL's order it is
    /// not.
    #[cold]
    #[inline(never)]
    fn alongside(&mut self, left: u8, from: usize, right: &Expr) {
        let at = (from, self.i);
        let sql = left & (FIELD | CLAIM) == 0;
        self.side(at, right, (left == 0, left & FIELD == 0, sql));
    }

    /// [`Self::side`] of `left`, read from the tokens `at`, before `rights`,
    /// none of them for a test of it alone, a parameter's list or a query's. A
    /// text alone there is SQL's quoted column in either order, unless one of
    /// `rights` reads the row; a place of a bound statement's body is the
    /// caller's to it.
    #[cold]
    #[inline(never)]
    fn left(&mut self, at: (usize, usize), left: &Expr, rights: &[Expr]) {
        let same = rights.iter().all(Expr::same_every_row);
        let apart = same && rights.iter().all(|r| self.reads(r) & FIELD == 0);
        self.side(at, left, (same, apart, true));
    }

    /// Whether a `get`'s clauses stopped at SQL's join: `join` or a word
    /// that leads one, an alias before either or before a comma, or a
    /// comma between collections. None begins a statement, so no text that
    /// parsed reads otherwise.
    fn joined(&self) -> bool {
        let word = |t: Option<&Token>| {
            matches!(t.map(|t| &t.tok), Some(Tok::Ident(w))
                if ["join", "inner", "left", "right", "full", "cross"]
                    .iter().any(|k| w.eq_ignore_ascii_case(k)))
        };
        // A place among the tokens, one on.
        #[allow(clippy::arithmetic_side_effects)]
        let (a, b) = (self.toks.get(self.i), self.toks.get(self.i + 1));
        match a.map(|t| &t.tok) {
            Some(Tok::Comma) => true,
            Some(Tok::Ident(_)) => {
                word(a) || word(b) || matches!(b.map(|t| &t.tok), Some(Tok::Comma))
            }
            _ => false,
        }
    }

    /// Whether the tokens from `at` to here are a double-quoted text alone.
    // `at` a place among the tokens: one on.
    #[allow(clippy::arithmetic_side_effects)]
    fn alone(&self, at: usize) -> bool {
        self.quote == at + 1 && self.i == self.quote
    }

    // arith   := term ( ("+" | "-") term )*
    // term    := operand ( ("*" | "/") operand )*
    // operand := "-"* primary
    //
    // One function for both levels (`arith_level`), a sum's frame calling a
    // product's, so a level of parentheses is two frames on its way to
    // `primary`: a frame more a level would be more stack for the same 512
    // levels. Every operator is a node, stacked over what came before it
    // as `or` is ([`Parser::sink`]).

    /// `n + 1`, `price * (1 - $1)`: the operands a comparison takes, or a
    /// value in a `set`. Without an operator, the operand alone.
    fn arith(&mut self) -> Result<Expr> {
        self.arith_level(false)
    }

    /// A product, read after a sum's operator.
    fn product(&mut self) -> Result<Expr> {
        self.arith_level(true)
    }

    /// A sum of products (`product` false), or a product of operands.
    fn arith_level(&mut self, product: bool) -> Result<Expr> {
        let mut left = match product {
            true => self.operand()?,
            false => self.arith_level(true)?,
        };
        loop {
            let op = match (self.peek(), product) {
                (Tok::Plus, false) => ArithOp::Add,
                (Tok::Minus, false) => ArithOp::Sub,
                (Tok::Star, true) => ArithOp::Mul,
                (Tok::Slash, true) => ArithOp::Div,
                _ => return Ok(left),
            };
            left = self.applied(op, left, product)?;
        }
    }

    /// `left` with what `op`, next, takes after it. Natively out of the loop
    /// above, which every operand runs and most leave at its first look; in the
    /// browser module, where a call is more bytes than its body, in it.
    #[cfg_attr(not(target_arch = "wasm32"), inline(never))]
    #[cfg_attr(target_arch = "wasm32", inline(always))]
    fn applied(&mut self, op: ArithOp, left: Expr, product: bool) -> Result<Expr> {
        // A double-quoted text the operator follows, and one that ends its
        // other side.
        if self.quote == self.i {
            self.column();
        }
        self.skip();
        let right = self.over(
            1,
            if product {
                Self::operand
            } else {
                Self::product
            },
        )?;
        if self.quote == self.i {
            self.column();
        }
        Ok(Expr::Arith(op, Box::new(left), Box::new(right)))
    }

    /// A primary, after any `-`s: a number's folded into it, as the lexer
    /// would have read `-1` where nothing before it ends a value. Out of
    /// line, so that `primary` is in one place.
    #[inline(never)]
    fn operand(&mut self) -> Result<Expr> {
        // Each `-` a level, the primary read under them all: a number's
        // fold into it, any other's a node over it. The `-`s stand at
        // `depth` to `depth + minus - 1`, the primary under the last: a
        // field there is a leaf, a node refused where it stands.
        let mut minus = 0;
        let mut least = false;
        while matches!(self.peek(), Tok::Minus) {
            self.skip();
            // The `-` that is the least int's own ([`Tok::Least`]).
            least = matches!(self.peek(), Tok::Least);
            if least {
                break;
            }
            // A count of the tokens, each `-` one.
            #[allow(clippy::arithmetic_side_effects)]
            {
                minus += 1;
            }
        }
        // A level, a few past `MAX_EXPR_DEPTH` at most, and a count of the
        // tokens.
        #[allow(clippy::arithmetic_side_effects)]
        if minus > 0 && self.depth + minus > MAX_EXPR_DEPTH + 1 {
            return Err(self.error(TOO_DEEP));
        }
        // One past `MAX_EXPR_DEPTH` at most, the test above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth += minus;
        }
        let e = match least {
            true => {
                self.skip();
                Ok(Expr::Lit(Value::Int(i64::MIN)))
            }
            false => self.primary(),
        };
        // The levels taken above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.depth -= minus;
        }
        let mut e = e?;
        let mut nodes = 0;
        for _ in 0..minus {
            e = match e {
                // No `i64::MIN`, the guard's: its negation is an `i64`.
                #[allow(clippy::arithmetic_side_effects)]
                Expr::Lit(Value::Int(i)) if i != i64::MIN => Expr::Lit(Value::Int(-i)),
                Expr::Lit(Value::Float(f)) => Expr::Lit(Value::Float(-f)),
                e => {
                    if self.quote == self.i {
                        self.column();
                    }
                    // At most `minus`, the loop's count.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        nodes += 1;
                    }
                    Expr::Arith(
                        ArithOp::Mul,
                        Box::new(Expr::Lit(Value::Int(-1))),
                        Box::new(e),
                    )
                }
            };
        }
        if nodes > 0 {
            // A level and `nodes`, past 0, at most the `minus` the test
            // above held to `MAX_EXPR_DEPTH`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.peak = self.peak.max(self.depth + nodes - 1);
            }
        }
        Ok(e)
    }

    /// A call's arguments, its `(` read. Four shapes are a call's too:
    /// `count(*)`, a call of nothing; `count(distinct e)`, whose argument is
    /// a call of `distinct`; `first(e by k)`, of two; and `bucket(at, 15m)`,
    /// whose duration is the text `15m`.
    #[inline(never)]
    fn call(&mut self, name: String) -> Result<Expr> {
        // The call stands here, its arguments a level under it.
        self.stand()?;
        // SQL's `exists (select ...)` and MySQL's `match (f) against (..)`.
        match name.as_str() {
            "exists" => return self.exists(),
            "match" => return self.err(FULLTEXT),
            #[cfg(feature = "statements")]
            "slot" if self.def.is_some() => return self.slot(),
            _ => {}
        }
        let mut args = Vec::new();
        if name == "count" && matches!(self.peek(), Tok::Star) {
            self.skip();
        } else if name == "count" && self.peek_kw("distinct") && {
            // A place among the tokens, one on.
            #[allow(clippy::arithmetic_side_effects)]
            let next = self.toks.get(self.i + 1).map(|t| &t.tok);
            !matches!(next, Some(Tok::RParen | Tok::Comma))
        } {
            self.skip();
            let ti = self.i;
            // `distinct` a node under the call, its argument under it: one
            // past the level the call's `stand` held to `MAX_EXPR_DEPTH`.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth += 1;
            }
            let e = self.stand().and_then(|_| self.expr());
            // The level taken above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth -= 1;
            }
            let e = e?;
            if self.quote > ti {
                self.alongside(0, ti, &e);
            }
            args.push(Expr::Call("distinct".into(), vec![e]));
        }
        loop {
            if matches!(self.peek(), Tok::RParen) || !args.is_empty() && name == "count" {
                break;
            }
            // A place among the tokens, one on.
            #[allow(clippy::arithmetic_side_effects)]
            let duration = match (self.peek(), self.toks.get(self.i + 1).map(|t| &t.tok)) {
                (Tok::Int(n), Some(Tok::Ident(u))) if name == "bucket" && args.len() == 1 => {
                    Some(format!("{n}{}", self.unit(*n, u)?))
                }
                _ => None,
            };
            match duration {
                Some(d) => {
                    // Past the number and its unit, found here.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.i += 2;
                    }
                    args.push(Expr::Lit(Value::Text(d)));
                }
                None => {
                    let (ti, quote) = (self.i, self.quote);
                    let e = self.expr()?;
                    if self.quote > ti {
                        self.argument(&name, args.len(), (ti, quote), &e);
                    }
                    args.push(e);
                }
            }
            if args.len() == 1 && matches!(name.as_str(), "first" | "last") && self.eat_kw("by") {
                let ti = self.i;
                let e = self.expr()?;
                if self.quote > ti {
                    self.alongside(0, ti, &e);
                }
                args.push(e);
            }
            if !matches!(self.peek(), Tok::Comma) {
                break;
            }
            self.skip();
        }
        self.expect(Tok::RParen)?;
        // SQL's `count(*) filter (where c)`: the aggregate of what `case
        // when c then .. end` leaves -- `count(case when c then 1 end)` --
        // since every aggregate passes a null over and `count(*)` alone
        // counts rows.
        if matches!(name.as_str(), "count" | "sum" | "avg" | "min" | "max")
            && self.peek_kw("filter")
            && {
                // A place among the tokens, one on.
                #[allow(clippy::arithmetic_side_effects)]
                let next = self.toks.get(self.i + 1).map(|t| &t.tok);
                matches!(next, Some(Tok::LParen))
            }
        {
            // Past `filter` and the `(` found here.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.i += 2;
            }
            self.expect_kw("where")?;
            // The `case` stands between the call and its argument: what
            // was read under the call goes a level down -- the deepest
            // level this scope found, one more -- and the condition is read
            // beside the argument, under the `case`.
            // A level, a few past `MAX_EXPR_DEPTH` at most.
            #[allow(clippy::arithmetic_side_effects)]
            let under = self.peak + 1;
            if under > MAX_EXPR_DEPTH {
                return Err(self.error(TOO_DEEP));
            }
            // 1 or 2 levels.
            #[allow(clippy::arithmetic_side_effects)]
            let k = 1 + matches!(args.first(), Some(Expr::Call(d, _)) if d == "distinct") as usize;
            // Past the call's level, below `peak` and so below
            // `MAX_EXPR_DEPTH`, the test above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth += k;
            }
            let when = self.condition();
            // The levels taken above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.depth -= k;
            }
            let when = when?;
            self.expect(Tok::RParen)?;
            let case = |v| Expr::Call("case".into(), vec![when, v]);
            let folded = match args.pop() {
                None => case(Expr::Lit(Value::Int(1))),
                Some(Expr::Call(d, mut v)) if d == "distinct" => {
                    let x = v.pop().unwrap_or(Expr::Lit(Value::Null));
                    Expr::Call(d, vec![case(x)])
                }
                Some(x) => case(x),
            };
            // A value before it stays, for the select's check to refuse in
            // the words of a call with no `filter`: `sum(a, b) filter (..)`
            // folded `b` and passed `a` over. A stored text reads as it did.
            if crate::stored() {
                args.clear();
            }
            args.push(folded);
            self.peak = self.peak.max(under);
        }
        Ok(Expr::Call(name, args))
    }

    /// `e`, the argument `n` of `name`'s call, read from the token `from` and
    /// holding a double-quoted text, the last before it at `quote`. An
    /// aggregate's is every row's, folded: `max("at")` is SQL's column, text
    /// here, the same whatever the rows hold. Alone, another call's is a column
    /// to SQL's order, but for `bucket`'s width and its zone: only a text may
    /// stand there, and none is noted -- `at >= bucket(now(), 1d,
    /// "Europe/Berlin")`, the rows of today, reads no field on its right.
    #[cold]
    #[inline(never)]
    fn argument(&mut self, name: &str, n: usize, (from, quote): (usize, usize), e: &Expr) {
        if AGGREGATES.contains(&name) {
            self.alongside(0, from, e);
        } else if self.alone(from) {
            match name == "bucket" && n > 0 {
                true => self.quote = quote,
                false => self.column(),
            }
        }
    }

    /// `case when <cond> then <value> ... [else <value>] end`, `case` read:
    /// a call of its conditions and values in turn and the `else` last,
    /// which `eval` works out lazily.
    #[inline(never)]
    fn case(&mut self) -> Result<Expr> {
        self.stand()?;
        let mut args = Vec::new();
        while self.eat_kw("when") {
            args.push(self.condition()?);
            self.expect_kw("then")?;
            self.arm(&mut args)?;
        }
        if self.eat_kw("else") {
            self.arm(&mut args)?;
        }
        self.expect_kw("end")?;
        Ok(Expr::Call("case".into(), args))
    }

    /// A `case`'s value, after its `then` or its `else`.
    fn arm(&mut self, args: &mut Vec<Expr>) -> Result<()> {
        let ti = self.i;
        args.push(self.expr()?);
        if self.alone(ti) {
            self.column();
        }
        Ok(())
    }

    /// `(get <collection> select <field> ...)` after `in`: a query whose one
    /// column is the list, run before the query around it.
    /// A `get` or a `select` follows the `(` ([`Self::in_list`]).
    fn subquery(&mut self, left: Expr) -> Result<Expr> {
        self.skip();
        let sel = self.inner_get()?;
        self.expect(Tok::RParen)?;
        Ok(Expr::InSelect(Box::new(left), Box::new(sel)))
    }

    fn primary(&mut self) -> Result<Expr> {
        // Taken rather than cloned, as `next` would.
        match &mut self.toks[self.i].tok {
            Tok::Vector(v) => {
                let v = std::mem::take(v);
                // Past the vector found here.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 1;
                }
                self.noting.vector();
                return Ok(Expr::Lit(Value::Vector(v)));
            }
            #[cfg(not(target_arch = "wasm32"))]
            Tok::Values(k) => {
                let v = std::mem::take(&mut self.noting.listed[*k]);
                // Past the list found here.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    self.i += 1;
                }
                return Ok(Expr::Lit(Value::List(v)));
            }
            _ => {}
        }
        match self.peek().clone() {
            Tok::LParen => {
                self.skip();
                // SQL's scalar subquery, `= (select max(at) from t)`.
                if self.peek_kw("get") || self.peek_kw("select") {
                    return self.err(
                        "a query stands after `in`: `where x in (get <collection> select \
                         <field> ...)`; one value is read by a statement of its own",
                    );
                }
                let e = self.parenthesized()?;
                self.expect(Tok::RParen)?;
                Ok(e)
            }
            // An object, a `json` field's value: constants alone, as in a
            // list, its keys names or strings, sorted and none twice.
            Tok::LBrace => {
                let was = std::mem::replace(&mut self.exact, true);
                let quote = self.quote;
                let pairs = self.object();
                // What it holds are JSON's texts, and no column to anyone.
                self.quote = quote;
                self.exact = was;
                let mut members = Vec::new();
                for (k, e) in pairs? {
                    match e {
                        Expr::Lit(v) => members.push((k, v)),
                        _ => return self.err("only constant values can be used inside an object"),
                    }
                }
                match Value::object(members) {
                    Ok(v) => Ok(Expr::Lit(v)),
                    Err(e) => self.err(e),
                }
            }
            Tok::LBracket => {
                // A vector written out, numbers alone between the brackets,
                // is read into its `f32`s at once, as the loop below would
                // make it: each number through `expr` was most of what a
                // query holding one took to parse.
                if !self.exact {
                    if let Some(v) = self.numbers_in_brackets() {
                        self.noting.vector();
                        return Ok(Expr::Lit(Value::Vector(v)));
                    }
                }
                self.skip();
                let mut items = Vec::new();
                let quote = self.quote;
                loop {
                    if matches!(self.peek(), Tok::RBracket) {
                        break;
                    }
                    items.push(self.expr()?);
                    if !matches!(self.peek(), Tok::Comma) {
                        break;
                    }
                    self.skip();
                }
                // Its texts are the list's, as an object's.
                self.quote = quote;
                self.expect(Tok::RBracket)?;
                // Constants alone, moved out in one pass: through iterator
                // chains, the vector's and the list's, this was 1.2 KB of the
                // browser module.
                let mut vals = Vec::with_capacity(items.len());
                let mut numbers = !self.exact && !items.is_empty();
                for e in items {
                    let Expr::Lit(v) = e else {
                        return self.err("only constant values can be used inside a list");
                    };
                    numbers &= matches!(v, Value::Int(_) | Value::Float(_));
                    vals.push(v);
                }
                // Every element a constant number: a vector, so embedding
                // lists become Value::Vector in one go -- but for one whose
                // `f32`s would pass for whole numbers one was not.
                if numbers {
                    if let Some(v) = fennec_core::value::quick_vector(&vals) {
                        self.noting.vector();
                        return Ok(Expr::Lit(Value::Vector(v)));
                    }
                }
                Ok(Expr::Lit(Value::List(vals)))
            }
            Tok::Str(s) => {
                self.skip();
                self.quote = self.i;
                Ok(Expr::Lit(Value::Text(s)))
            }
            Tok::Single(s) => {
                self.skip();
                Ok(Expr::Lit(Value::Text(s)))
            }
            Tok::Int(i) => {
                self.skip();
                Ok(Expr::Lit(Value::Int(i)))
            }
            Tok::Float(f) => {
                self.skip();
                Ok(Expr::Lit(Value::Float(f)))
            }
            Tok::Param(i) => {
                // In a definition, `$1` is its first parameter, and no
                // claim is read by its place.
                #[cfg(feature = "statements")]
                if let Some(d) = &self.def {
                    if i >= d.params.len() {
                        return Err(self.past_params(i, d.params.len()));
                    }
                }
                self.skip();
                Ok(Expr::Param(i))
            }
            #[cfg(feature = "statements")]
            Tok::Named(n) => self.named_param(&n),
            #[cfg(feature = "statements")]
            Tok::Keys(k) => self.keys_field(k),
            Tok::Ident(name) => {
                let lower = name.to_ascii_lowercase();
                match lower.as_str() {
                    "true" => {
                        self.skip();
                        return Ok(Expr::Lit(Value::Bool(true)));
                    }
                    "false" => {
                        self.skip();
                        return Ok(Expr::Lit(Value::Bool(false)));
                    }
                    "null" => {
                        self.skip();
                        return Ok(Expr::Lit(Value::Null));
                    }
                    _ => {}
                }
                self.skip();
                if lower == "case" && self.peek_kw("when") {
                    return self.case();
                }
                if matches!(self.peek(), Tok::LParen) {
                    self.skip();
                    return self.call(lower);
                }
                if matches!(self.outer, Around::Unmade) {
                    self.unmade(&name)?;
                }
                // A bound statement's `new.` and `old.`, out of line: every
                // field of every text passes here.
                #[cfg(feature = "statements")]
                if self.def.is_some() {
                    return self.defined_field(name);
                }
                Ok(Expr::Field(name))
            }
            // PostgreSQL's `meta->>'source'`, lexed `-` and `>`. A `>` may
            // stand first, where a query string's list begins (`select=>`),
            // refused below as no value.
            Tok::Gt if matches!(self.before(), Some(Tok::Minus)) => self.err(JSON_PATH),
            // A hook's condition says what its event holds.
            #[cfg(feature = "statements")]
            Tok::Every(o)
                if (self.def.as_deref()).is_some_and(|d| d.hooked == Hooked::Condition) =>
            {
                self.skip();
                self.hooked_field(o, true)
            }
            Tok::Every(o) => Err(self.star(&o)),
            // `n - 9223372036854775808`: no `-` of its own before it, so the
            // number itself, which no int is.
            Tok::Least => self.err(format!("invalid integer `{}`", crate::lexer::LEAST)),
            other => self.err(format!("expected a value, found {}", other.describe())),
        }
    }
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// A `>` where a value stands first -- a query string's `select=>` or
    /// `group=>` -- is no value, refused at its place as any token that is
    /// none. Main looked at the token before it for PostgreSQL's `->>`,
    /// the place before place 0, and panicked: a debug build at the
    /// subtraction, a release one indexing `usize::MAX`, the request's
    /// thread ended by a query string of two bytes.
    #[test]
    fn a_gt_where_a_list_begins_is_no_value() {
        let refused = |r: Result<()>| r.unwrap_err().to_string();
        let no_value = "query error: position 0: expected a value, found `>`";
        assert_eq!(refused(parse_select_list(">").map(drop)), no_value);
        assert_eq!(refused(parse_group_list(">").map(drop)), no_value);
        assert_eq!(refused(parse_select_list(">> 1, a").map(drop)), no_value);
        // After a `-`, PostgreSQL's operator, named as ever.
        let e = refused(parse_select_list("meta->>'source'").map(drop));
        assert!(e.ends_with(JSON_PATH), "{e}");
        let e = refused(parse("get a where meta->>'source' = 'x'").map(drop));
        assert!(e.ends_with(JSON_PATH), "{e}");
    }

    /// The count a listing is judged whole by is a count of tokens, and
    /// goes past 2^32: started where 2^32 - 1 vectors no document gave
    /// would leave it, one more -- a list inside a document's list -- leaves
    /// the listing short of whole. Main counted the vectors and the noted
    /// ones in a `u32` each, which wrapped equal there, a text of 16 GiB at
    /// least, and the `put` was taken for one whose every vector a document
    /// gave: each document given another's numbers as written, or a test
    /// build's panic.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_listing_counts_its_vectors_past_2_32() {
        let text = "put a {v: [[1, 2]]}";
        let (toks, _) = crate::lexer::tokenize_kept(text).unwrap();
        let noting = Noting {
            on: true,
            unnoted: u32::MAX as _,
            ..Noting::off()
        };
        let (_, noting) = statements(text, toks, false, noting).unwrap();
        assert_eq!(noting.unnoted as u64, 1 << 32);
        // One a document gives is noted, as ever.
        let (_, listing) = parse_one_listing("put a {v: [1, 2]}, {v: [[3]]}").unwrap();
        assert!(!listing.whole);
        let (_, listing) = parse_one_listing("put a {v: [1, 2]}, {w: [3]}").unwrap();
        assert!(listing.whole);
    }

    /// Each place the parser reads or steps to is among the tokens, a few
    /// on at most, each level is held to its limit before it is taken, and
    /// each count is of tokens (docs/design/conventions.md#arithmetic): a
    /// text cut anywhere, its head or its tail, is read or refused by
    /// every reader -- a statement, as written, listed, a query string's
    /// lists, the shell's -- none panicking, in a test build, whose
    /// overflow checks panic at a sum past its bound. Every text the
    /// corpus writes by hand (`kinds.txt`), and texts reaching the arms
    /// it holds few of. A tail beginning at `>` is the list's start above.
    #[test]
    fn a_text_cut_anywhere_is_read_or_refused_by_every_reader() {
        let kinds = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../integrations/fennecql-corpus/kinds.txt"
        ))
        .unwrap();
        let more = [
            "select o.id, c.name from orders o left join customers c on c.id = o.customer_id \
             join items i on i.order_id = o.id where c.id is null and o.n > 1",
            "select a from t where exists (select 1 from u where u.t_id = t.id and (u.n = 1)) \
             and x not between 1 and 2 and y not like 'a%' escape '!' and z = any($1) \
             and w <> all($2) and v not in (select k from w where k > - - -1)",
            "get t select count(distinct x) filter (where x > 1) as c, bucket(at, 15m), \
             highlight(f), snippet(f, 3, '..') match f 'a' order v <-> [1, 2.5] limit $1",
            "get a lookup b on a_id required lookup c on (x, y) = (x, y) where n = 1 limit 2",
            "create table t (id serial primary key, v vector(3), [[text]] tags, unique (a, b), \
             primary key (id)); create index on t using hnsw (v vector_l2_ops) \
             with (m = 16, ef_construction = 64)",
            "put c {a: [1, 2], b: {c: [0.5]}}, {a: [[3]]} if absent else set {n: n + new.n}",
            "create statement s($p int) on hook h where event.type = 'x' as put c {n: $p}; \
             create statement e every 5m as put c {at: slot()}; \
             create statement b after insert on c where new.n > 1 as set d {m: new.n}; \
             call f(a => 1, 2); describe statement s; alter collection c alter field f @ttl(1d)",
            "select count(*) n, sum(x) from t group by n having count(*) > 1 order by 1 desc",
        ];
        let read_every_way = |t: &str| {
            let _ = parse(t);
            let _ = parse_exact(t);
            #[cfg(not(target_arch = "wasm32"))]
            let _ = parse_one_listing(t);
            let _ = parse_select_list(t);
            let _ = parse_group_list(t);
            let _ = parse_facet_list(t);
            let _ = reading(t);
        };
        let texts = kinds
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .chain(more);
        for t in texts {
            for (k, _) in t.char_indices().chain([(t.len(), ' ')]) {
                read_every_way(&t[..k]);
                read_every_way(&t[k..]);
            }
        }
    }

    /// What a text's items each ask of the rest of it is walked a few steps
    /// an item, however many they are: a text twice as long takes some twice
    /// the steps. Each of these was asked from the start by every item -- the
    /// byte a name begins at, what a list's left side reads, the item a key
    /// names, the pairs no key joins -- and 512 KB of one, from whoever may ask
    /// a server anything, held a thread of it for 43 s.
    #[test]
    fn what_a_text_s_items_ask_is_walked_once() {
        fn list(n: usize, item: impl Fn(usize) -> String, by: &str) -> String {
            (0..n).map(item).collect::<Vec<_>>().join(by)
        }
        // `n` terms joined two by two, a tree as deep as their count's bits.
        fn joined(n: usize, term: &str, by: &str) -> String {
            match n {
                1 => term.to_string(),
                _ => {
                    let (a, b) = (joined(n / 2, term, by), joined(n - n / 2, term, by));
                    format!("({a} {by} {b})")
                }
            }
        }
        type Text = fn(usize) -> String;
        let texts: [(&str, Text); 18] = [
            ("a number and a name", |n| {
                format!("select {} from t", list(n, |i| format!("1 a{i}"), ","))
            }),
            ("a parameter and a name, past a letter outside ASCII", |n| {
                let items = list(n, |i| format!("$1 ş{i}"), ",");
                format!("select 'ğ' as ğ, {items} from t")
            }),
            ("the left side of a list of texts", |n| {
                let left = list(n, |_| "a".into(), ",");
                format!(
                    "get t where coalesce({left}) in [{}]",
                    list(n, |_| "\"x\"".into(), ",")
                )
            }),
            ("the left side of a list of worked out texts", |n| {
                let items = list(n, |_| "lower(\"x\")".into(), ",");
                format!(
                    "get t where coalesce({}, a) in ({items})",
                    list(n, |_| "1".into(), ",")
                )
            }),
            ("the item a key names", |n| {
                let items = list(n, |i| format!("z.a{i}"), ",");
                format!("select {items}, count(*) as c from t z group by {items}")
            }),
            ("the item an order names, and a `having`", |n| {
                let named = list(n, |i| format!("max(z.a{i}) as m{i}"), ",");
                let read = list(n, |i| format!("m{i}"), ",");
                format!(
                    "select z.k, {named} from t z group by z.k having coalesce({read}) > 1 \
                     order by {read}"
                )
            }),
            // A query inside asks for its own pairs alone: no step here.
            ("a pair of names beside queries inside", |n| {
                let pairs = list(
                    n,
                    |_| "when a.x is not distinct from a.y then true".into(),
                    " ",
                );
                let inner = "when exists (select 1 from b where b.k = a.k) then true";
                let inner = list(n, |_| inner.into(), " ");
                format!("select a.v from a where case {pairs} {inner} end")
            }),
            ("a pair of names beside a join's keys", |n| {
                let keys = joined(n, "b.k = a.k", "and");
                let pairs = joined(n, "b.x is not distinct from b.y", "or");
                format!("select a.v, b.v from a join b on {keys} and {pairs}")
            }),
            ("a join's columns worked out beside its fields", |n| {
                let fields = list(n, |i| format!("a.x{i}"), ",");
                let worked = list(n, |i| format!("a.n + 1 as c{i}"), ",");
                format!("select {fields}, {worked}, b.v from a join b on b.k = a.k")
            }),
            ("a join's fields, and the items its order names", |n| {
                let fields = list(n, |i| format!("a.x{i}, b.y{i}"), ",");
                let named = list(n, |i| format!("x{i}"), ",");
                format!("select {fields} from a join b on b.k = a.k order by {named}")
            }),
            ("the items a join's keys name", |n| {
                let fields = list(n, |i| format!("a.x{i}"), ",");
                format!(
                    "select {fields}, count(*) as c from a join b on b.id = a.k group by {}",
                    list(n, |i| format!("x{i}"), ",")
                )
            }),
            // Each item called what the field beside it is.
            ("the items a join's keys are, by their tables' names", |n| {
                let items = list(n, |i| format!("b.x{i} as x{}", i + 1), ",");
                let best = list(n, |i| format!("max(b.y{i}) as m{i}"), ",");
                let keys = list(n, |i| format!("b.x{i}"), ",");
                let by = list(n, |i| format!("max(b.y{i})"), ",");
                format!(
                    "select {items}, {best} from a join b on b.k = a.id group by {keys} \
                     having coalesce({keys}) > 0 order by {keys}, {by}"
                )
            }),
            ("the items an order over groups is", |n| {
                let items = list(n, |i| format!("z.x{i} as y{i}"), ",");
                let keys = list(n, |i| format!("z.x{i}"), ",");
                format!("select {items}, count(*) as c from t z group by {keys} order by {keys}")
            }),
            ("an alias's columns worked out beside its fields", |n| {
                let fields = list(n, |i| format!("z.x{i}"), ",");
                let worked = list(n, |i| format!("z.n + 1 as c{i}"), ",");
                format!("select {fields}, {worked} from a z")
            }),
            ("the items a `distinct` orders by", |n| {
                let items = list(n, |i| format!("a + 1 as c{i}"), ",");
                let named = list(n, |i| format!("c{i}"), ",");
                format!("select distinct {items} from t order by {named}")
            }),
            ("the keys a `distinct` lists", |n| {
                let keys = list(n, |i| format!("a{i}"), ",");
                format!("select distinct {keys}, count(*) as c from t group by {keys}")
            }),
            ("a definition's text", |n| {
                #[cfg(feature = "statements")]
                let text = |i| format!("create statement s{i}() as select a, 1 b from t limit 5");
                #[cfg(not(feature = "statements"))]
                let text = |i| format!("select a, 1 b from t{i}");
                list(n, text, ";\n")
            }),
            ("a field's comment", |n| {
                let fields = list(n, |i| format!("a{i} int # 0 = new, 1 = paid\n"), ",");
                format!("create collection t ({fields})")
            }),
        ];
        for (what, text) in texts {
            let steps = |n: usize| {
                let text = text(n);
                crate::WALKED.with(|w| w.set(0));
                parse(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
                (crate::WALKED.with(std::cell::Cell::get), text.len())
            };
            let ((one, _), (two, len)) = (steps(2_000), steps(4_000));
            assert!(
                two <= one * 5 / 2,
                "{what}: {one} steps, and {two} for twice the text"
            );
            assert!(two < len * 4, "{what}: {two} steps for {len} bytes");
        }
    }

    /// An `explain` of an `explain` is refused at the second word, before
    /// the parser calls itself for it: a megabyte and a half of them is
    /// refused there too, where each word was a frame of the stack and the
    /// process ended (fuzz-smoke found 2 045 of them one after another in
    /// 16 KiB, under ASan).
    #[test]
    fn an_explain_of_an_explain_is_refused_before_the_parser_calls_itself() {
        for (text, at) in [
            ("explain explain get a".to_string(), 8),
            ("EXPLAIN\n  Explain select * from a".to_string(), 10),
            ("explain ".repeat(200_000) + "get a", 8),
            // The fuzzer's own 16 384 bytes, a statement and then the
            // words: the second statement's second word is refused.
            (
                "explain get d"
                    .chars()
                    .chain("explain ".chars().cycle())
                    .take(16_384)
                    .collect(),
                29,
            ),
        ] {
            let e = parse(&text).unwrap_err().to_string();
            assert_eq!(
                e,
                format!("query error: position {at}: `explain` takes a `get` or `select`"),
                "{} bytes",
                text.len()
            );
        }
        // One `explain` reads what it read, and refuses what it refused
        // where it refused it: after the statement it took.
        assert!(matches!(
            parse_one("explain get a where b = 1"),
            Ok(Statement::Explain(_))
        ));
        let e = parse_one("explain put a {b: 1}").unwrap_err().to_string();
        assert!(e.ends_with("`explain` takes a `get` or `select`"), "{e}");
        assert!(!e.contains("position 8:"), "{e}");
    }

    /// An engine's check whose refusal the parser passes on with its place
    /// says one kind, the refusal's own: it said the check's after the
    /// place, a second `query error: ` or another's.
    #[test]
    fn a_refusal_the_parser_passes_on_says_one_kind() {
        let chained = "get t".to_string() + &" lookup a on b".repeat(10);
        for (text, at, why) in [
            // `Select::check`'s.
            (
                "get t group a",
                13,
                "`group` needs an aggregate to answer with: `select <key>, count(*)`",
            ),
            (
                "get t count limit 5 order a",
                27,
                "`count` cannot be used together with `order`",
            ),
            // `Select::check_subquery`'s, the chain's own.
            (
                "get t where b in (get t select a, b)",
                35,
                "`in (get t ...)` takes one column: `select` exactly one field",
            ),
            (&chained, 125, "`lookup` chained too deep: at most 8 levels"),
            // `Value::object`'s, of another kind.
            ("put t {j: {a: 1, a: 2}}", 22, "key `a` was given twice"),
        ] {
            let e = parse(text).unwrap_err();
            assert_eq!(e, Error::Query(format!("position {at}: {why}")), "{text}");
        }
    }

    fn refusal(r: &Reading) -> &Refusal {
        match &r.rest {
            Rest::Refused(r) => r,
            other => panic!("not refused: {other:?}"),
        }
    }

    /// What a text reads as, a line at a time: whole where a `;` or a
    /// statement follows, the last left to what comes after, and a word
    /// that begins no statement holding back the statement before it.
    #[test]
    fn a_text_reads_as_whole_statements_and_what_is_left() {
        let r = reading("");
        assert_eq!((r.whole.len(), &r.rest), (0, &Rest::Nothing));
        let r = reading("get a");
        assert!(r.whole.is_empty() && matches!(r.rest, Rest::Last(0, _)));
        let r = reading("get a;  -- done\n");
        assert_eq!((r.whole, r.rest), (vec![(0, 16)], Rest::Nothing));
        let r = reading("get a\nget b");
        assert_eq!(r.whole, [(0, 6)]);
        assert!(matches!(r.rest, Rest::Last(6, _)));
        // One statement over three lines.
        let r = reading("get notes select body\n  where topic = 4\n  order posted desc\n");
        assert!(r.whole.is_empty() && matches!(r.rest, Rest::Last(0, _)));
        let r = reading("del notes\n  where id = 3");
        let Rest::Last(0, s) = r.rest else { panic!() };
        assert!(matches!(
            *s,
            Statement::Delete {
                filter: Some(_),
                ..
            }
        ));
        // A `;` ends a statement: no clause goes on past it, and one written
        // past it holds the statement back, as `-c` refuses the two.
        let r = reading("del notes; where id = 3");
        assert!(r.whole.is_empty());
        assert_eq!((refusal(&r).at, refusal(&r).begins), (0, Some(11)));
        assert!(parse("del notes; where id = 3").is_err());
        let r = reading("del notes;; get notes");
        assert_eq!(r.whole, [(0, 12)]);
        assert!(matches!(r.rest, Rest::Last(12, _)));
        // Inside brackets a `;` is refused; and `select`, a clause and a
        // statement, begins a statement after one.
        assert!(parse("get a where x in (get b select y;)").is_err());
        let two = parse("get a lookup b on k; select z").unwrap();
        assert!(
            matches!(&two[..], [Statement::Select(_), Statement::Select(s)] if s.collection == "z")
        );
        // A query string's list keeps the `;` after it, and refuses one
        // inside it.
        assert!(parse_select_list("a, b;").is_ok());
        assert!(parse_select_list("a; b").is_err());
        assert!(parse_group_list("a;").is_ok() && parse_facet_list("a top 3;").is_ok());
        // `wher` begins no statement: it may go on with `del notes`, which
        // is refused with it rather than run as every row's delete.
        let r = reading("del notes\nwher id = 3");
        assert!(r.whole.is_empty());
        let f = refusal(&r);
        assert_eq!((f.at, f.begins, f.end), (0, Some(10), false));
        assert!(f.error.to_string().contains("unknown command `wher`"));
        // Refused inside a statement that began as one: the one before is whole.
        let r = reading("put a {x: 1}\nget b limit \"x\"");
        assert_eq!(r.whole, [(0, 13)]);
        assert_eq!((refusal(&r).at, refusal(&r).begins), (13, None));
        // Cut short by the end, and by an open string.
        assert!(refusal(&reading("get a where")).end);
        assert!(refusal(&reading("put a {s: \"it's")).end);
        assert!(!refusal(&reading("get a where x = 1 !")).end);
        // A `;`, a keyword or a quote in a string or a comment is neither.
        for text in [
            "put notes {body: \"a; where id = 3\"}",
            "put notes {body: 'del notes; -- no'}",
            "get notes -- it's; del notes\n",
            "get notes # \"where\n  where id = 3",
        ] {
            let r = reading(text);
            assert!(
                r.whole.is_empty() && matches!(r.rest, Rest::Last(0, _)),
                "{text}"
            );
        }
    }

    /// The places are bytes, which a caller slices the text by: in
    /// characters, as tokens count them, a statement after a `ç` was sliced
    /// a byte early.
    #[test]
    fn a_reading_is_placed_in_bytes() {
        let text = "put a {b: \"çay\"}\nput a {b: \"ş\"}; get a";
        let r = reading(text);
        let got: Vec<&str> = r.whole.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(got, ["put a {b: \"çay\"}\n", "put a {b: \"ş\"}; "]);
        let Rest::Last(at, _) = r.rest else { panic!() };
        assert_eq!(&text[at..], "get a");
        let spans = spans(text).unwrap();
        let got: Vec<&str> = spans.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(got, ["put a {b: \"çay\"}\n", "put a {b: \"ş\"}; ", "get a"]);
        let r = reading("put a {b: \"ü\"}\nwher x");
        assert_eq!((refusal(&r).at, refusal(&r).begins), (0, Some(16)));
        // Letters of three bytes and four, and a statement after each.
        let text = "put a {b: \"名前\"} put a {b: \"😀😀\"};get a -- ü\nget b";
        let r = reading(text);
        let got: Vec<&str> = r.whole.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(
            got,
            [
                "put a {b: \"名前\"} ",
                "put a {b: \"😀😀\"};",
                "get a -- ü\n"
            ]
        );
        let Rest::Last(at, _) = r.rest else { panic!() };
        assert_eq!(&text[at..], "get b");
    }

    /// Statements of every kind, written whole.
    const WRITTEN: &[&str] = &[
        "get notes select body, posted where topic = 3 and posted > 1 order posted desc limit 10 offset 2",
        "get docs where year >= 2020 near embed [0.1, 0.2] limit 5",
        "get docs select title near embed $1 ef 64 exact limit 5",
        "get products match title $1 fuzzy prefix limit 10",
        "get notes select body, highlight(body) match body \"oasys stars\" fuzzy limit 10",
        "get docs match body $1 near embed $2 fuse k 60 candidates 40 limit 10",
        "get docs match body $1 rerank embed $2 candidates 50 limit 10",
        "get notes where topic in (get topics select id where name ~ \"x\") limit 3",
        "get notes where topic in [1, 2, 3] and not (body is null) or posted < now() - 1000",
        "get notes select topic, count(*) as n group topic having n > 1 order n desc limit 5",
        "get e select bucket(at, 1d, 'Europe/Berlin') as day, count(*) group day",
        "get notes select a + b as total, case when a > 1 then 'x' else 'y' end as k",
        "get notes select topic + 1 as a, topic + 2 as b",
        "get orders lookup lines on order_id required select sku limit 3",
        "get shops lookup orders on (org, shop) = (org, id) order at desc limit 3",
        "get products facet brand top 5 disjunctive, price ranges [0, 2500, 5000] limit 20",
        "get notes order distance(loc, $1) limit 1",
        "get notes where meta.source.rank > 2 order body collate tr limit 1 require 1",
        "select a, b from notes where a = 1 order b limit 2",
        "explain get notes where topic = 3 order posted desc",
        "put notes {body: \"a night\", topic: 3, posted: now()}",
        "put notes [{body: \"a\", embed: [0.1, -0.2]}, {body: \"b\", meta: {k: [1, 2.5]}}]",
        "put locks {name: \"nightly\", owner: $1, at: now()} if absent",
        "put hits {key: $1, n: 1} if absent else set {n: n + new.n} require 1 returning id",
        "insert into notes {body: $1} returning *",
        "put ev $1",
        "set jobs {owner: $1, run_at: now() + 30000, attempts: attempts + 1} where run_at <= now() order run_at limit 10 returning *",
        "set docs {body: $1, version: version + 1} where id = $2 and version = $3 require 1",
        // A guard that says why: its `else` on the next line goes on with it.
        "set accounts {balance: balance - $1} where id = $2 and balance >= $1 require 1 else 'insufficient funds'",
        "get accounts where id = $1 limit 1 require 1 else \"no such account\"",
        "insert likes {post: $1, user: $2} if absent require 1 else 'it''s liked already' returning id",
        "update notes set {topic: 4} where id = 3",
        "del notes where id = 3",
        "delete from notes where topic = 4 order posted limit 1 returning id",
        "create collection notes (body text @text(prefix=3), topic int @hash, posted timestamp @sorted, embed vector<384> @hnsw(cosine, m=16), @sorted(topic, posted desc))",
        "create collection words (body text @text(accents, prefix=6), title text @hash @text(chars, accents))",
        "create collection if not exists users (email text nocase @unique, name text collate tr required)",
        "create index on notes (embed) @hnsw(cosine, quant=int8)",
        "create index if not exists on notes (topic, posted desc) @sorted",
        "drop index on notes (topic, posted)",
        "drop collection if exists notes",
        "alter collection notes add field mood text",
        "alter collection notes rename field mood to feel",
        "alter collection notes alter field posted @ttl(30d)",
        "collections",
        "describe notes",
        "compact notes",
        // SQL's spellings, the same statements.
        "insert into notes (body, topic) values ('a', 3), ($1, $2) on conflict (topic) do update set body = excluded.body returning id",
        "insert into notes values {body: 'a'}, {body: 'b'} on conflict do nothing",
        "update notes set topic = 4, body = body || '!' where id = 3 returning *",
        "get notes where topic not in (1, 2) and posted between $1 and $2 and body like 'a%' escape '!' and body is distinct from 'it''s'",
        "get notes where topic in $1 and id not in $2 and posted = any($3) and body <> all($4)",
        "select topic, count(body) from notes where body ilike '%x%' and id in (select distinct n from tops) group by topic order by topic desc nulls last",
        // SQL's joins, subqueries and schema, the same statements as their
        // FennecQL.
        "select o.id, c.name as who from orders o join customers c on c.id = o.customer_id where c.country = 'IT' and o.total > 1 order by o.placed desc limit 3 offset 1",
        "select c.name, o.total from customers as c left outer join orders o on o.customer_id = c.id and o.status = 'paid' order by c.id",
        "select l.qty, o.status, c.name from lines l inner join orders o on o.id = l.order_id left join customers c on c.id = o.customer_id",
        "select o.* from customers c, orders o where o.customer_id = c.id and c.country = $1",
        "select c.id, count(o.id) as n from customers c join orders o on o.customer_id = c.id where c.country = 'IT' group by c.id",
        "select distinct city from users where age > 3 order by city",
        "select status s, count(*) n from orders group by status",
        "select count(*) filter (where tier is null) as nulls, sum(t) filter (where k = 1) as s from users",
        "select email from customers c where not exists (select 1 from orders o where o.customer_id = c.id and o.total > 2)",
        "update orders set status = 'paid' where id = (select id from orders where status = 'open' order by placed limit 1) returning id",
        "create table if not exists users (id serial primary key, name varchar(80) not null, email text unique, tags text[], emb vector(3), at timestamp with time zone, unique (name, email))",
        "create unique index users_email on users using btree (email)",
        "create index on docs using hnsw (emb vector_cosine_ops) with (m = 16)",
        "select id from docs where k = 1 order by emb <=> $1 limit 5",
        // Named statements: a body over lines reads as one definition, an
        // unended `begin` reading on to its `end`.
        "create statement transfer($from int, $to int, $amount int) claims (sub text) comment 'Moves an amount' check $amount > 0 and $from != $to as begin get accounts select id where id = $from and owner = $jwt.sub limit 1 require 1; set accounts {balance: balance - $amount} where id = $from and balance >= $amount require 1; set accounts {balance: balance + $amount} where id = $to require 1; insert entries {from: $from, to: $to, amount: $amount, by: $jwt.sub, at: now()} returning id, at end",
        "create or replace statement claim($queue text) claims (sub text, groups [text] from \"cognito:groups\") as set jobs {owner: $jwt.sub, run_at: now() + 30000, attempts: attempts + 1} where queue = $queue and run_at <= now() order run_at limit 1 returning id, payload",
        "create statement purge($n int = 10) public scans as del sessions where seen < now() - 86400000",
        // A `case`'s `end` inside a body, and a `;` before the body's own:
        // the studio's splitter reads it as one statement too.
        "create statement grade($id int) as begin get scores select id, case when points >= 90 then 'a' else 'b' end as grade where id = $id; end",
        // A bound statement: its events, its collection, its condition and
        // its body each go on with the next line until `as` and the body
        // read whole.
        "create statement paid_ledger after set orders where new.status = 'paid' and old.status = 'open' comment 'A ledger line' as begin get accounts select id where id = new.account limit 1 require 1 else 'no such account'; insert ledger {order: new.id, account: new.account, amount: new.total, at: now()}; set accounts {balance: balance - new.total} where id = new.account require 1 end",
        "create or replace statement count_likes after insert or set likes scans as set posts {likes: likes + 1} where id = new.post",
        "create statement unlike after delete likes where old.n > 0 as set posts {likes: likes - 1} where id = old.post order id limit 1",
        "create statement debit after update orders as update accounts set balance = balance - new.total where id = new.account require 1",
        // A scheduled statement: its schedule, its zone, its comment and
        // its body each go on with the next line until `as` and the body
        // read whole -- `in '<zone>'` after the schedule too, which the
        // form never reads before `as`.
        "create statement lapse_holds every 1m comment 'Lapses each hold whose time is up' as set holds {state: 'lapsed', lapsed_at: now()} where state = 'held' and until < now() order until limit 1000",
        "create or replace statement monthly_reset at '0 0 1 * *' in 'Europe/Berlin' scans as set plans {used: 0, period: slot()} where used > 0",
        "create statement nightly every 1 d in '+03:00' as begin get runs select id where at > now() limit 1 require 0 else 'ran'; insert runs {at: slot()}; end",
        "create statement weekdays at '30 9 * * mon-fri' as update reports set due = slot() where due is null",
        // A webhook consumer: its parameters' paths, `on` at a line's end
        // before its `hook` (`Parser::cut`), its hook, its condition, its
        // comment and its body each go on with the next line until `as`
        // and the body read whole -- a quoted key too, and a parameter's
        // `from` with no hook yet, which the next line may bring.
        "create statement stripe_paid($intent text from event.data.object.id, $order text from event.data.object.metadata.order, $amount int from event.data.object.amount_received, $currency text from event.data.object.currency) on hook stripe where event.type = 'payment_intent.succeeded' and event.livemode = true comment 'Marks the order an intent paid' as set orders {status: 'paid', intent: $intent} where ref = $order and total = $amount and currency = $currency and (status = 'open' or intent = $intent) require 1 else 'no open order of that total'",
        "create or replace statement pushed on hook github where hook.event = 'push' as insert pushes {at: now()}",
        "create statement kept($e json from event, $key text from hook.id, $at timestamp from hook.at) on hook clerk check $key != '' scans as begin get events select id where key = $key limit 1 require 0 else 'kept'; insert events {key: $key, at: $at, body: $e}; end",
        "create statement ordered($order text from event.data.object.metadata.\"order-id\" = '') on hook stripe_test where event.data.object.metadata.\"order-id\" != '' as del carts where ref = $order",
        "drop statement if exists transfer",
        "statements",
        "describe statement transfer",
        "call transfer {from: 1, to: 2, amount: 300} as {sub: 'alice'}",
        "call transfer $1 as $2",
        "CALL transfer(1, 2, amount => 300)",
        "call purge",
        // `call` and `statements` are aliases still, in a table's place and
        // a column's.
        "select a from t call",
        "select a call from t",
        "select count(*) statements from t",
        "select c.a, call.b from t c join calls call on call.id = c.id",
        "select a from t statements",
    ];

    /// The words of a text, cut where the white space between them is.
    fn cuts(text: &str) -> Vec<usize> {
        let mut out = Vec::new();
        let mut quote = None;
        for (i, c) in text.char_indices() {
            match (quote, c) {
                (None, '"' | '\'') => quote = Some(c),
                (Some(q), _) if c == q => quote = None,
                (None, ' ') => out.push(i),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn in_takes_a_parameter_holding_the_list() {
        let filter = |text: &str| match parse_one(text) {
            Ok(Statement::Select(s)) => s.filter.unwrap(),
            other => panic!("{text}: {other:?}"),
        };
        let field = || Box::new(Expr::Field("id".into()));
        let listed = |i| Expr::InParam(field(), i);
        assert_eq!(filter("get p where id in $1"), listed(0));
        assert_eq!(
            filter("get p where id not in $3"),
            Expr::Not(Box::new(listed(2)))
        );
        assert_eq!(filter("get p where id = any($2)"), listed(1));
        assert_eq!(
            filter("get p where id <> all($1)"),
            Expr::Not(Box::new(listed(0)))
        );
        // What was read before reads as it was: a list of one parameter,
        // and `any(...)` of anything but a parameter a call.
        assert_eq!(
            filter("get p where id in [$1]"),
            Expr::In(field(), vec![Expr::Param(0)])
        );
        // A field named `any` is a field.
        assert_eq!(
            filter("get p where id = any"),
            Expr::Cmp(CmpOp::Eq, field(), Box::new(Expr::Field("any".into())))
        );
        // Every other `any(` or `all(` after a comparison is refused,
        // naming the `in` to write, at its word: no build has either
        // function, and the call it was read as was refused only as it ran.
        for (text, word) in [
            ("get p where id = any([1, 2])", "any"),
            ("get p where id = ANY(get q select id)", "ANY"),
            ("get p where id <> all([1])", "all"),
            ("get p where id = any(x)", "any"),
            ("get p where id > any($1)", "any"),
            ("get p where id = all($1)", "all"),
            ("get p where id != any($1)", "any"),
        ] {
            let e = parse_one(text).unwrap_err().to_string();
            let at = format!("position {}:", text.find(word).unwrap());
            assert!(e.contains(&at), "{text}: {e}");
            assert!(e.contains("`x in [1, 2]`, `x in (get ...)`"), "{text}: {e}");
        }
        // The list's parameter counts as the statement's.
        assert_eq!(parse_one("get p where id in $4").unwrap().max_param(), 4);
        let e = parse_one(r#"get p where "id" in $1"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not \"id\""), "{e}");
    }

    /// Every statement, written over lines cut between any of its words
    /// and read a line at a time as the shell reads one: never read as two,
    /// never refused for good before its last line -- each refusal is one a
    /// next line moves (`Refusal::stands`) -- and read whole at the end as
    /// the statement written on one line is.
    #[test]
    fn a_statement_written_over_lines_reads_as_one() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for text in WRITTEN {
            let want = parse_one(text).unwrap();
            let cuts = cuts(text);
            for round in 0..200 {
                // Every single cut first, then cuts at random.
                let chosen: Vec<usize> = match round < cuts.len() {
                    true => vec![cuts[round]],
                    false => cuts
                        .iter()
                        .copied()
                        .filter(|_| {
                            x ^= x << 13;
                            x ^= x >> 7;
                            x ^= x << 17;
                            x.is_multiple_of(3)
                        })
                        .collect(),
                };
                let mut lines = Vec::new();
                let mut from = 0;
                for c in chosen.iter().copied().chain([text.len()]) {
                    lines.push(format!("{}\n", &text[from..c]));
                    from = c;
                }
                let mut buf = String::new();
                let mut held: Option<Refusal> = None;
                for line in &lines {
                    buf.push_str(line);
                    let r = reading(&buf);
                    assert!(r.whole.is_empty(), "{lines:?} read as two");
                    match r.rest {
                        Rest::Refused(now) => {
                            if let Some(before) = &held {
                                assert!(!before.stands(&now), "{lines:?}: {now:?}");
                            }
                            held = Some(now);
                        }
                        _ => held = None,
                    }
                }
                let r = reading(&buf);
                assert!(r.whole.is_empty());
                let Rest::Last(0, got) = r.rest else {
                    panic!("{lines:?}: {:?}", r.rest)
                };
                assert_eq!(*got, want, "{lines:?}");
            }
        }
    }

    /// A line typed, with no next line to ask: of every statement cut after
    /// any of its words, with no string or bracket left open (which the
    /// shell reads on past), a refusal stands alone only where a check a
    /// next line could satisfy is one `limit` cannot reach -- the ones
    /// below, each refused as it was when the shell ran every line as it
    /// came. Pasted or piped, the next line is there to tell.
    #[test]
    fn a_statement_typed_up_to_a_word_is_left_open() {
        let mut stood = Vec::new();
        for text in WRITTEN {
            for c in cuts(text) {
                let prefix = &text[..c];
                let mut gate = crate::lexer::Unclosed::default();
                gate.feed(prefix);
                if gate.is_open() {
                    continue;
                }
                let r = reading(prefix);
                assert!(r.whole.is_empty(), "{prefix} read as two");
                if let Rest::Refused(f) = r.rest {
                    if f.stands_alone(prefix) {
                        stood.push(prefix);
                    }
                }
            }
        }
        assert_eq!(
            stood,
            [
                // An item with no name yet, which `as` would give it.
                "get e select bucket(at, 1d, 'Europe/Berlin')",
                "get notes select a + b",
                "get notes select a + b as total, case when a > 1 then 'x' else 'y' end",
                "get notes select topic + 1",
                "get notes select topic + 1 as a, topic + 2",
                // The SQL order's list, before its `from`.
                "select a,",
                "select a, b",
                // `@ttl(..)` decides the arm, a token past the field.
                "alter collection notes alter",
                "alter collection notes alter field",
                "alter collection notes alter field posted",
                // The SQL order's list again, of the spellings' statement.
                "select topic,",
                "select topic, count(body)",
                // And of the joins', its tables' names before their
                // `from`.
                "select o.id,",
                "select o.id, c.name",
                "select o.id, c.name as who",
                "select c.name,",
                "select c.name, o.total",
                "select l.qty,",
                "select l.qty, o.status,",
                "select l.qty, o.status, c.name",
                "select o.*",
                "select c.id,",
                "select c.id, count(o.id)",
                "select c.id, count(o.id) as n",
                // Read as every column of a collection `city`, as `select
                // city` is, whose rows `distinct` drops none of.
                "select distinct city",
                "select status s,",
                "select status s, count(*)",
                "select status s, count(*) n",
                "select count(*)",
                "select count(*) filter",
                "select count(*) filter (where tier is null)",
                "select count(*) filter (where tier is null) as nulls,",
                "select count(*) filter (where tier is null) as nulls, sum(t)",
                "select count(*) filter (where tier is null) as nulls, sum(t) filter",
                "select count(*) filter (where tier is null) as nulls, sum(t) filter (where k = 1)",
                "select count(*) filter (where tier is null) as nulls, sum(t) filter (where k = 1) as s",
                // And of the aliases named statements' words still are.
                "select count(*)",
                "select count(*) statements",
                "select c.a,",
                "select c.a, call.b",
            ]
        );
        // A refusal of what was read stands at once, wherever it is placed.
        for text in [
            "get notes limit \"x\"",
            "create index on notes (f) @foo",
            "put notes {a: 1} require \"x\"",
            "create collection x ()",
        ] {
            let Rest::Refused(f) = reading(text).rest else {
                panic!("{text}")
            };
            assert!(f.stands_alone(text), "{text}");
        }
    }

    /// What the parser made of a text before the lexer read a list of
    /// numbers as one token, as written where `exact`.
    fn parse_plain(src: &str, exact: bool) -> Result<Vec<Statement>> {
        let mut p = Parser::new(src, crate::lexer::tokenize(src)?, exact, Noting::off());
        let mut out = Vec::new();
        while !p.at_eof() {
            out.push(p.statement()?);
        }
        Ok(out)
    }

    /// A list of numbers read at once parses to the statement its tokens
    /// one by one did, and a text one refused the other refuses: over
    /// numbers of every shape the lexer reads, and some it does not, in
    /// every place a list goes -- read into a vector, and as written, to the
    /// bit (`-0.0`).
    #[test]
    fn a_list_read_as_a_vector_parses_as_its_tokens_did() {
        let items = ITEMS;
        let seps = SEPS;
        let mut read_at_once = 0;
        let mut x = 0x2545f4914f6cdd1du64;
        let mut rnd = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for _ in 0..20_000 {
            let n = rnd(6);
            // Mostly numbers, as a vector is written.
            let mut list = String::from(["[", "[ ", "[\n"][rnd(3)]);
            for k in 0..n {
                if k > 0 {
                    list.push_str(seps[rnd(seps.len())]);
                }
                let it = match rnd(4) {
                    0 => items[rnd(items.len())],
                    _ => items[rnd(10)],
                };
                list.push_str(it);
            }
            if rnd(8) == 0 {
                list.push(',');
            }
            list.push_str(["]", " ]", "\n]"][rnd(3)]);
            let text = match rnd(7) {
                0 => format!("put t {{v: {list}}}"),
                1 => format!("get t where x in {list}"),
                2 => format!("get t where x IN {list} and y = 1"),
                3 => format!("get t near v {list} limit 3"),
                4 => format!("put t [{{v: {list}}}, {{w: {list}}}]"),
                5 => format!("create collection t (x int{list})"),
                _ => format!("get t where x has {list}"),
            };
            match (parse(&text), parse_plain(&text, false)) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{text}"),
                (Err(_), Err(_)) => {}
                (a, b) => panic!("{text}: {a:?} against {b:?}"),
            }
            read_at_once += crate::lexer::tokenize_values(&text)
                .is_ok_and(|(t, _)| t.iter().any(|t| matches!(t.tok, Tok::Values(_))))
                as u32;
            match (parse_exact(&text), parse_plain(&text, true)) {
                (Ok(a), Ok(b)) => assert_eq!(format!("{a:?}"), format!("{b:?}"), "{text}"),
                (Err(_), Err(_)) => {}
                (a, b) => panic!("{text}: {a:?} against {b:?}"),
            }
        }
        // As written, the lists were read at once, many times over.
        assert!(read_at_once > 5_000, "{read_at_once}");
    }

    /// The numbers [`a_list_read_as_a_vector_parses_as_its_tokens_did`]
    /// writes lists of: every shape the lexer reads, and some it does not.
    const ITEMS: [&str; 33] = [
        "0",
        "-0",
        "7",
        "-123",
        "0.5",
        "-0.0",
        "1e5",
        "1E-3",
        "2.5e+2",
        "-4.25E1",
        "9007199254740993",
        "-9007199254740993",
        "9223372036854775807",
        "99999999999999999999",
        "3.14159265358979323846264338",
        "1e",
        "1.5e1234",
        "1e-400",
        ".5",
        "1.",
        "1_000",
        "0.1_5",
        "\"a\"",
        "$1",
        "[1]",
        "[]",
        "-",
        "- 1",
        "1e05",
        "0.000001",
        "123456789.123456789",
        "-- c\n1",
        "1 # c\n",
    ];
    const SEPS: [&str; 5] = [", ", ",", " , ", ",\n", "\t,\t"];

    /// A `put` read with its documents' lists as written beside
    /// (`parse_one_listing`) is `parse_one`'s statement, and those lists put
    /// in their places (`read_listed`) make the one the whole text read as
    /// written does (`parse_exact`), to the bit, where the listing is whole:
    /// every list read into a vector a document's field's. Over documents of
    /// several fields, lists among other values, nested ones, one hiding a
    /// rounding, a list given a field of an `else set`, which the listing is
    /// not whole for, a letter outside ASCII before a list, a parameter, an
    /// `in [...]`, whose list keeps its numbers either way, and a
    /// `returning` after.
    #[test]
    fn a_put_s_lists_read_again_are_its_text_read_as_written() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        let (mut listed, mut not) = (0, 0);
        // Texts read whole again holding a parameter, an `in` and a
        // `returning`: each shape met many times.
        let mut shapes = [0u32; 3];
        for _ in 0..20_000 {
            let docs = 1 + rnd(3);
            let mut text = String::from(["put t ", "insert into t ", "put t "][rnd(3)]);
            let bracketed = docs > 1 || rnd(2) == 0;
            if bracketed {
                text.push('[');
            }
            for d in 0..docs {
                if d > 0 {
                    text.push_str(", ");
                }
                text.push('{');
                for f in 0..1 + rnd(4) {
                    if f > 0 {
                        text.push_str(", ");
                    }
                    text.push_str(&format!("f{f}: "));
                    let mut list = String::from("[");
                    for k in 0..rnd(6) {
                        if k > 0 {
                            list.push_str(SEPS[rnd(SEPS.len())]);
                        }
                        list.push_str(match rnd(4) {
                            0 => ITEMS[rnd(ITEMS.len())],
                            _ => ITEMS[rnd(10)],
                        });
                    }
                    list.push(']');
                    match rnd(14) {
                        0 => text.push_str("'é'"),
                        10 => text.push_str("[1.00000001, 2]"),
                        1 => text.push_str(&format!("{{j: {list}}}")),
                        2 => text.push_str(&format!("[{list}, [2]]")),
                        3 => text.push('7'),
                        4 => text.push_str(&format!("{list} + 1")),
                        11 => text.push_str(&format!("${}", 1 + rnd(3))),
                        12 => text.push_str(&format!("3 in {list}")),
                        13 => text.push_str(&format!("$1 in {list}")),
                        _ => text.push_str(&list),
                    }
                }
                text.push('}');
            }
            if bracketed {
                text.push(']');
            }
            if rnd(6) == 0 {
                text.push_str(" if absent else set {f0: [0.5, 0.25]}");
            }
            match rnd(8) {
                0 => text.push_str(" returning id"),
                1 => text.push_str(" returning *"),
                2 => text.push_str(" returning f0, id"),
                _ => {}
            }
            let quick = parse_one(&text);
            let (mut stmt, listing) = match (parse_one_listing(&text), &quick) {
                (Ok((s, l)), Ok(q)) => {
                    // To the bit: `==` takes -0 for 0.
                    assert_eq!(format!("{s:?}"), format!("{q:?}"), "{text}");
                    (s, l)
                }
                (Err(_), Err(_)) => continue,
                (a, b) => panic!("{text}: {a:?} against {b:?}"),
            };
            let mut listing = listing;
            let lists = format!("{stmt:?}").contains("Vector") as u32;
            match read_listed(&mut stmt, &mut listing) {
                true => {
                    let exact = parse_exact(&text).unwrap().remove(0);
                    assert_eq!(format!("{stmt:?}"), format!("{exact:?}"), "{text}");
                    listed += lists;
                    for (n, shape) in shapes.iter_mut().zip(["$", " in ", "returning"]) {
                        *n += (lists == 1 && text.contains(shape)) as u32;
                    }
                }
                false => not += 1,
            }
        }
        // Both ways, many times over.
        assert!(listed > 1_000 && not > 1_000, "{listed} {not}");
        assert!(shapes.iter().all(|&n| n > 300), "{shapes:?}");
    }
}
