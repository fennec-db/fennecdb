//! The options that say how a table becomes a collection -- `--where`,
//! `--vector`, `--index`, `--cast`, `--id`, `--batch` -- read from their
//! text. `fennec import` takes them as they are, and `fennec-server --follow` as
//! `--follow-where` and so on: one reading of each, which two copies of had
//! drifted before (`--index`'s).

use crate::{IdSource, Options};
use fennec_core::query::{Expr, Select, Statement};
use fennec_core::schema::{Composite, IndexKind};
use fennec_core::value::DataType;

/// The options above, each taking a value: the one list `fennec import`
/// reads and `fennec-server` offers as `--follow-<name>`, whose tests hold
/// each to the binary's help and its dump of flags
/// (`integrations/api-golden/`): the server makes those flags from this
/// list at run time, where no scan of its sources sees them.
pub const OPTIONS: [&str; 6] = [
    "--where", "--vector", "--index", "--cast", "--id", "--batch",
];

/// `text`, words of this crate's that name flags as `fennec import` has
/// them, with the names `fennec-server` has for them: `--follow-cast` for
/// `--cast`. A server's mirror refused in the other's was told to change a
/// flag it does not have.
pub fn follow_flags(text: &str) -> String {
    let mut said = text.to_string();
    for flag in OPTIONS
        .iter()
        .chain(&["--table", "--slot", "--publication"])
    {
        said = said.replace(flag, &format!("--follow-{}", &flag["--".len()..]));
    }
    said
}

/// Applies `flag`, one of [`OPTIONS`], with its `value`: `None` for a flag
/// that is not one of them.
pub fn option(opts: &mut Options, flag: &str, value: &str) -> Option<Result<(), String>> {
    // Only the list's: an arm below it does not name is no option.
    if !OPTIONS.contains(&flag) {
        return None;
    }
    let done = match flag {
        // The last of two was taken, and rows the first left out came in.
        "--where" if opts.filter.is_some() => {
            Err("--where a second time: join the conditions with `and`".into())
        }
        "--where" => parse_where(value).map(|e| opts.filter = Some(e)),
        "--vector" => parse_vector(value).map(|v| opts.vectors.push(v)),
        // `owner,created desc@sorted`: an index over several fields.
        "--index" => match parse_composite(value) {
            Some(c) => c.map(|c| opts.composites.push(c)),
            None => parse_index(value).map(|i| opts.indexes.push(i)),
        },
        "--cast" => parse_cast(value).map(|c| opts.casts.push(c)),
        "--id" => {
            opts.id = match value {
                "none" => IdSource::Generated,
                column => IdSource::Column(column.to_string()),
            };
            Ok(())
        }
        "--batch" => match value.parse() {
            Ok(0) => Err("--batch cannot be zero".into()),
            Ok(n) => {
                opts.batch = n;
                Ok(())
            }
            Err(_) => Err(format!("--batch expects a number, got `{value}`")),
        },
        _ => return None,
    };
    Some(done)
}

/// `field:N`
pub fn parse_vector(s: &str) -> std::result::Result<(String, usize), String> {
    let (name, dim) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("--vector expects `field:N`, got `{s}`"))?;
    let dim: usize = dim
        .trim()
        .parse()
        .map_err(|_| format!("the --vector dimension must be a number, got `{dim}`"))?;
    if name.is_empty() || dim == 0 {
        return Err(format!("invalid --vector: `{s}`"));
    }
    Ok((name.to_string(), dim))
}

/// Turns the `--where` contents into a FennecQL expression.
///
/// There is no separate expression parser; the expression is wrapped in a
/// `get` body and handed to the real parser. What it read past the
/// condition is refused, whatever clause of a `get` it is, one the language
/// gains among them: clauses named one by one to refuse left `match`,
/// `lookup`, `require` and `facet` passed over, and the rows they would have
/// left out came in.
pub fn parse_where(s: &str) -> std::result::Result<Expr, String> {
    let stmt = fennec_ql::parse_one(&format!("get t where {s}"))
        .map_err(|e| format!("--where could not be parsed: {e}"))?;
    let Statement::Select(mut sel) = stmt else {
        return Err("--where must be an expression".into());
    };
    let filter = sel.filter.take();
    let bare = Select {
        collection: "t".into(),
        ..Select::default()
    };
    if sel != bare {
        return Err("--where only takes a condition expression".into());
    }
    filter.ok_or_else(|| "--where is empty".to_string())
}

/// `field=type`
pub fn parse_cast(s: &str) -> std::result::Result<(String, DataType), String> {
    let (name, ty) = s
        .split_once('=')
        .ok_or_else(|| format!("--cast expects `field=type`, got `{s}`"))?;
    let ty = crate::map::parse_type(ty).ok_or_else(|| format!("unknown type: `{ty}`"))?;
    if name.is_empty() {
        return Err(format!("invalid --cast: `{s}`"));
    }
    Ok((name.to_string(), ty))
}

/// `owner,created desc@sorted` or `org,slug@unique`: an index over several
/// fields, read as `create index` reads its fields -- `None` for a field's
/// own (no comma before the `@`).
pub fn parse_composite(s: &str) -> Option<std::result::Result<Composite, String>> {
    let (names, spec) = s.split_once('@')?;
    if !names.contains(',') {
        return None;
    }
    Some(
        match fennec_ql::parse_one(&format!("create index on imported ({names}) @{spec}")) {
            Ok(Statement::CreateComposite { index, .. }) => Ok(index),
            Ok(_) => Err(format!("invalid --index: `{s}`")),
            Err(e) => Err(format!("--index `{s}`: {e}")),
        },
    )
}

/// `field@hash`, `field@sorted`, `field@geo` or `field@hnsw[(metric, m=.., ef_construction=.., ef_search=.., quant=..)]`
pub fn parse_index(s: &str) -> std::result::Result<(String, IndexKind), String> {
    let (name, spec) = s.split_once('@').ok_or_else(|| {
        format!("--index expects `field@hash`, `field@sorted` or `field@hnsw(...)`, got `{s}`")
    })?;
    if name.is_empty() {
        return Err(format!("invalid --index: `{s}`"));
    }
    // The index is read by FennecQL's own parser, as `--where` is: a copy of
    // it here had drifted -- no bounds on `m` and `ef`, no `ef` and `ef_c`,
    // a `quant` spelt one way, no `@text`.
    match fennec_ql::parse_one(&format!("create index on imported ({name}) @{spec}")) {
        Ok(Statement::CreateIndex { field, kind, .. }) => Ok((field, kind)),
        Ok(_) => Err(format!("invalid --index: `{s}`")),
        Err(e) => Err(format!("--index `{s}`: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennec_core::schema::{Metric, Quant, VectorIndexSpec};
    use fennec_core::value::VecPrec;

    #[test]
    fn vector_flag_parses() {
        assert_eq!(parse_vector("embed:384").unwrap(), ("embed".into(), 384));
        assert!(parse_vector("embed").is_err());
        assert!(parse_vector("embed:0").is_err());
        assert!(parse_vector("embed:x").is_err());
    }

    #[test]
    fn cast_flag_parses() {
        assert_eq!(parse_cast("a=int").unwrap(), ("a".into(), DataType::Int));
        assert_eq!(
            parse_cast("e=vector<8, f16>").unwrap(),
            ("e".into(), DataType::Vector(8, VecPrec::F16))
        );
        assert!(parse_cast("a=decimal").is_err());
        assert!(parse_cast("a").is_err());
    }

    #[test]
    fn index_flag_parses() {
        assert_eq!(parse_index("k@hash").unwrap().1, IndexKind::HASH);
        assert_eq!(parse_index("loc@geo").unwrap().1, IndexKind::Geo);

        let (name, IndexKind::Vector(v)) = parse_index("embed@hnsw").unwrap() else {
            panic!()
        };
        assert_eq!(name, "embed");
        assert_eq!(v, VectorIndexSpec::default().resolved());

        let (_, IndexKind::Vector(v)) =
            parse_index("embed@hnsw(l2, m=32, ef_construction=400, ef_search=64)").unwrap()
        else {
            panic!()
        };
        assert_eq!(v.metric, Metric::L2);
        assert_eq!(v.m, 32);
        assert_eq!(v.ef_construction, 400);
        assert_eq!(v.ef_search, 64);

        // Bit codes take a wider beam unless one is named, as in FennecQL.
        let (_, IndexKind::Vector(v)) = parse_index("embed@hnsw(cosine, quant=bit)").unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (v.quant, v.ef_search),
            (Quant::Bit, fennec_core::schema::BIT_EF_SEARCH)
        );
        let (_, IndexKind::Vector(v)) =
            parse_index("embed@hnsw(cosine, quant=int8, ef_search=64)").unwrap()
        else {
            panic!()
        };
        assert_eq!((v.quant, v.ef_search), (Quant::Int8, 64));
        assert!(parse_index("embed@hnsw(cosine, quant=pq)").is_err());
    }

    #[test]
    fn where_flag_parses_fennecql() {
        assert!(parse_where(r#"category = "book" and score >= 10"#).is_ok());
        assert!(parse_where("id > 100").is_ok());
        assert!(parse_where(r#"tags has "rust""#).is_ok());
        assert!(parse_where("title is not null").is_ok());
    }

    /// No extra clause may be smuggled into the wrapper; otherwise `--where`
    /// would silently change the rest of the query too.
    #[test]
    fn where_flag_refuses_extra_clauses() {
        assert!(parse_where("score > 1 limit 5").is_err());
        assert!(parse_where("score > 1 order score desc").is_err());
        assert!(parse_where("score > 1 near embed [1,2]").is_err());
        assert!(parse_where("tenant = 1 where score > 1").is_err());
        assert!(parse_where("").is_err());
        assert!(parse_where("this is not an expression )(").is_err());
        for clause in [
            "match title \"rust\"",
            "lookup orders on doc",
            "require 1",
            "facet owner",
            "offset 2",
            "count",
        ] {
            assert_eq!(
                parse_where(&format!("score > 1 {clause}")).unwrap_err(),
                "--where only takes a condition expression",
                "{clause}"
            );
        }
    }

    /// `--where` is given once: of two the last alone was taken, and rows
    /// the first left out were written.
    #[test]
    fn a_second_where_is_refused() {
        let mut o = Options::new("");
        assert_eq!(option(&mut o, "--where", "score > 1"), Some(Ok(())));
        let first = o.filter.clone();
        assert_eq!(
            option(&mut o, "--where", "owner = 'ann'"),
            Some(Err(
                "--where a second time: join the conditions with `and`".into()
            ))
        );
        assert_eq!(o.filter, first);
        let mut o = Options::new("");
        let both = "score > 1 and owner = 'ann'";
        assert_eq!(option(&mut o, "--where", both), Some(Ok(())));
    }

    #[test]
    fn bad_index_flags_are_refused() {
        assert!(parse_index("embed").is_err(), "@ is missing");
        assert!(parse_index("embed@btree").is_err());
        assert!(parse_index("embed@hnsw(distance)").is_err());
        assert!(parse_index("embed@hnsw(cosine, k=3)").is_err());
        assert!(parse_index("embed@hnsw(cosine").is_err());
        assert!(parse_index("@hash").is_err());
        let c = parse_composite("owner, created desc@sorted")
            .unwrap()
            .unwrap();
        assert_eq!(c.keys_text(), "owner, created desc");
        assert!(!c.unique);
        assert!(parse_composite("org,slug@unique").unwrap().unwrap().unique);
        assert!(parse_composite("org,slug@hash").unwrap().is_err());
        assert!(parse_composite("org@hash").is_none());
    }

    /// Every option of the list is one `option` reads, and nothing else is:
    /// the list is what the server's flags and both binaries' dumps are held
    /// to, so an arm it leaves out would be a flag no test sees.
    #[test]
    fn the_list_is_every_option_read() {
        for flag in OPTIONS {
            let mut o = Options::new("");
            assert!(option(&mut o, flag, "x").is_some(), "{flag}");
        }
        let mut o = Options::new("");
        for flag in [
            "--table",
            "--into",
            "--limit",
            "--follow",
            "--where-not",
            "where",
        ] {
            assert!(option(&mut o, flag, "x").is_none(), "{flag}");
        }
    }
}
