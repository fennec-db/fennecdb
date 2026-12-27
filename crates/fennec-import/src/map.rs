//! Derives a fennecdb schema from the source columns.
//!
//! The mapping lives in one place so `--dry-run` and the real load make the
//! same decision: what the plan says is what the load writes.

use crate::{Column, IdSource, Options};
use fennec_core::engine::kinds_held_over;
use fennec_core::error::{Error, Result};
use fennec_core::query::Expr;
use fennec_core::schema::{Field, IndexKind, Schema};
use fennec_core::value::{DataType, VecPrec};

/// When the `id` column is not a positive integer, the field is opened under
/// this name instead. `id` is reserved in fennecdb and cannot be declared in a
/// schema (`Schema::new`).
pub const RENAMED_ID: &str = "source_id";

/// What a source column maps to in the target.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A schema field; the name it carries is the target name (possibly renamed).
    Field(String),
    /// The document's `id`. Not a schema field.
    Id,
}

/// The derived load plan.
#[derive(Debug, Clone)]
pub struct Plan {
    pub schema: Schema,
    /// Targets in source column order; `targets[i]` corresponds to `columns[i]`.
    pub targets: Vec<Target>,
    /// Indexes to build once the load finishes.
    pub indexes: Vec<(String, IndexKind)>,
    /// `--where`, as each row is asked it: with how its texts compare said
    /// in it where a value is worked out of a `nocase` field
    /// (`Expr::ordered`), so that `coalesce(email, '') = 'ada@x.com'` keeps
    /// the rows a `get` finds by it.
    pub filter: Option<Expr>,
    pub warnings: Vec<String>,
}

impl Plan {
    /// Whether the source `id` column is used.
    pub fn uses_source_id(&self) -> bool {
        self.targets.contains(&Target::Id)
    }
}

/// A source's columns and its plan, the columns its rows do not carry
/// ([`Source::left_out`]) said among the plan's warnings, and in the refusal
/// of a flag that names one.
///
/// [`Source::left_out`]: crate::Source::left_out
pub fn plan_of(src: &mut dyn crate::Source, opts: &Options) -> Result<(Vec<Column>, Plan)> {
    let columns = src.columns()?;
    let left_out = src.left_out();
    let mut plan = planned(&columns, &left_out, opts)?;
    plan.warnings
        .extend(left_out.into_iter().map(|(_, said)| said));
    Ok((columns, plan))
}

/// Produces a plan from the column list. It writes nothing.
pub fn plan(columns: &[Column], opts: &Options) -> Result<Plan> {
    planned(columns, &[], opts)
}

fn planned(columns: &[Column], left_out: &[(String, String)], opts: &Options) -> Result<Plan> {
    if columns.is_empty() {
        return Err(Error::Query("the source table has no columns".into()));
    }
    // A name no row brings a value for: of a column left out it was said
    // that the source has none of the name, which it has.
    let at = |name: &str, flag: &str| {
        if let Some(at) = columns.iter().position(|c| c.name == name) {
            return Ok(at);
        }
        Err(match left_out.iter().find(|(n, _)| n == name) {
            Some((_, said)) => Error::Type(format!("{said}, so no {flag} can name it")),
            None => Error::NotFound(format!("the source has no `{name}` column ({flag})")),
        })
    };
    let mut warnings = Vec::new();
    let id_col = pick_id(columns, opts, &at, &mut warnings)?;
    typed_once(opts, id_col, &at)?;

    let mut fields: Vec<Field> = Vec::with_capacity(columns.len());
    let mut targets: Vec<Target> = Vec::with_capacity(columns.len());

    for (i, c) in columns.iter().enumerate() {
        if Some(i) == id_col {
            targets.push(Target::Id);
            continue;
        }
        let ty = resolve_type(c, opts, &mut warnings)?;
        let name = if c.name == "id" {
            warnings.push(format!(
                "the `id` column was not used as the document id, it went into the `{RENAMED_ID}` field"
            ));
            RENAMED_ID.to_string()
        } else {
            c.name.clone()
        };
        // A column its source compares without case keeps comparing so,
        // as long as it is still text: a `@unique` over it refuses what
        // the source's refused.
        let text = ty == DataType::Text;
        let mut f = Field::new(name.clone(), ty);
        if c.nocase && text {
            f = f.nocase();
        }
        fields.push(f);
        targets.push(Target::Field(name));
    }

    if fields.is_empty() {
        return Err(Error::Query(
            "no field is left in the target: every column was consumed as `id`".into(),
        ));
    }

    // The indexes are validated before the schema is built, so `--dry-run`
    // reports the error before writing; `CreateIndex` performs the same check again.
    for (field, kind) in &opts.indexes {
        let f = fields.iter().find(|f| &f.name == field).ok_or_else(|| {
            Error::NotFound(format!(
                "there is no `{field}` field, the index cannot be built"
            ))
        })?;
        if matches!(kind, IndexKind::Vector(_)) && !matches!(f.ty, DataType::Vector(..)) {
            return Err(Error::Type(format!(
                "field `{}` is {}, no vector index can be built -- `--vector {}:<N>` may be needed",
                field,
                f.ty.name(),
                field
            )));
        }
    }

    let schema = Schema::new(opts.into.clone(), fields)?;
    for c in &opts.composites {
        schema.check_composite(c)?;
    }
    // `--where "n < '5'"` over an int column left every row out, or none.
    if let Some(f) = &opts.filter {
        kinds_held_over(&schema, f)?;
    }
    let filter = opts.filter.clone();
    let filter = filter.map(|f| f.ordered(&schema, &[]).unwrap_or(f));
    Ok(Plan {
        schema,
        targets,
        indexes: opts.indexes.clone(),
        filter,
        warnings,
    })
}

/// Where the column a flag names is, or the refusal of one that is not
/// there.
type At<'a> = &'a dyn Fn(&str, &str) -> Result<usize>;

/// Which column becomes the document id.
fn pick_id(
    columns: &[Column],
    opts: &Options,
    at: At,
    warnings: &mut Vec<String>,
) -> Result<Option<usize>> {
    match &opts.id {
        IdSource::Generated => Ok(None),
        IdSource::Column(name) => {
            let i = at(name, "--id")?;
            if columns[i].ty != Some(DataType::Int) {
                return Err(Error::Type(format!(
                    "the `{name}` column is of type {}; a document id must be a positive integer",
                    columns[i].source_type
                )));
            }
            Ok(Some(i))
        }
        IdSource::Auto => {
            let Some(i) = columns.iter().position(|c| c.name == "id") else {
                return Ok(None);
            };
            if columns[i].ty == Some(DataType::Int) {
                Ok(Some(i))
            } else {
                // Rather than silently falling back to a fennecdb id, say what
                // happened: the source ids are not preserved, and on a rerun
                // this produces new documents instead of an upsert.
                warnings.push(format!(
                    "the `id` column is of type {}, it cannot be used as the document id; \
                     fennecdb will assign its own",
                    columns[i].source_type
                ));
                Ok(None)
            }
        }
    }
}

/// Holds each `--cast` and `--vector` to a column of the source that is a
/// field, given its type once. A name no column has was passed over, the
/// column meant keeping the type found for it; of two types for one column
/// the first was taken, a `--cast` over a `--vector`; and one for the
/// document id went unused, `--cast id=int` too, which asks for what the id
/// is.
fn typed_once(opts: &Options, id_col: Option<usize>, at: At) -> Result<()> {
    let casts = opts.casts.iter().map(|(name, _)| ("--cast", name));
    let vectors = opts.vectors.iter().map(|(name, _)| ("--vector", name));
    let mut typed = Vec::new();
    for (flag, name) in casts.chain(vectors) {
        let at = at(name, flag)?;
        if Some(at) == id_col {
            let or_none = match opts.follows {
                true => "",
                false => ", or give --id none to make it a field",
            };
            return Err(Error::Type(format!(
                "`{name}` is the document id, always an integer: leave its {flag} out{or_none}"
            )));
        }
        if typed.contains(&at) {
            return Err(Error::Type(format!("`{name}` is given a type twice")));
        }
        typed.push(at);
    }
    Ok(())
}

/// The target type of a column: `--cast` or `--vector`, or inference.
fn resolve_type(c: &Column, opts: &Options, warnings: &mut Vec<String>) -> Result<DataType> {
    if let Some((_, ty)) = opts.casts.iter().find(|(n, _)| *n == c.name) {
        return Ok(ty.clone());
    }

    if let Some((_, dim)) = opts.vectors.iter().find(|(n, _)| *n == c.name) {
        match &c.ty {
            // Bytes: an f32 little-endian array. List/vector: already numeric.
            None | Some(DataType::Bytes) | Some(DataType::List(_)) | Some(DataType::Vector(..)) => {
            }
            Some(other) => {
                return Err(Error::Type(format!(
                    "field `{}` is {}; `--vector` only applies to bytes, list or vector columns",
                    c.name,
                    other.name()
                )))
            }
        }
        return Ok(DataType::Vector(*dim, VecPrec::F32));
    }

    match &c.ty {
        Some(ty) => {
            if let Some(note) = &c.note {
                warnings.push(format!("{}: {note}", c.name));
            }
            Ok(ty.clone())
        }
        None => Err(Error::Type(format!(
            "column `{}` ({}) has no counterpart in fennecdb{}; pick a type with `--cast {}=<type>`",
            c.name,
            c.source_type,
            c.note
                .as_ref()
                .map(|n| format!(" -- {n}"))
                .unwrap_or_default(),
            c.name
        ))),
    }
}

/// Parses a `--cast` value: `int`, `float`, `text`, `bytes`, `bool`,
/// `timestamp`, `vector<N>`, `vector<N, f16>`, `[type]`.
pub fn parse_type(s: &str) -> Option<DataType> {
    let s = s.trim();
    if let Some(inner) = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return Some(DataType::List(Box::new(parse_type(inner)?)));
    }
    if let Some(args) = s.strip_prefix("vector<").and_then(|r| r.strip_suffix('>')) {
        let mut it = args.split(',');
        let dim: usize = it.next()?.trim().parse().ok()?;
        let prec = match it.next().map(|p| p.trim().to_ascii_lowercase()) {
            None => VecPrec::F32,
            Some(p) if p == "f16" => VecPrec::F16,
            Some(p) if p == "f32" => VecPrec::F32,
            Some(_) => return None,
        };
        if it.next().is_some() || dim == 0 {
            return None;
        }
        return Some(DataType::Vector(dim, prec));
    }
    if let Some(dim) = s.strip_prefix("sparse<").and_then(|r| r.strip_suffix('>')) {
        let dim: usize = dim.trim().parse().ok()?;
        if dim == 0 || dim > fennec_core::sparse::MAX_DIM {
            return None;
        }
        return Some(DataType::Sparse(dim));
    }
    Some(match s.to_ascii_lowercase().as_str() {
        "bool" => DataType::Bool,
        "int" => DataType::Int,
        "float" => DataType::Float,
        "text" => DataType::Text,
        "bytes" => DataType::Bytes,
        "timestamp" => DataType::Timestamp,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Vec<Column> {
        vec![
            Column::new("id", DataType::Int, "INTEGER"),
            Column::new("title", DataType::Text, "TEXT"),
            Column::new("embed", DataType::Bytes, "BLOB"),
        ]
    }

    #[test]
    fn integer_id_becomes_document_id() {
        let p = plan(&cols(), &Options::new("articles")).unwrap();
        assert_eq!(p.targets[0], Target::Id);
        assert!(p.uses_source_id());
        // `id` must not be a schema field: Schema::new rejects it.
        assert_eq!(p.schema.fields.len(), 2);
        assert!(p.schema.field("id").is_none());
    }

    /// A text `id` cannot be used as a schema field name (`Schema::new`
    /// rejects it), so it is renamed and the user is warned.
    #[test]
    fn non_integer_id_is_renamed_not_dropped() {
        let mut c = cols();
        c[0] = Column::new("id", DataType::Text, "TEXT");
        let p = plan(&c, &Options::new("m")).unwrap();
        assert_eq!(p.targets[0], Target::Field(RENAMED_ID.into()));
        assert!(p.schema.field(RENAMED_ID).is_some());
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
    }

    #[test]
    fn generated_id_ignores_source_column() {
        let mut o = Options::new("m");
        o.id = IdSource::Generated;
        let p = plan(&cols(), &o).unwrap();
        assert_eq!(p.targets[0], Target::Field(RENAMED_ID.into()));
        assert!(!p.uses_source_id());
    }

    #[test]
    fn vector_flag_turns_blob_into_vector() {
        let mut o = Options::new("m");
        o.vectors.push(("embed".into(), 8));
        let p = plan(&cols(), &o).unwrap();
        assert_eq!(
            p.schema.field("embed").unwrap().ty,
            DataType::Vector(8, VecPrec::F32)
        );
    }

    #[test]
    fn vector_flag_rejects_scalar_column() {
        let mut o = Options::new("m");
        o.vectors.push(("title".into(), 8));
        let e = plan(&cols(), &o).unwrap_err().to_string();
        assert!(e.contains("--vector"), "{e}");
    }

    /// An unsupported type must not vanish silently: `--cast` is required.
    #[test]
    fn unsupported_column_demands_cast() {
        let c = vec![Column::unsupported(
            "price",
            "numeric",
            "fennecdb has no decimal",
        )];
        let e = plan(&c, &Options::new("m")).unwrap_err().to_string();
        assert!(e.contains("--cast price="), "{e}");

        let mut o = Options::new("m");
        o.casts.push(("price".into(), DataType::Int));
        let p = plan(&c, &o).unwrap();
        assert_eq!(p.schema.field("price").unwrap().ty, DataType::Int);
    }

    /// `--cast` and `--vector` name a column of the source, each column
    /// once, and never the one the ids come from: passed over, a name
    /// misspelt left its column the type found for it; of two types the
    /// first was taken; and the document id stayed an integer unsaid.
    #[test]
    fn a_type_is_given_a_column_once() {
        let given = |flags: &[(&str, &str)], id: IdSource| {
            let mut o = Options::new("m");
            o.id = id;
            for (flag, value) in flags {
                crate::args::option(&mut o, flag, value).unwrap().unwrap();
            }
            plan(&cols(), &o)
                .map(|p| p.schema)
                .map_err(|e| e.to_string())
        };
        for (flags, says) in [
            (
                &[("--cast", "tilte=bytes")][..],
                "not found: the source has no `tilte` column (--cast)",
            ),
            (
                &[("--vector", "embd:8")],
                "not found: the source has no `embd` column (--vector)",
            ),
            (
                &[("--cast", "title=text"), ("--cast", "title=bytes")],
                "type error: `title` is given a type twice",
            ),
            (
                &[("--vector", "embed:8"), ("--vector", "embed:2")],
                "type error: `embed` is given a type twice",
            ),
            (
                &[("--vector", "embed:8"), ("--cast", "embed=bytes")],
                "type error: `embed` is given a type twice",
            ),
            (
                &[("--cast", "id=text")],
                "type error: `id` is the document id, always an integer: leave its --cast out, \
                 or give --id none to make it a field",
            ),
            (
                &[("--cast", "id=int")],
                "type error: `id` is the document id, always an integer: leave its --cast out, \
                 or give --id none to make it a field",
            ),
        ] {
            assert_eq!(given(flags, IdSource::Auto).unwrap_err(), says, "{flags:?}");
        }
        // A follower takes no `--id none`, so none is advised.
        let mut o = Options::new("m");
        o.follows = true;
        o.casts.push(("id".into(), DataType::Int));
        assert_eq!(
            plan(&cols(), &o).unwrap_err().to_string(),
            "type error: `id` is the document id, always an integer: leave its --cast out"
        );
        let both = [("--cast", "title=bytes"), ("--vector", "embed:8")];
        assert!(given(&both, IdSource::Auto).is_ok());
        let s = given(&[("--cast", "id=text")], IdSource::Generated).unwrap();
        assert_eq!(s.field(RENAMED_ID).unwrap().ty, DataType::Text);
    }

    #[test]
    fn cast_overrides_inferred_type() {
        let mut o = Options::new("m");
        o.casts.push(("title".into(), DataType::Bytes));
        let p = plan(&cols(), &o).unwrap();
        assert_eq!(p.schema.field("title").unwrap().ty, DataType::Bytes);
    }

    /// A `--cast` to a list of vectors is held to the dimension's range
    /// where the schema is made, as a field's own vector is, naming the
    /// field: taken, the import wrote a file its next open refused as
    /// damage (`Schema::decode` reads a list's dimension too).
    #[test]
    fn a_cast_to_a_list_of_vectors_past_the_range_is_refused() {
        let cast = |flag: &str| {
            let mut o = Options::new("m");
            o.casts.push(crate::args::parse_cast(flag).unwrap());
            plan(&cols(), &o).map(|_| ()).map_err(|e| e.to_string())
        };
        for (flag, n) in [
            ("title=vector<1000000001>", 1_000_000_001u64),
            ("title=[vector<1000000001>]", 1_000_000_001),
            ("title=[[vector<4294967297, f16>]]", 4_294_967_297),
        ] {
            let e = cast(flag).expect_err(flag);
            let says = format!("`title`: a vector's dimension is 1 to 1000000000, not {n}");
            assert!(e.contains(&says), "{flag}: {e}");
        }
        assert!(cast("title=[vector<1000000000>]").is_ok());
    }

    #[test]
    fn index_on_non_vector_field_fails_in_plan() {
        let mut o = Options::new("m");
        o.indexes
            .push(("title".into(), IndexKind::Vector(Default::default())));
        let e = plan(&cols(), &o).unwrap_err().to_string();
        assert!(e.contains("--vector title:<N>"), "{e}");
    }

    #[test]
    fn index_on_missing_field_fails_in_plan() {
        let mut o = Options::new("m");
        o.indexes.push(("nosuch".into(), IndexKind::HASH));
        assert!(plan(&cols(), &o).is_err());
    }

    #[test]
    fn lossy_mapping_surfaces_as_warning() {
        let c = vec![Column::new("t", DataType::Text, "uuid").note("uuid taken as text")];
        let p = plan(&c, &Options::new("m")).unwrap();
        assert_eq!(p.warnings, vec!["t: uuid taken as text"]);
    }

    /// A column compared without case is a `nocase` field while it stays
    /// text, and a plain one cast to another type.
    #[test]
    fn a_column_without_case_is_a_nocase_field() {
        let ci = [
            Column::new("e", DataType::Text, "citext").nocase(),
            Column::new("n", DataType::Text, "citext").nocase(),
        ];
        let mut opts = Options::new("m");
        opts.casts.push(("n".into(), DataType::Int));
        let p = plan(&ci, &opts).unwrap();
        assert!(p.schema.fields[0].nocase && !p.schema.fields[1].nocase);
    }

    #[test]
    fn type_parser_covers_every_fennecql_type() {
        assert_eq!(parse_type("int"), Some(DataType::Int));
        assert_eq!(parse_type("TEXT"), Some(DataType::Text));
        assert_eq!(parse_type("timestamp"), Some(DataType::Timestamp));
        assert_eq!(
            parse_type("vector<384>"),
            Some(DataType::Vector(384, VecPrec::F32))
        );
        assert_eq!(
            parse_type("vector<384, f16>"),
            Some(DataType::Vector(384, VecPrec::F16))
        );
        assert_eq!(
            parse_type("[text]"),
            Some(DataType::List(Box::new(DataType::Text)))
        );
        assert_eq!(parse_type("vector<0>"), None);
        assert_eq!(parse_type("vector<8, f8>"), None);
        assert_eq!(parse_type("decimal"), None);
    }
}
