//! A collection's schema: declared, checked, written and read back, and
//! read beside a document's bytes. What it reads off a file is counted with
//! no sum that can wrap: every one is bounded by a check before it, said
//! beside it, or checked (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use crate::case::CaseFold;
use crate::codec::*;
use crate::collate::{Collation, TextOrder};
use crate::error::{Error, Result};
use crate::value::{DataType, MAX_PATH_KEYS};

/// Vector similarity metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Cosine,
    L2,
    Dot,
}

impl Metric {
    pub fn parse(s: &str) -> Option<Metric> {
        match s.to_ascii_lowercase().as_str() {
            "cosine" | "cos" => Some(Metric::Cosine),
            "l2" | "euclidean" => Some(Metric::L2),
            "dot" | "ip" => Some(Metric::Dot),
            _ => None,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Metric::Cosine => "cosine",
            Metric::L2 => "l2",
            Metric::Dot => "dot",
        }
    }
    fn code(&self) -> u8 {
        match self {
            Metric::Cosine => 0,
            Metric::L2 => 1,
            Metric::Dot => 2,
        }
    }
    fn from_code(c: u8) -> Result<Metric> {
        Ok(match c {
            0 => Metric::Cosine,
            1 => Metric::L2,
            2 => Metric::Dot,
            _ => return Err(Error::Corrupt(format!("unknown metric {c}"))),
        })
    }
}

/// What a vector index holds of each vector (`quant=` in `@hnsw`). The
/// documents keep their vectors whole either way: a search over codes
/// orders the candidates it found again by the documents' own vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quant {
    /// The vector itself, at the field's precision.
    #[default]
    None,
    /// A byte a component, over a scale a vector: a quarter of `f32`.
    Int8,
    /// A bit a component and nine bytes a vector, about a thirtieth of
    /// `f32`: the signs of the unit vector's distance from the nearest of
    /// the centres the index learns, so cosine only.
    Bit,
}

impl Quant {
    pub fn parse(s: &str) -> Option<Quant> {
        match s.to_ascii_lowercase().as_str() {
            "none" => Some(Quant::None),
            "int8" | "i8" => Some(Quant::Int8),
            "bit" | "binary" => Some(Quant::Bit),
            _ => None,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Quant::None => "none",
            Quant::Int8 => "int8",
            Quant::Bit => "bit",
        }
    }
    pub fn code(&self) -> u8 {
        match self {
            Quant::None => 0,
            Quant::Int8 => 1,
            Quant::Bit => 2,
        }
    }
    pub fn from_code(c: u8) -> Option<Quant> {
        match c {
            0 => Some(Quant::None),
            1 => Some(Quant::Int8),
            2 => Some(Quant::Bit),
            _ => None,
        }
    }
}

/// `ef_search` for a `quant=bit` index that names none. A bit code bounds
/// nothing, so the whole beam is read, and it estimates less closely than
/// an int8 code: over a million clustered 768-dimension vectors a beam of
/// 100 held 97.9% of the true ten and one of 200 99.7%, where int8 codes
/// held 97.1% at 100 and full vectors 97.4%; spread in every dimension, 100
/// held 89.7% and 200 97.5%, full vectors 97.8% at 100 (`make
/// quant-bench`). It was 400 while the codes were the vectors' own signs,
/// which a beam of 400 held 98.4% of the million's ten with, in 2.16 ms
/// where 200 takes 0.66 now, the query cut to bit planes (`QUERY_BITS`).
pub const BIT_EF_SEARCH: usize = 200;

/// `ef_search` for every other index that names none. recall@10 measured at
/// 100 is 100%; at 64 it is 99%. ANN latency rises from 0.10 -> 0.13 ms,
/// which is still ~7x faster than the engines we compare against. The
/// accuracy is worth the trade.
pub const DEFAULT_EF_SEARCH: usize = 100;

/// The most links an HNSW node keeps on a layer above 0, `@hnsw(m=..)`:
/// layer 0 keeps twice as many, counted in a `u16` (the graph's `l0_len`
/// and its records), so past it a node's count of links was cut to its low
/// 16 bits.
pub const MAX_M: usize = 32_767;

/// The largest dimension a `vector<N>` or a `sparse<N>` declares:
/// pgvector's for `sparsevec` ([`crate::sparse::MAX_DIM`]), and a round
/// number whose `f32`s still fit the 4 GiB a document's location holds.
/// Within `u32`, so a dimension reads alike on every target: a wasm32 build
/// cut `vector<4294967297>` to `vector<1>`.
pub const MAX_DIM: usize = crate::sparse::MAX_DIM;

/// HNSW parameters. The defaults were picked targeting ~95% recall /
/// a few hundred microseconds on 1M-scale collections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VectorIndexSpec {
    pub metric: Metric,
    /// Number of connections per layer.
    pub m: usize,
    /// Candidate list width during construction.
    pub ef_construction: usize,
    /// Default candidate list width at query time. 0 -- what `Default`
    /// gives -- until a schema or an index takes the spec, which settles it
    /// by the codes ([`VectorIndexSpec::resolved`]).
    pub ef_search: usize,
    /// What the index holds of each vector.
    pub quant: Quant,
}

impl VectorIndexSpec {
    /// The spec with `ef_search` settled: one left at 0 takes the beam its
    /// codes want, [`BIT_EF_SEARCH`] over bit codes and
    /// [`DEFAULT_EF_SEARCH`] otherwise. Only the parser used to know the bit
    /// beam, so an index built through the Rust API with `quant: Bit`
    /// searched a beam of 100: 82.5% of the true ten over a million
    /// vectors, where 400 held 98.4%, over the signs bit codes were then.
    /// Settled wherever a spec comes in -- a schema, a `create index`, a
    /// graph -- the file holds the number.
    pub fn resolved(mut self) -> VectorIndexSpec {
        if self.ef_search == 0 {
            self.ef_search = match self.quant {
                Quant::Bit => BIT_EF_SEARCH,
                _ => DEFAULT_EF_SEARCH,
            };
        }
        self
    }

    /// `, quant=int8` for a quantized index and nothing for the rest: how
    /// the option is written back wherever the others are.
    pub fn quant_arg(&self) -> &'static str {
        match self.quant {
            Quant::None => "",
            Quant::Int8 => ", quant=int8",
            Quant::Bit => ", quant=bit",
        }
    }
}

impl Default for VectorIndexSpec {
    fn default() -> Self {
        VectorIndexSpec {
            metric: Metric::Cosine,
            m: 16,
            ef_construction: 200,
            // Settled by the codes when a schema or an index takes it.
            ef_search: 0,
            quant: Quant::None,
        }
    }
}

/// BM25 parameters.
///
/// Held in hundredths rather than as `f32` so the schema can stay `Eq`:
/// `Field` and `Schema` derive it, and `Database::load` compares decoded
/// schemas against live ones. Two tuning knobs are not worth taking that
/// away from every caller. The defaults are the pair BEIR standardised on,
/// and the numbers in `text.rs` were measured with them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TextIndexSpec {
    /// Term-frequency saturation, in hundredths. BEIR's k1 = 0.9 -> 90.
    pub k1_pct: u16,
    /// Length normalisation, in hundredths. BEIR's b = 0.4 -> 40.
    pub b_pct: u16,
    /// Longest word prefix also indexed as a term; 0 turns the whole thing
    /// off, which is the default.
    ///
    /// Word-boundary matching is a poor fit for a language that inflects by
    /// gluing suffixes on: `kitap`, `kitabı`, `kitapların` are three terms
    /// that share a stem the index never sees. Indexing each word's prefixes
    /// alongside it is a stemmer that needs no dictionary and no language
    /// setting.
    ///
    /// Measured on the Turkish WebFAQ retrieval set (144 846 documents,
    /// 10 000 queries) through the engine: `prefix=6` moves nDCG@10 from
    /// 0.4841 to 0.5547, +14.6%, and closes about two fifths of the distance
    /// to a 278M-parameter multilingual transformer (0.650) with no model at
    /// all. It is not free -- the index goes 58 MB -> 182 MB and a query
    /// 82 -> 485 us, both roughly the 3.4x more postings it indexes.
    ///
    /// Character n-grams were measured against it and lost on cost: 4-grams
    /// score about the same for 6.0x the postings, and 3..5-grams cost 15.6x
    /// to score slightly *less*. On English SciFact the whole option is worth
    /// +0.0137, which is why it is off unless asked for -- the corpus decides
    /// this trade, not the engine.
    pub prefix_max: u8,
    /// Shortest prefix indexed. Below 3 the terms stop discriminating.
    pub prefix_min: u8,
    /// Whether each character of a script written without spaces -- Han,
    /// kana, Hangul, Thai -- is indexed as well as each pair of them (`text`).
    ///
    /// Pairs find a word written in a longer run, and a query of one
    /// character finds only a run of one. On C-MTEB's EcomRetrieval, whose
    /// documents are product titles, characters as well move nDCG@10 0.439
    /// -> 0.528; on its CovidRetrieval, news, 0.868 -> 0.872, and on the
    /// Japanese JaGovFaqs 0.582 -> 0.576. For 1.6 to 1.9x the postings and a
    /// query 3 to 8x slower, so it is off unless asked for.
    pub chars: bool,
    /// Whether a word whose accents make it another word is indexed as
    /// written as well as by its fold (`@text(accents)`, `text::WRITTEN`):
    /// a query's word typed with accents reads that spelling, one typed
    /// without them every spelling.
    ///
    /// Every `@text` folds a Latin or Greek letter to its base letter, and
    /// a word typed with its accents finds every spelling too. On WebFAQ's
    /// Vietnamese, whose tones tell its syllables apart, that cost queries
    /// typed with them nDCG@10 0.6471 -> 0.6006; kept as written as well,
    /// 0.6453. On Turkish and French it scored within 0.0005 of the fold
    /// (0.4839 against 0.4835, 0.4942 against 0.4943), on Greek below it
    /// (0.5971 against 0.6002), for 16 to 76% more postings, so it is off
    /// unless asked for.
    pub accents: bool,
}

impl Default for TextIndexSpec {
    fn default() -> Self {
        TextIndexSpec {
            k1_pct: 90,
            b_pct: 40,
            prefix_max: 0,
            prefix_min: 3,
            chars: false,
            accents: false,
        }
    }
}

/// `accents` written only where it is set, so an index without it reads as
/// it did: the FennecQL corpus compares trees by this form
/// (`tools/fennecql_corpus.py`), as `Field`'s leaves out `beside`.
impl std::fmt::Debug for TextIndexSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("TextIndexSpec");
        d.field("k1_pct", &self.k1_pct)
            .field("b_pct", &self.b_pct)
            .field("prefix_max", &self.prefix_max)
            .field("prefix_min", &self.prefix_min)
            .field("chars", &self.chars);
        if self.accents {
            d.field("accents", &self.accents);
        }
        d.finish()
    }
}

impl TextIndexSpec {
    /// The settings as they act: `b`, a share, 1 at most, and a `prefix`
    /// under its `prefix_min`, which indexes no prefix, none. No text may
    /// write either now, and a file an older version wrote them in opens
    /// with what they do -- so its listing says it, and is a schema again
    /// ([`Self::args`]): a page's replica of a collection listed `b=4` was
    /// refused its own `create collection` at every start.
    pub fn resolved(mut self) -> TextIndexSpec {
        self.b_pct = self.b_pct.min(100);
        if self.prefix_max < self.prefix_min {
            let none = TextIndexSpec::default();
            (self.prefix_max, self.prefix_min) = (none.prefix_max, none.prefix_min);
        }
        self
    }

    pub fn k1(&self) -> f32 {
        self.k1_pct as f32 / 100.0
    }
    pub fn b(&self) -> f32 {
        self.b_pct as f32 / 100.0
    }
    /// The options as `@text(...)` spells them: what every listing of a
    /// schema and every statement generated from one prints, so that an
    /// index made again from it is the same index.
    pub fn args(&self) -> String {
        let mut out = String::from("k1=");
        crate::num::f32_into(&mut out, self.k1());
        out.push_str(", b=");
        crate::num::f32_into(&mut out, self.b());
        if self.prefix_max != 0 {
            out.push_str(&format!(", prefix={}", self.prefix_max));
            if self.prefix_min != 3 {
                out.push_str(&format!(", prefix_min={}", self.prefix_min));
            }
        }
        if self.chars {
            out.push_str(", chars");
        }
        if self.accents {
            out.push_str(", accents");
        }
        out
    }

    /// The prefix lengths to index, `None` when the option is off.
    pub fn prefixes(&self) -> Option<std::ops::RangeInclusive<usize>> {
        if self.prefix_max == 0 || self.prefix_max < self.prefix_min {
            return None;
        }
        Some(self.prefix_min as usize..=self.prefix_max as usize)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexKind {
    None,
    /// Hash index for equality lookups. `unique` (`@unique`) refuses a
    /// second document holding a value one already holds, `null` aside: an
    /// index that only finds documents could be told nothing new, so the
    /// write path asks the bucket it would file the value under
    /// (`Database::unique_clash`).
    Hash {
        unique: bool,
    },
    /// Approximate nearest neighbour index (HNSW).
    Vector(VectorIndexSpec),
    /// Inverted index with BM25 scoring, behind `match`.
    Text(TextIndexSpec),
    /// Ordered index: ranges, equality, and `order ... limit` walked in
    /// order (see [`crate::sorted`]). With a `ttl` (`@ttl(30m)`, a
    /// timestamp field's), a row is gone that long after its value: every
    /// read leaves it out at once, and a server's sweeper deletes it later
    /// a range of this index at a time -- which is why the expiry is an
    /// ordered index's and not a field's own: the sweep walks the rows
    /// past their time rather than scan for them.
    Sorted {
        /// Milliseconds a row lives past its value; `None` for `@sorted`.
        ttl: Option<u64>,
    },
    /// Inverted index over a sparse vector's dimensions, behind `near` on a
    /// `sparse<N>` field (see [`crate::sparse`]).
    Inverted,
    /// A point's index (`@geo`), behind `distance(loc, $1) <= r`,
    /// `within(loc, $1)` and `near` on a `geo` field (see [`crate::geo`]).
    Geo,
}

impl IndexKind {
    /// `@hash`.
    pub const HASH: IndexKind = IndexKind::Hash { unique: false };
    /// `@unique`.
    pub const UNIQUE: IndexKind = IndexKind::Hash { unique: true };
    /// `@sorted`.
    pub const SORTED: IndexKind = IndexKind::Sorted { ttl: None };

    /// How long a row lives past the field's value, in milliseconds
    /// (`@ttl`).
    pub fn ttl(&self) -> Option<u64> {
        match self {
            IndexKind::Sorted { ttl } => *ttl,
            _ => None,
        }
    }

    /// Whether it refuses a second document holding a value (`@unique`).
    pub fn is_unique(&self) -> bool {
        matches!(self, IndexKind::Hash { unique: true })
    }

    /// The kind with a vector index's `ef_search` settled
    /// ([`VectorIndexSpec::resolved`]), and a text index's settings
    /// ([`TextIndexSpec::resolved`]).
    pub fn resolved(&self) -> IndexKind {
        match self {
            IndexKind::Vector(spec) => IndexKind::Vector(spec.resolved()),
            // A schema built by hand, of which the browser module has none:
            // each of its own is a text's, which takes no such setting, or is
            // read off the bytes, settled there.
            #[cfg(not(target_arch = "wasm32"))]
            IndexKind::Text(spec) => IndexKind::Text(spec.resolved()),
            other => other.clone(),
        }
    }

    /// Whether this index can be built over `field`, of type `ty`: the one
    /// rule `create collection`, `create index` and `fennec import --index`
    /// all go through. `quant=bit` was refused with l2 and dot only where a
    /// collection was created, and a `create index` taking it silently
    /// answered `near` from candidates chosen by sign alone.
    pub fn check(&self, field: &str, ty: &DataType) -> Result<()> {
        // A path reads a value of no declared type: equality and order are
        // what it takes, and the text, vector and sparse indexes stay on
        // the fields that declare their type.
        if field.contains('.') && !matches!(self, IndexKind::Hash { .. } | IndexKind::Sorted { .. })
        {
            return Err(Error::Query(format!(
                "`{field}` is a path: it takes @hash, @unique or @sorted"
            )));
        }
        match self {
            IndexKind::Vector(spec) => {
                if !matches!(ty, DataType::Vector(..)) {
                    return Err(Error::Type(format!(
                        "field `{field}` is not vector<N>, no vector index can be built"
                    )));
                }
                if spec.quant == Quant::Bit && spec.metric != Metric::Cosine {
                    return Err(Error::Query(format!(
                        "`{field}`: quant=bit keeps the signs of unit vectors, so it needs \
                         the cosine metric, not {}",
                        spec.metric.name()
                    )));
                }
            }
            IndexKind::Text(_) if !matches!(ty, DataType::Text) => {
                return Err(Error::Type(format!(
                    "field `{field}` is not text, no full-text index can be built"
                )));
            }
            // An expiry reads the field as a time: a row of a field of any
            // other type would never know when it is gone. A path reads a
            // value of no declared type, and was refused above.
            IndexKind::Sorted { ttl: Some(ms) } if *ty != DataType::Timestamp || *ms == 0 => {
                return Err(Error::Type(format!(
                    "`{field}`: @ttl takes a timestamp field and a duration past zero"
                )));
            }
            IndexKind::Sorted { .. } if !crate::sorted::orderable(ty) => {
                return Err(Error::Type(format!(
                    "field `{field}` is not int, float, timestamp, text or json, no ordered \
                     index can be built"
                )));
            }
            IndexKind::Inverted if !matches!(ty, DataType::Sparse(_)) => {
                return Err(Error::Type(format!(
                    "field `{field}` is not sparse<N>, no inverted index can be built \
                     (a text field's is @text)"
                )));
            }
            IndexKind::Geo if *ty != DataType::Geo => {
                return Err(Error::Type(format!(
                    "field `{field}` is not geo, no @geo index can be built"
                )));
            }
            // A point's equality and order are its two numbers', which no
            // question about where it lies asks: its index is `@geo`.
            IndexKind::Hash { .. } if *ty == DataType::Geo => {
                return Err(Error::Type(format!("`{field}` is a point: it takes @geo")));
            }
            _ => {}
        }
        // What a statement and a declaration are held to as they are read,
        // held here where no parser read it -- SQL's `vector(n)` and its
        // arrays, `fennec import --cast`, a schema built in code -- by the
        // test a file's schema is read with ([`out_of_range`]), so no write
        // takes what an open then refuses: a dimension of either kind at any
        // depth of lists, whatever the index, and an `@hnsw`'s `m`. In the
        // browser module too, where the decoder holds the test already: its
        // own `m` test was 0.2 KB of the module, and so was not asked there.
        if let Some(why) = out_of_range(field, ty, self) {
            return Err(Error::Type(why));
        }
        // A beam a 32-bit reader of the file holds whole or refuses
        // (`codec::get_usize`), as every parser holds it already: built in
        // code past it on a 64-bit target, it was written, and a page
        // replicating the file refused its schema. A 32-bit `usize` -- the
        // browser module's -- holds no more.
        #[cfg(target_pointer_width = "64")]
        if let IndexKind::Vector(s) = self {
            for (what, n) in [
                ("ef_construction", s.ef_construction),
                ("ef_search", s.ef_search),
            ] {
                if n > u32::MAX as usize {
                    return Err(Error::Type(format!(
                        "`{field}`: @hnsw's `{what}` is at most 4294967295, not {n}"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: DataType,
    /// Its own index: the one it was declared with, or the one that is not
    /// `@text` of the two it keeps.
    pub index: IndexKind,
    /// The `@text` index a text field keeps beside a `@hash`, `@unique` or
    /// `@sorted` of its own (`email text @unique @text`): a word is a
    /// question none of those answers, and `=` and order are none a text
    /// index answers, so the two never answer one question twice. Every
    /// other second index is refused where it is declared
    /// ([`Field::add_index`]); `@text` alone is `index`. Read through
    /// [`Field::text_index`] wherever a text index is looked for.
    pub beside: Option<TextIndexSpec>,
    pub required: bool,
    /// `collate tr`: the order its text compares in, wherever it compares
    /// -- `order`, `<` and `>`, `min` and `max`, a `@sorted` index -- rather
    /// than the order of its bytes. Equality stays the bytes', since the
    /// collation tells every two different strings apart.
    pub collate: Option<Collation>,
    /// `nocase`: its text compares by its case fold wherever it compares
    /// -- `=` and `in`, every index's keys, `order`, `group`, `facet` --
    /// and is kept as written. A text field's alone ([`Schema::new`]).
    pub nocase: bool,
}

/// `beside` written only where it holds an index, so a field of one reads
/// as it did: the FennecQL corpus compares trees by this form
/// (`tools/fennecql_corpus.py`), and every field of every text changed.
impl std::fmt::Debug for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("Field");
        d.field("name", &self.name)
            .field("ty", &self.ty)
            .field("index", &self.index);
        if let Some(spec) = &self.beside {
            d.field("beside", spec);
        }
        d.field("required", &self.required)
            .field("collate", &self.collate)
            .field("nocase", &self.nocase)
            .finish()
    }
}

impl Field {
    pub fn new(name: impl Into<String>, ty: DataType) -> Field {
        Field {
            name: name.into(),
            ty,
            index: IndexKind::None,
            beside: None,
            required: false,
            collate: None,
            nocase: false,
        }
    }
    pub fn indexed(mut self, kind: IndexKind) -> Field {
        self.index = kind;
        self
    }

    /// Adds `kind` to the indexes it keeps, as a second annotation of
    /// `create collection` and a `create index` on it do: its own index
    /// where it has none, or `@text` beside a `@hash`, `@unique` or
    /// `@sorted` -- in whichever order the two come. Any other second
    /// index is refused here, where it is declared: kept as the last
    /// written, `email text @unique @text` was a text index alone, and took
    /// every duplicate the `@unique` was there to refuse.
    pub fn add_index(&mut self, kind: IndexKind) -> Result<()> {
        let beside = |k: &IndexKind| matches!(k, IndexKind::Hash { .. } | IndexKind::Sorted { .. });
        match (&self.index, kind, self.beside) {
            (IndexKind::None, kind, None) => self.index = kind,
            (own, IndexKind::Text(spec), None) if beside(own) => self.beside = Some(spec),
            (IndexKind::Text(spec), kind, None) if beside(&kind) => {
                self.beside = Some(*spec);
                self.index = kind;
            }
            _ => {
                return Err(Error::Query(format!(
                    "`{}` has two indexes it cannot keep together: a field keeps one, and a \
                     text field @text beside a @hash, @unique or @sorted",
                    self.name
                )))
            }
        }
        Ok(())
    }

    /// Its text index: its own, or the one beside it.
    pub fn text_index(&self) -> Option<TextIndexSpec> {
        match self.index {
            IndexKind::Text(spec) => Some(spec),
            _ => self.beside,
        }
    }

    /// The index that is not its text one, if it has one: `@unique` of
    /// `@unique @text`, `None` of `@text` alone.
    pub fn own_index(&self) -> &IndexKind {
        match (&self.index, self.beside) {
            (IndexKind::Text(_), None) => &IndexKind::None,
            (own, _) => own,
        }
    }
    pub fn required(mut self) -> Field {
        self.required = true;
        self
    }
    pub fn collated(mut self, c: Collation) -> Field {
        self.collate = Some(c);
        self
    }
    /// `nocase`.
    pub fn nocase(mut self) -> Field {
        self.nocase = true;
        self
    }

    /// The fold its text compares by: Turkish's in `collate tr`,
    /// Unicode's otherwise; `None` for a field that is not `nocase`.
    #[cfg(feature = "nocase")]
    pub fn case_fold(&self) -> Option<CaseFold> {
        self.nocase.then_some(match self.collate {
            Some(Collation::Turkish) => CaseFold::Turkish,
            _ => CaseFold::Unicode,
        })
    }

    /// None in a build without the `nocase` feature, which has no fold to
    /// give and refuses the statements over a `nocase` field's collection.
    #[cfg(not(feature = "nocase"))]
    pub fn case_fold(&self) -> Option<CaseFold> {
        None
    }

    /// How its text compares wherever it compares.
    pub fn text_order(&self) -> TextOrder {
        TextOrder {
            coll: self.collate,
            fold: self.case_fold(),
        }
    }
}

/// The most places a collection holds over its life: its fields and the
/// places of those dropped from it ([`Schema::dropped`]), which a compact
/// keeps. Each dropped place a field follows is a byte in every document
/// written since and a value every read of that field passes, so the
/// places a collection gathers are bounded: past them a `create
/// collection` and an `alter ... add field` are refused, saying to make the
/// collection again, which is rid of them. PostgreSQL's dropped columns
/// count toward its 1 600 alike; 4 096 is MySQL's columns, past SQLite's
/// 2 000 that `fennec import` copies a table of. A file holding more opens
/// as it is -- no read refuses what a write took -- and its collection
/// takes every alter but an add: a rename and a drop add no place.
pub const MAX_PLACES: usize = 4096;

/// The refusal of a primary's write or alter of `collection` made by other
/// places than the copy applying it holds ([`Schema::read_written`],
/// `keeps_places`): what a compact of 0.2.0 or before left, taking a
/// dropped field's places out of one side's documents. A server's follower
/// takes an image of its primary on it.
#[cold]
#[inline(never)]
pub(crate) fn places_moved(collection: &str) -> Error {
    Error::Corrupt(format!(
        "the primary's writes moved the fields of `{collection}`: a compact of 0.2.0 or before \
         took a dropped field's places out of the primary's documents or this copy's, and told \
         the other nothing; seed the copy again from its primary"
    ))
}

/// The most parts an index over several fields takes: past a handful, a key
/// is wider than the rows a prefix of it narrows to are worth.
pub const MAX_COMPOSITE_KEYS: usize = 8;

/// An index over several fields: `@sorted(owner, created desc)` in a
/// `create collection`, or `create index on posts (owner, created desc)
/// @sorted`. Its keys are compared part by part, each in its field's order
/// and collation, the way `order owner, created desc` puts two rows -- so
/// an equality on its first parts and a range or an `order` on the next one
/// is a run of its entries, and `limit` stops the walk at the page.
/// `unique` (`@unique(org, slug)`) refuses a second document holding the
/// same values in every part, a `null` in any part being no value, as a
/// `@unique` field's is.
///
/// A collection's, not a field's: a field keeps its one index of its own
/// beside the composites it is a part of, and the schema writes them after
/// its fields ([`Schema::encode`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composite {
    /// Each part: a field, or a path into a json field, and whether it
    /// descends.
    pub keys: Vec<(String, bool)>,
    pub unique: bool,
}

impl Composite {
    /// What it goes by among a collection's indexes -- the names `warm`
    /// takes and `unbuilt` lists: its fields joined by `+`, which no field
    /// name holds. Two composites over the same fields in the same order
    /// are one, whatever their directions.
    pub fn name(&self) -> String {
        let mut s = String::new();
        for (i, (k, _)) in self.keys.iter().enumerate() {
            if i > 0 {
                s.push('+');
            }
            s.push_str(k);
        }
        s
    }

    /// Its parts as `create index` writes them: `owner, created desc`.
    pub fn keys_text(&self) -> String {
        let mut s = String::new();
        for (i, (k, desc)) in self.keys.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(k);
            if *desc {
                s.push_str(" desc");
            }
        }
        s
    }

    /// Whether `field` -- a field, or a path into one -- is one of its
    /// parts, or the field a path part reads into.
    pub fn reads(&self, field: &str) -> bool {
        self.keys
            .iter()
            .any(|(k, _)| k == field || split_path(k).is_some_and(|(f, _)| f == field))
    }
}

/// Whether a field of type `ty` can be a part of an index over several
/// fields: what `@sorted` orders, and `bool`, whose two values an equality
/// prefix names -- `(done, created)` is a to-do list's every page.
pub fn composite_part(ty: &DataType) -> bool {
    *ty == DataType::Bool || crate::sorted::orderable(ty)
}

/// Refuses a field whose type nests past the levels a value read back may
/// ([`crate::codec::MAX_DEPTH`], `DataType::depth`): `Schema::new`'s test
/// and a create's ([`Schema::readable`]), one copy of its message.
fn nests_within(f: &Field) -> Result<()> {
    if f.ty.depth() > crate::codec::MAX_DEPTH {
        return Err(Error::Type(format!(
            "`{}`: a type nests at most {} levels, a list one and a point one",
            f.name,
            crate::codec::MAX_DEPTH
        )));
    }
    Ok(())
}

/// Refuses a second `@ttl` among `fields`: a row expires by one time, and
/// the sweep walks one index for it.
pub fn one_expiry<'a>(collection: &str, fields: impl Iterator<Item = &'a Field>) -> Result<()> {
    let mut ttl = fields.filter(|f| f.index.ttl().is_some());
    match (ttl.next(), ttl.next()) {
        (Some(a), Some(b)) => Err(Error::Query(format!(
            "`{collection}`'s rows expire by one field: `{}` and `{}` both have @ttl",
            a.name, b.name
        ))),
        _ => Ok(()),
    }
}

/// Refuses what `create index if not exists` would call indexed already
/// where the index there, `have`, does not keep the rule `want` is, or
/// answers other rows. A `@unique` refuses a value held twice and a `@ttl`
/// takes a row away at its time, and a setup script told they stood went on
/// over duplicates and rows that stayed; `near` finds other rows by another
/// metric, and `match` by other words. Any other kind answers the same rows,
/// and a tuning -- `m`, `quant`, `k1` -- says how well or how fast.
pub(crate) fn rule_kept(at: &str, have: &IndexKind, want: &IndexKind) -> Result<()> {
    let words = |s: &TextIndexSpec| (s.prefix_max, s.prefix_min, s.chars, s.accents);
    let kept = match (have, want) {
        (IndexKind::Vector(a), IndexKind::Vector(b)) => a.metric == b.metric,
        (IndexKind::Text(a), IndexKind::Text(b)) => words(a) == words(b),
        (a, IndexKind::Hash { unique: true } | IndexKind::Sorted { ttl: Some(_) }) => a == want,
        _ => true,
    };
    if kept {
        return Ok(());
    }
    let named = |k| crate::declared::index_text(k).unwrap_or_default();
    Err(Error::Exists(format!(
        "{at}: it holds {}, not the {} asked for",
        named(have),
        named(want)
    )))
}

/// A ttl as `@ttl(..)` spells it: in the largest of days, hours, minutes
/// and seconds -- or milliseconds -- it is a whole number of, so `ttl(30m)`
/// reads back as it was written and a schema printed parses as the one it
/// came from. Whole numbers only: a float written out brought the standard
/// library's float formatting into the browser module, 18.7 KB of it.
pub fn ttl_text(ms: u64) -> String {
    let units = [
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
    ];
    for (unit, n) in units {
        if ms.is_multiple_of(n) {
            // A unit's milliseconds, a constant above zero.
            #[allow(clippy::arithmetic_side_effects)]
            let count = ms / n;
            return format!("{count}{unit}");
        }
    }
    format!("{ms}ms")
}

/// Text, or a list of it -- which compares element by element: what a
/// collation orders.
pub fn collatable(t: &DataType) -> bool {
    match t {
        DataType::Text => true,
        DataType::List(t) => **t == DataType::Text,
        _ => false,
    }
}

/// A collection's schema as its collection holds it: natively an `Arc`, so
/// a write takes it for its statement by a count -- `put`, `set` and `del`
/// each copied it whole, its fields' names and all, 17% of a put's time in
/// a block of 1 000 -- and a block prepared beside the readers knows its
/// schema is the one it was prepared against: the preparation holds it, so
/// a change copies it ([`std::sync::Arc::make_mut`]) and the two are no
/// longer one. In the browser a plain value, as it was: its module the
/// same, with no preparation to hold one.
#[cfg(not(target_arch = "wasm32"))]
pub type SchemaCell = std::sync::Arc<Schema>;

/// [`SchemaCell`] in the browser: the schema itself, behind the calls an
/// `Arc` answers.
#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone)]
pub struct SchemaCell(Schema);

#[cfg(target_arch = "wasm32")]
impl SchemaCell {
    pub fn new(s: Schema) -> SchemaCell {
        SchemaCell(s)
    }

    pub fn make_mut(this: &mut SchemaCell) -> &mut Schema {
        &mut this.0
    }
}

#[cfg(target_arch = "wasm32")]
impl std::ops::Deref for SchemaCell {
    type Target = Schema;

    fn deref(&self) -> &Schema {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub name: String,
    /// The fields a document holds, in the order it holds them -- the
    /// positions every reader of a field passes the store.
    pub fields: Vec<Field>,
    /// The indexes on paths into `json` fields (`create index on docs
    /// (meta.lang) @hash`), each a field of type `json` named by its whole
    /// path, in the order of the fields they read into. Beside the fields
    /// rather than among them: a document holds no value for one, so a
    /// position in `fields` stays a place in the payload. The schema writes
    /// each with the field it reads into ([`Schema::encode`]).
    pub paths: Vec<Field>,
    /// Where a dropped field's value is in the documents written before
    /// its drop, ascending: a document is a run of values in field order,
    /// so `alter ... drop field` leaves the place, skipped on read and
    /// written as `null`, rather than rewrite every document under the
    /// write lock. Kept for the collection's life: `compact` makes each
    /// value there a `null` ([`reclaim`]) and renumbers nothing, since a
    /// copy applying its primary's writes reads them by the places it
    /// holds and no record tells it of a compact. Every field after one
    /// sits a place further in the documents than in `fields`
    /// ([`Schema::place`]).
    pub dropped: Vec<usize>,
    /// The indexes over several fields, in the order they were made.
    pub composites: Vec<Composite>,
}

/// A name read as a path: the field and the keys past it (`meta` and
/// `source.rank` of `meta.source.rank`), `None` for a plain field's name.
/// A field's name holds no dot ([`Schema::new`]), so the first one ends it.
/// A field a collection does not hold, refused: SQLite's `rowid` and
/// MongoDB's `_id`, which an agent reaches for, told the id is `id`.
#[inline(never)]
pub fn no_field(name: &str) -> Error {
    let hint = field_hint(name);
    Error::NotFound(format!("field `{name}`{hint}"))
}

/// What whoever wrote `name`, which is no field, may have meant.
pub(crate) fn field_hint(name: &str) -> &'static str {
    match name {
        "rowid" | "_id" | "oid" | "_rowid_" => ": a row's id is `id`",
        // `orders.total`: a `lookup` level's, named with its collection.
        _ if name.contains('.') => AFTER_LOOKUP,
        _ => "",
    }
}

/// What a field a `lookup` level does not hold is said with: agents put
/// the rows above's `where` after the `lookup`, where it reads the child.
pub const AFTER_LOOKUP: &str = ": the clauses after `lookup` are the looked-up collection's, and \
                                a filter of the rows above goes before it";

pub fn split_path(name: &str) -> Option<(&str, &str)> {
    name.split_once('.')
}

/// A payload as a write after its drops would have written it, into `out`:
/// the value at each of the `dropped` places (ascending) a `null` of one
/// byte, and the dropped places it ends with left out, as a write leaves
/// out those no field follows -- what `compact` reclaims of a dropped
/// field. Every other value is copied as its bytes stand, at the place it
/// stood: places are never renumbered, since a copy applying its
/// primary's writes reads them by the places it holds, and no record
/// tells it of a compact (docs/design/storage.md#dropped-places).
///
/// `false`, `out` left empty, where nothing would change -- each dropped
/// place a `null` already and none ending the payload -- and where the
/// payload cannot be read as far as its last dropped place: a value
/// nested past [`MAX_DEPTH`] or cut short. Copied as it is, such a
/// document is refused where it is read, in the same words, after the
/// compact as before it, and the compact is never refused for it.
pub fn reclaim(dropped: &[usize], buf: &[u8], out: &mut Vec<u8>) -> bool {
    out.clear();
    let Some(&last) = dropped.last() else {
        return false;
    };
    let (mut pos, mut at, mut gap) = (0usize, 0usize, 0usize);
    // Where the last value kept ends in `out`: the dropped places after it
    // end the payload, and go.
    let mut kept = 0;
    let mut changed = false;
    while at <= last && pos < buf.len() {
        let from = pos;
        if skip_value(buf, &mut pos).is_err() {
            out.clear();
            return false;
        }
        match dropped.get(gap) == Some(&at) {
            true => {
                // `gap` indexes `dropped`, and the skip moved `pos` on from
                // `from`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    gap += 1;
                    changed |= pos - from != 1 || buf[from] != TAG_NULL;
                }
                out.push(TAG_NULL);
            }
            false => {
                out.extend_from_slice(&buf[from..pos]);
                kept = out.len();
            }
        }
        // At most the last dropped place, below the schema's width.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at += 1;
        }
    }
    match pos < buf.len() {
        // Past the last dropped place every value is kept, copied whole
        // and never walked.
        true => out.extend_from_slice(&buf[pos..]),
        false if out.len() > kept => {
            out.truncate(kept);
            changed = true;
        }
        false => {}
    }
    if !changed {
        out.clear();
    }
    changed
}

/// Whether [`reclaim`] would change `buf`: a value other than a one-byte
/// `null` at a dropped place, or a dropped place ending it. Walked a value
/// at a time as far as its last dropped place, a `null` there passed by its
/// byte and nothing copied: every document a compact meets after the first
/// since an open is one the reclaim leaves as it is, and building its copy
/// to compare took a compact over 100 000 rows from 86 to 127 million
/// instructions. `false` where it cannot be read so far, which `reclaim`
/// copies as it is; `true` may still meet a value it cannot read past it,
/// which `reclaim` tells.
pub fn reclaims(dropped: &[usize], buf: &[u8]) -> bool {
    let Some(&last) = dropped.last() else {
        return false;
    };
    let (mut pos, mut at, mut gap) = (0usize, 0usize, 0usize);
    let mut ends_dropped = false;
    while at <= last && pos < buf.len() {
        match dropped.get(gap) == Some(&at) {
            true if buf[pos] == TAG_NULL => {
                // `gap` indexes `dropped`, and `pos` the byte just read.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    gap += 1;
                    pos += 1;
                }
                ends_dropped = true;
            }
            true => return true,
            false => {
                if skip_value(buf, &mut pos).is_err() {
                    return false;
                }
                ends_dropped = false;
            }
        }
        // At most the last dropped place, below the schema's width.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at += 1;
        }
    }
    ends_dropped && pos >= buf.len()
}

/// Where the field at `pos` is in a document, past the `dropped` places
/// before it (ascending): what the store and the schema both work out.
#[inline]
pub fn place(dropped: &[usize], pos: usize) -> usize {
    let mut at = pos;
    for &d in dropped {
        if d > at {
            break;
        }
        // A place of the schema's and a step each dropped one: at most its
        // width.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at += 1;
        }
    }
    at
}

impl Schema {
    /// A collection's schema as a `create` declares it: a name, which every
    /// route and policy finds it by, and no more fields than
    /// [`MAX_PLACES`], each checked as [`Schema::checked`] checks it. A file
    /// holding one with none opens: `decode` asks neither.
    pub fn new(name: impl Into<String>, fields: Vec<Field>) -> Result<Schema> {
        let name = name.into();
        if name.is_empty() {
            return Err(Error::Query("a collection has a name".into()));
        }
        Schema::checked(name, fields, true)
    }

    /// Each field's name, type, collation and index checked, no two of one
    /// name, and with `counted` no more of them than [`MAX_PLACES`]. The
    /// count is held where a collection is made -- a `create`, a declared
    /// schema, an import, through [`Schema::new`] -- and where an alter
    /// adds a field (`places_full`), never by an alter that adds no place:
    /// a rename of a collection holding more -- one 0.2.0 made, which had
    /// no bound -- was refused ("declares 4097 fields"). One copy of the
    /// checks, the count among them: the browser module's size.
    pub(crate) fn checked(name: String, mut fields: Vec<Field>, counted: bool) -> Result<Schema> {
        if counted && fields.len() > MAX_PLACES {
            return Err(Error::Query(format!(
                "`{name}` declares {} fields, and a collection holds {MAX_PLACES} at most",
                fields.len()
            )));
        }
        for f in &mut fields {
            f.index = f.index.resolved();
            #[cfg(not(target_arch = "wasm32"))]
            {
                f.beside = f.beside.map(TextIndexSpec::resolved);
            }
        }
        // The names met so far. Natively in a set: each against every one
        // before it was 5.4e8 comparisons for the 32 767 fields an import of
        // a SQLite table may declare, and 3.8e9 for the 87 376 one did before
        // the importer held a table to SQLite's own ceiling (G14 F2b). An
        // import of more than `MAX_PLACES` columns is refused by the count
        // above now, but a collection a release made of them, with no bound,
        // takes its alters here uncounted. The browser module keeps the list
        // it had: it reads no SQLite file, its schemas are its page's or its
        // server's, and the set's table was 1 568 bytes of it.
        #[cfg(not(target_arch = "wasm32"))]
        let mut seen = std::collections::HashSet::with_capacity(fields.len());
        #[cfg(target_arch = "wasm32")]
        let mut seen = Vec::new();
        for f in &fields {
            if f.name == "id" {
                return Err(Error::Query(
                    "`id` is a reserved field, it cannot be declared in a schema".into(),
                ));
            }
            // A dot is where a path starts (`meta.lang`): a field named
            // with one could not be told from a path into another.
            if f.name.contains('.') || f.name.is_empty() {
                return Err(Error::Query(format!(
                    "`{}` cannot name a field: a name holds no dot, which starts a path",
                    f.name
                )));
            }
            // At any depth: `[[json]]` is as much a json field holding a
            // list, and its values would nest past what a value read back
            // may (`codec::MAX_DEPTH`) -- written, then refused as damage.
            if matches!(f.ty, DataType::List(_)) && *f.ty.innermost() == DataType::Json {
                return Err(Error::Type(format!(
                    "`{}`: a list of json is a json field holding a list",
                    f.name
                )));
            }
            nests_within(f)?;
            #[cfg(not(target_arch = "wasm32"))]
            let again = !seen.insert(f.name.as_str());
            #[cfg(target_arch = "wasm32")]
            let again = seen.contains(&f.name);
            if again {
                let twice = format!("duplicate field `{}`", f.name);
                // A `create` that names a field twice is no statement, as
                // the parser says of `(id int, id int)`: nothing is there
                // yet. The field an alter adds again is.
                return Err(match counted {
                    true => Error::Query(twice),
                    false => Error::Exists(twice),
                });
            }
            if let Some(c) = f.collate.filter(|_| !collatable(&f.ty)) {
                return Err(Error::Query(format!(
                    "`collate {}` orders text; `{}` is {}",
                    c.name(),
                    f.name,
                    f.ty.name()
                )));
            }
            // A text's alone: a list's elements are met by `has`, each
            // index's per element and a facet's a value at a time, places
            // a fold would have to reach one by one for no key anyone asked
            // for -- `email`, `handle`, `slug` are one text each.
            if f.nocase && f.ty != DataType::Text {
                return Err(Error::Query(format!(
                    "`nocase` compares a text by its case fold; `{}` is {}",
                    f.name,
                    f.ty.name()
                )));
            }
            f.index.check(&f.name, &f.ty)?;
            // The text index beside its own, which `Field::add_index` let
            // stand there, on a text field alone.
            if let Some(spec) = f.beside {
                IndexKind::Text(spec).check(&f.name, &f.ty)?;
            }
            #[cfg(target_arch = "wasm32")]
            seen.push(f.name.clone());
        }
        one_expiry(&name, fields.iter())?;
        Ok(Schema {
            name,
            fields,
            paths: Vec::new(),
            dropped: Vec::new(),
            composites: Vec::new(),
        })
    }

    /// Holds each field to what an open or a read of the file refuses: a
    /// type nesting past what a value read back may ([`nests_within`]), and
    /// its index's rule ([`IndexKind::check`]) -- a number past its range
    /// (`out_of_range`, the test the open reads a schema with) and,
    /// natively, a beam a 32-bit reader refuses. What `Schema::new` asks of
    /// every field, asked again by a create of whatever schema it is handed
    /// (`Database::create_collection`), the one place every collection is
    /// made. A schema's fields are public, so one built in code past
    /// `Schema::new` was written as handed -- 64 lists around a point, a
    /// `vector<0>` -- and the file refused at its next open. So are its
    /// indexes over several fields, each held to [`Self::check_composite`]
    /// -- whose 2 to 8 parts `Schema::decode` holds a file's to -- its
    /// answer that one over the same fields is there aside: that is the
    /// index itself.
    pub(crate) fn readable(&self) -> Result<()> {
        for f in &self.fields {
            nests_within(f)?;
            f.index.check(&f.name, &f.ty)?;
        }
        for c in &self.composites {
            self.check_composite(c)?;
        }
        Ok(())
    }

    /// The type of what a composite's part `key` reads: a field's, or
    /// `json` for a path into one. Refused where there is no such field or
    /// path.
    pub fn part_type(&self, key: &str) -> Result<DataType> {
        if self.path_of(key)?.is_some() {
            return Ok(DataType::Json);
        }
        self.field(key)
            .map(|f| f.ty.clone())
            .ok_or_else(|| Error::NotFound(format!("field `{key}` in `{}`", self.name)))
    }

    /// The checks an index over several fields meets -- each part a field
    /// or a path there is, of a type with an order, named once, two parts
    /// at least -- and the composite over the same fields already there,
    /// if one is.
    pub fn check_composite(&self, c: &Composite) -> Result<Option<&Composite>> {
        let n = c.keys.len();
        if n < 2 {
            return Err(Error::Query(
                "an index of one field is that field's own: `@sorted`, which walks both ways, \
                 or `@unique`"
                    .into(),
            ));
        }
        if n > MAX_COMPOSITE_KEYS {
            return Err(Error::Query(format!(
                "an index takes at most {MAX_COMPOSITE_KEYS} fields, not {n}"
            )));
        }
        for (i, (k, _)) in c.keys.iter().enumerate() {
            if c.keys[..i].iter().any(|(o, _)| o == k) {
                return Err(Error::Query(format!("`{k}` is named twice in one index")));
            }
            let ty = self.part_type(k)?;
            if !composite_part(&ty) {
                return Err(Error::Type(format!(
                    "`{k}` is {}: an index over several fields orders bool, int, float, \
                     timestamp, text and json",
                    ty.name()
                )));
            }
        }
        Ok(self
            .composites
            .iter()
            .find(|o| o.keys.len() == n && o.keys.iter().zip(&c.keys).all(|(a, b)| a.0 == b.0)))
    }

    /// Adds an index over several fields, refused where [`Self::check_composite`]
    /// refuses it or one over the same fields is there.
    pub fn add_composite(&mut self, c: Composite) -> Result<()> {
        if self.check_composite(&c)?.is_some() {
            return Err(Error::Exists(format!(
                "an index on `{}` ({})",
                self.name,
                c.keys_text()
            )));
        }
        self.composites.push(c);
        Ok(())
    }

    /// Whether a write is asked for a value another document holds: a
    /// `@unique` field, path or composite.
    /// Refuses `on`, SQL's conflict target, unless it is the one unique
    /// key an upsert into this collection can find a row by: a `@unique`
    /// field's, an index's over several fields (in any order), or `id`
    /// where there is no other. An upsert is held by any of them, so with
    /// a second the target and it would part -- SQL refuses a clash on a
    /// key the target does not name. `names_id`: a document names an
    /// `id`, which is then a key too.
    pub fn arbiter(&self, on: &[String], names_id: bool) -> Result<()> {
        let mut keys: Vec<Vec<&str>> = Vec::new();
        for f in self.fields.iter().chain(&self.paths) {
            if f.index.is_unique() {
                keys.push(vec![&f.name]);
            }
        }
        for c in self.composites.iter().filter(|c| c.unique) {
            keys.push(c.keys.iter().map(|(k, _)| k.as_str()).collect());
        }
        if names_id || keys.is_empty() {
            keys.push(vec!["id"]);
        }
        let named = |k: &Vec<&str>| k.len() == on.len() && on.iter().all(|o| k.contains(&&**o));
        if keys.len() == 1 && named(&keys[0]) {
            return Ok(());
        }
        let mut held = String::new();
        for k in &keys {
            held.push_str(if held.is_empty() { "(" } else { ", (" });
            for (i, f) in k.iter().enumerate() {
                held.push_str(if i > 0 { ", " } else { "" });
                held.push_str(f);
            }
            held.push(')');
        }
        Err(Error::Query(format!(
            "`on conflict` names the one unique key a row of `{}` is found by, and its rows \
             are found by {held}: name it, or none to be held by any",
            self.name
        )))
    }

    pub fn has_unique(&self) -> bool {
        self.fields
            .iter()
            .chain(&self.paths)
            .any(|f| f.index.is_unique())
            || self.composites.iter().any(|c| c.unique)
    }

    /// The field a path reads into, by its position, and the keys past it:
    /// `None` for a name with no dot. Refused where the field is not there
    /// or not `json`, where a key is empty, and past [`MAX_PATH_KEYS`] keys,
    /// which no value nests deep enough to answer.
    pub fn path_of<'a>(&self, name: &'a str) -> Result<Option<(usize, &'a str)>> {
        let Some((field, keys)) = split_path(name) else {
            return Ok(None);
        };
        // `users.email`: SQL's column named with its table, which reads
        // into a json field here.
        let pos = self.field_pos(field).ok_or_else(|| {
            Error::NotFound(format!(
                "field `{field}`: `{name}` reads into a json field, and a field is named bare"
            ))
        })?;
        if self.fields[pos].ty != DataType::Json {
            return Err(Error::Type(format!(
                "`{name}` is a path, and `{field}` is {}: a path reads into a json field",
                self.fields[pos].ty.name()
            )));
        }
        let mut n = 0;
        for k in keys.split('.') {
            if k.is_empty() {
                return Err(Error::Query(format!("`{name}`: a path's keys are names")));
            }
            // The path's keys, at most its length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                n += 1;
            }
        }
        if n > MAX_PATH_KEYS {
            return Err(Error::Query(format!(
                "`{name}`: a path names at most {MAX_PATH_KEYS} keys past its field"
            )));
        }
        Ok(Some((pos, keys)))
    }

    /// The index on a path, by the path's whole name.
    pub fn path(&self, name: &str) -> Option<&Field> {
        self.paths.iter().find(|f| f.name == name)
    }

    /// A field, or an index on a path, by name: what carries an index of
    /// that name.
    pub fn indexed(&self, name: &str) -> Option<&Field> {
        match split_path(name) {
            None => self.field(name),
            Some(_) => self.path(name),
        }
    }

    /// Puts an index on a path among the others, after those of the fields
    /// before its own and of its own: the order [`Schema::decode`] gives
    /// them back in, which keeps a schema read from the file equal to the
    /// one written.
    pub fn add_path(&mut self, f: Field) {
        let field = |n: &str| split_path(n).and_then(|(h, _)| self.field_pos(h));
        let mine = field(&f.name);
        let at = self
            .paths
            .iter()
            .position(|p| field(&p.name) > mine)
            .unwrap_or(self.paths.len());
        self.paths.insert(at, f);
    }

    /// Where the field at `pos` of [`Self::fields`] is in a document: past
    /// every dropped place before it.
    pub fn place(&self, pos: usize) -> usize {
        place(&self.dropped, pos)
    }

    /// The places a document holds: its fields and the dropped ones.
    // Two `Vec`s' lengths, each at most `isize::MAX`: the sum never wraps.
    #[allow(clippy::arithmetic_side_effects)]
    pub fn width(&self) -> usize {
        self.fields.len() + self.dropped.len()
    }

    /// The values of a document's payload as its fields', a dropped place
    /// passed over and a field the payload ends before -- one added after
    /// it was written -- `null`.
    pub fn read_doc(&self, id: crate::value::DocId, buf: &[u8]) -> Result<crate::value::Document> {
        let mut fields = Vec::with_capacity(self.fields.len());
        let (mut pos, mut at) = (0, 0);
        for (i, f) in self.fields.iter().enumerate() {
            let want = self.place(i);
            // Only dropped places are passed here, each field read in
            // turn: a `null` by its byte, as a write or a compact leaves
            // one (`skip_passing`). No other collection's read enters it.
            while at < want {
                skip_passing(buf, &mut pos)?;
                // Below `want`, a place of the schema's.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    at += 1;
                }
            }
            let v = match pos < buf.len() {
                true => decode_value(buf, &mut pos)?,
                false => crate::value::Value::Null,
            };
            // A place of the schema's: at most its width.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
            fields.push((f.name.clone(), v));
        }
        Ok(crate::value::Document { id, fields })
    }

    /// [`Self::read_doc`] of a payload a write made under this schema --
    /// a primary's, which a copy applies -- refused unless it holds a value
    /// at every place up to its last field and none past it, as every
    /// write of every release since dropped places came (0.1.7) encodes
    /// one ([`crate::store::Store::encode_doc`]). One that does not was
    /// written by other places than the copy holds: a compact of 0.2.0 or
    /// before took a dropped field's out of one side's documents and told
    /// the other nothing, and read on, every field after the place would
    /// be the next one's value. Only a document stored before an `add
    /// field` ends early, and no write sends one. A loop of its own rather
    /// than `read_doc` telling it where the payload ended: that was 9
    /// instructions more on every document every read decodes.
    pub fn read_written(
        &self,
        id: crate::value::DocId,
        buf: &[u8],
    ) -> Result<crate::value::Document> {
        let mut fields = Vec::with_capacity(self.fields.len());
        let (mut pos, mut at) = (0, 0);
        for (i, f) in self.fields.iter().enumerate() {
            let want = self.place(i);
            while at < want {
                skip_passing(buf, &mut pos)?;
                // Below `want`, a place of the schema's.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    at += 1;
                }
            }
            if pos >= buf.len() {
                return Err(places_moved(&self.name));
            }
            let v = decode_value(buf, &mut pos)?;
            // A place of the schema's: at most its width.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
            fields.push((f.name.clone(), v));
        }
        match pos == buf.len() {
            true => Ok(crate::value::Document { id, fields }),
            false => Err(places_moved(&self.name)),
        }
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn field_pos(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// Whether a field's texts compare by an order of their own, a case
    /// fold's or a collation's ([`Field::text_order`]), rather than by their
    /// bytes. None does in a build that compares by neither, which refuses
    /// the statements over a collection declaring one.
    pub fn orders_texts(&self) -> bool {
        cfg!(any(feature = "nocase", feature = "collate"))
            && self.fields.iter().any(|f| f.nocase || f.collate.is_some())
    }

    /// Fields carrying a full-text index.
    pub fn text_fields(&self) -> Vec<(usize, &Field, TextIndexSpec)> {
        self.fields
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.text_index().map(|spec| (i, f, spec)))
            .collect()
    }

    /// Fields carrying a vector index (name, dimension, spec).
    pub fn vector_fields(&self) -> Vec<(usize, &Field, VectorIndexSpec)> {
        self.fields
            .iter()
            .enumerate()
            .filter_map(|(i, f)| match &f.index {
                IndexKind::Vector(spec) => Some((i, f, *spec)),
                _ => None,
            })
            .collect()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        encode_str(&mut out, &self.name);
        // The composites' place, after the schema's own: below what memory
        // holds, plus one.
        #[allow(clippy::arithmetic_side_effects)]
        let places = self.width() + !self.composites.is_empty() as usize;
        put_uvarint(&mut out, places as u64);
        let mut fields = self.fields.iter();
        for at in 0..self.width() {
            // A dropped place where it stands, nameless, behind a type tag
            // of its own: a version that knows no drop refuses the file
            // rather than read every field after it one place early.
            if self.dropped.contains(&at) {
                encode_str(&mut out, "");
                out.push(TAG_DROPPED);
                continue;
            }
            let Some(f) = fields.next() else { break };
            encode_str(&mut out, &f.name);
            if let Some(c) = f.collate {
                out.push(TAG_COLLATED);
                out.push(c.code());
            }
            if f.nocase {
                out.push(TAG_NOCASE);
            }
            if let Some(spec) = f.beside {
                out.push(TAG_BESIDE);
                encode_index(&mut out, &IndexKind::Text(spec));
            }
            encode_type(&mut out, &f.ty);
            out.push(f.required as u8);
            encode_index(&mut out, &f.index);
            // The indexes on paths into a json field go with it, each its
            // keys and its kind. Inside the field rather than after the
            // fields: a version that knows no json refuses the field's type
            // before it reaches them, and none can read them as something
            // else.
            if f.ty == DataType::Json {
                let mine: Vec<&Field> = self
                    .paths
                    .iter()
                    .filter(|p| split_path(&p.name).is_some_and(|(h, _)| h == f.name))
                    .collect();
                put_uvarint(&mut out, mine.len() as u64);
                for p in mine {
                    let keys = split_path(&p.name).map_or("", |(_, k)| k);
                    encode_str(&mut out, keys);
                    encode_index(&mut out, &p.index);
                }
            }
        }
        // The indexes over several fields, as one place more past the last,
        // nameless, behind a type tag of its own, as a dropped place is: a
        // version that knows none refuses the file rather than open it
        // without them and take a duplicate a unique one would refuse.
        if !self.composites.is_empty() {
            encode_str(&mut out, "");
            out.push(TAG_COMPOSITES);
            put_uvarint(&mut out, self.composites.len() as u64);
            for c in &self.composites {
                out.push(c.unique as u8);
                put_uvarint(&mut out, c.keys.len() as u64);
                for (k, desc) in &c.keys {
                    encode_str(&mut out, k);
                    out.push(*desc as u8);
                }
            }
        }
        out
    }

    pub fn decode(buf: &[u8], pos: &mut usize) -> Result<Schema> {
        let name = decode_str(buf, pos)?;
        let n = len_at!(buf, pos);
        let mut fields = Vec::with_capacity(n.min(buf.len()));
        let mut paths = Vec::new();
        let mut dropped = Vec::new();
        let mut composites = Vec::new();
        for at in 0..n {
            let fname = decode_str(buf, pos)?;
            if buf.get(*pos) == Some(&TAG_DROPPED) {
                // Past the byte `get` found: at most the slice's length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    *pos += 1;
                }
                dropped.push(at);
                continue;
            }
            // Nameless, as it is written: a field's type is never this tag.
            if fname.is_empty() && buf.get(*pos) == Some(&TAG_COMPOSITES) {
                // Past the byte `get` found: at most the slice's length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    *pos += 1;
                }
                let ended = || Error::Corrupt("schema ended early".into());
                for _ in 0..get_uvarint(buf, pos)? {
                    let unique = *buf.get(*pos).ok_or_else(ended)? != 0;
                    // Past the byte `get` found: at most the slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        *pos += 1;
                    }
                    let parts = len_at!(buf, pos);
                    // As many as `check_composite` lets a `create` make: one
                    // of none was taken, and the plan of the first `get`
                    // over its collection read its first part (the fuzzer's
                    // `image` target found it).
                    if !(2..=MAX_COMPOSITE_KEYS).contains(&parts) {
                        return Err(Error::Corrupt(format!(
                            "an index over several fields holds 2 to {MAX_COMPOSITE_KEYS} of them, \
                             not {parts}"
                        )));
                    }
                    let mut keys = Vec::with_capacity(parts);
                    for _ in 0..parts {
                        let k = decode_str(buf, pos)?;
                        let desc = *buf.get(*pos).ok_or_else(ended)? != 0;
                        // Past the byte `get` found: at most the slice's length.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            *pos += 1;
                        }
                        keys.push((k, desc));
                    }
                    composites.push(Composite { keys, unique });
                }
                continue;
            }
            let collate = match buf.get(*pos) {
                Some(&TAG_COLLATED) => {
                    // The byte after the tag `get` found: at most the
                    // slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    let c = *buf
                        .get(*pos + 1)
                        .ok_or_else(|| Error::Corrupt("schema ended early".into()))?;
                    // Past the two bytes `get` found: at most the slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        *pos += 2;
                    }
                    Some(
                        Collation::from_code(c)
                            .ok_or_else(|| Error::Corrupt(format!("unknown collation {c}")))?,
                    )
                }
                _ => None,
            };
            let nocase = buf.get(*pos) == Some(&TAG_NOCASE);
            // Past the tag where `get` found it: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *pos += nocase as usize;
            }
            let beside = match buf.get(*pos) {
                Some(&TAG_BESIDE) => {
                    // Past the byte `get` found: at most the slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        *pos += 1;
                    }
                    match decode_index(buf, pos)? {
                        IndexKind::Text(spec) => Some(spec),
                        _ => return Err(Error::Corrupt("an index beside a field's own".into())),
                    }
                }
                _ => None,
            };
            let ty = decode_type(buf, pos)?;
            let required = *buf
                .get(*pos)
                .ok_or_else(|| Error::Corrupt("schema ended early".into()))?
                != 0;
            // Past the byte `get` found: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *pos += 1;
            }
            let index = decode_index(buf, pos)?;
            if let Some(why) = out_of_range(&fname, &ty, &index) {
                return Err(Error::Corrupt(why));
            }
            if ty == DataType::Json {
                let n = len_at!(buf, pos);
                for _ in 0..n {
                    let keys = decode_str(buf, pos)?;
                    let index = decode_index(buf, pos)?;
                    paths
                        .push(Field::new(format!("{fname}.{keys}"), DataType::Json).indexed(index));
                }
            }
            fields.push(Field {
                name: fname,
                ty,
                index,
                beside,
                required,
                collate,
                nocase,
            });
        }
        Ok(Schema {
            name,
            fields,
            paths,
            dropped,
            composites,
        })
    }
}

/// Where a field's numbers pass the ranges the language reads them in
/// (`Parser::int_in`), as the refusal says it -- "`e`: a vector's
/// dimension is 1 to 1000000000, not 0" -- or `None` within them: a
/// vector's dimension, of either kind and at any depth of lists, 1 to
/// [`MAX_DIM`], and an `@hnsw`'s `m` 2 to [`MAX_M`]. The one test a schema
/// meets where it is made ([`IndexKind::check`], an `Error::Type`) and
/// where it is read off the bytes -- a file's, a primary's record a replica
/// applies -- ([`Schema::decode`], an `Error::Corrupt`), so an open takes
/// whatever a write took. With a test each, the check held a field's own
/// vector alone: SQL's `vector(1000000001)[]` and `Schema::new`'s
/// `[vector<0>]` were taken and written, and the file was refused as damage
/// at its next open, by every replica and every page replicating it.
///
/// Off the bytes, past the ranges the record is damage or a file made to
/// hurt: read as written, a 77-byte file declaring `m` = 2^40 had the
/// open's index ask for 2m links a node, and the process was killed; a
/// `vector<N>` past `MAX_DIM` reserved N floats for each vector the open
/// read. In the browser module too, whose page replica applies its server's
/// schema records. One message, as `int_in` writes one, its ranges written
/// out: formatted, the bounds were two numbers more, and a literal's `i32`
/// brought `i32`'s formatting into the module, 307 bytes.
#[inline(never)]
fn out_of_range(field: &str, ty: &DataType, index: &IndexKind) -> Option<String> {
    const _: () = assert!(
        MAX_DIM == 1_000_000_000 && MAX_M == 32_767,
        "the refusals' texts name the ranges"
    );
    // A list is the one type holding another, so a dimension at any depth
    // is its innermost's.
    let dim = match ty.innermost() {
        DataType::Vector(d, _) | DataType::Sparse(d) => *d,
        _ => 1,
    };
    let m = match index {
        IndexKind::Vector(spec) => spec.m,
        _ => 2,
    };
    let (range, n) = if !(1..=MAX_DIM).contains(&dim) {
        ("a vector's dimension is 1 to 1000000000", dim)
    } else if !(2..=MAX_M).contains(&m) {
        ("@hnsw's `m` is 2 to 32767", m)
    } else {
        return None;
    };
    Some(format!("`{field}`: {range}, not {n}"))
}

/// An index's kind as a schema writes it, behind its field.
fn encode_index(out: &mut Vec<u8>, index: &IndexKind) {
    match index {
        IndexKind::None => out.push(0),
        // A unique one is a kind of its own, as a quantized graph is: a
        // version that knows no `@unique` refuses the file rather than open
        // it as a plain hash and take the duplicates it would have refused.
        IndexKind::Hash { unique } => out.push(if *unique { 8 } else { 1 }),
        IndexKind::Vector(spec) => {
            // A quantized index is a kind of its own, so that a version that
            // knows no quantization refuses the file rather than reading it
            // as full vectors; every other index is written as it always
            // was.
            out.push(if spec.quant == Quant::None { 2 } else { 5 });
            out.push(spec.metric.code());
            put_uvarint(out, spec.m as u64);
            put_uvarint(out, spec.ef_construction as u64);
            put_uvarint(out, spec.ef_search as u64);
            if spec.quant != Quant::None {
                out.push(spec.quant.code());
            }
        }
        IndexKind::Text(spec) => {
            // One that indexes characters is a kind of its own, as a
            // quantized index is: a version that knows no `chars` refuses
            // the file rather than index pairs alone and answer a query of
            // one character with nothing. One that keeps accents is kind
            // 11, its options a byte of flags after it (`TEXT_FLAGS`): a
            // version that knows no `accents` refuses the file rather than
            // read a word typed with them as every spelling, and the next
            // option is a bit of that byte, which a version that knows it
            // not refuses in turn, rather than two more kinds a time. An
            // index without `accents` is written as it always was.
            if spec.accents {
                out.push(11);
                out.push(if spec.chars {
                    TEXT_CHARS | TEXT_ACCENTS
                } else {
                    TEXT_ACCENTS
                });
            } else {
                out.push(if spec.chars { 7 } else { 3 });
            }
            put_uvarint(out, spec.k1_pct as u64);
            put_uvarint(out, spec.b_pct as u64);
            put_uvarint(out, spec.prefix_max as u64);
            put_uvarint(out, spec.prefix_min as u64);
        }
        // An expiry is a kind of its own, as `@unique` is: a version that
        // knows none refuses the file rather than open it as a plain
        // ordered index and hand out the rows past their time.
        IndexKind::Sorted { ttl: None } => out.push(4),
        IndexKind::Sorted { ttl: Some(ms) } => {
            out.push(9);
            put_uvarint(out, *ms);
        }
        IndexKind::Inverted => out.push(6),
        IndexKind::Geo => out.push(10),
    }
}

/// A text index of kind 11's options, a bit each in the byte after it: each
/// character of a script written without spaces (`chars`, kind 7's), and
/// words kept as written beside their folds (`accents`).
const TEXT_CHARS: u8 = 1;
const TEXT_ACCENTS: u8 = 2;
/// Every bit of kind 11's byte this version reads: any other is an option
/// it does not know, and the file is refused rather than misread.
const TEXT_FLAGS: u8 = TEXT_CHARS | TEXT_ACCENTS;

/// An index's kind as [`encode_index`] wrote it.
fn decode_index(buf: &[u8], pos: &mut usize) -> Result<IndexKind> {
    let ended = || Error::Corrupt("schema ended early".into());
    let kind = *buf.get(*pos).ok_or_else(ended)?;
    // Past the byte `get` found: at most the slice's length.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *pos += 1;
    }
    Ok(match kind {
        0 => IndexKind::None,
        1 | 8 => IndexKind::Hash { unique: kind == 8 },
        2 | 5 => {
            let metric = Metric::from_code(*buf.get(*pos).ok_or_else(ended)?)?;
            // Past the byte `get` found: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *pos += 1;
            }
            let mut spec = VectorIndexSpec {
                metric,
                m: get_usize(buf, pos)?,
                ef_construction: get_usize(buf, pos)?,
                ef_search: get_usize(buf, pos)?,
                quant: Quant::None,
            };
            if kind == 5 {
                let c = *buf.get(*pos).ok_or_else(ended)?;
                // Past the byte `get` found: at most the slice's length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    *pos += 1;
                }
                spec.quant = Quant::from_code(c).ok_or_else(|| unknown("quantization", c))?;
            }
            IndexKind::Vector(spec.resolved())
        }
        3 | 7 | 11 => {
            let flags = match kind {
                7 => TEXT_CHARS,
                11 => {
                    let f = *buf.get(*pos).ok_or_else(ended)?;
                    // Past the byte `get` found: at most the slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        *pos += 1;
                    }
                    if f & !TEXT_FLAGS != 0 {
                        return Err(unknown("text index options", f));
                    }
                    f
                }
                _ => 0,
            };
            let spec = TextIndexSpec {
                k1_pct: get_uvarint(buf, pos)? as u16,
                b_pct: get_uvarint(buf, pos)? as u16,
                prefix_max: get_uvarint(buf, pos)? as u8,
                prefix_min: get_uvarint(buf, pos)? as u8,
                chars: flags & TEXT_CHARS != 0,
                accents: flags & TEXT_ACCENTS != 0,
            };
            IndexKind::Text(spec.resolved())
        }
        4 => IndexKind::SORTED,
        9 => IndexKind::Sorted {
            ttl: Some(get_uvarint(buf, pos)?),
        },
        6 => IndexKind::Inverted,
        10 => IndexKind::Geo,
        o => return Err(unknown("index kind", o)),
    })
}

/// A byte of an index's kind [`decode_index`] knows no meaning of: the
/// file is refused, never misread. One body for the three, written out
/// with no `format!`: kind 11's options with a refusal of their own were
/// 207 bytes of the browser module, and one `format!` shared 221.
#[inline(never)]
fn unknown(what: &str, byte: u8) -> Error {
    let mut m = String::from("unknown ");
    m.push_str(what);
    m.push(' ');
    crate::json::int_into(&mut m, byte as i64);
    Error::Corrupt(m)
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// `Schema::new` refuses a name met before, naming the first one met
    /// again in the fields' order, wherever the two stand -- and so do its
    /// checks without the count (`Schema::checked`, an alter's of a
    /// collection a release made past `MAX_PLACES`) over a schema of
    /// SQLite's 32 767 columns, its last field the first's name, which
    /// `Schema::new` refuses by its count first -- and the refusals it makes
    /// before that one in a field's checks (`id`, a dot) still come first.
    /// The names are looked up in a set.
    #[test]
    fn a_field_named_twice_is_refused_by_the_first_name_met_again() {
        let fields = |names: &[&str]| {
            names
                .iter()
                .map(|n| Field::new(*n, DataType::Int))
                .collect::<Vec<_>>()
        };
        let refused = |names: &[&str]| Schema::new("t", fields(names)).unwrap_err().to_string();
        // A `create`'s is no 409: nothing is there. An alter's below is one.
        assert_eq!(
            refused(&["a", "b", "c", "b", "a"]),
            "query error: duplicate field `b`"
        );
        assert!(refused(&["a", "a", "id"]).contains("duplicate field `a`"));
        assert!(refused(&["a", "id", "a"]).contains("`id` is a reserved field"));
        assert!(refused(&["a", "a.b", "a"]).contains("`a.b` cannot name a field"));
        assert!(Schema::new("t", fields(&["a", "A", "b"])).is_ok());

        let mut wide: Vec<String> = (0..32_767).map(|i| format!("c{i}")).collect();
        let named = |names: &[String]| {
            names
                .iter()
                .map(|n| Field::new(n.as_str(), DataType::Text))
                .collect::<Vec<_>>()
        };
        let e = Schema::new("w", named(&wide)).unwrap_err();
        assert!(
            e.to_string()
                .contains("`w` declares 32767 fields, and a collection holds 4096 at most"),
            "{e}"
        );
        let uncounted = |names: &[String]| Schema::checked("w".into(), named(names), false);
        assert_eq!(uncounted(&wide).unwrap().fields.len(), 32_767);
        wide.push("c0".into());
        let e = uncounted(&wide).unwrap_err();
        assert!(
            matches!(&e, Error::Exists(m) if m == "duplicate field `c0`"),
            "{e}"
        );
    }
}
