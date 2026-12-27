# AGENTS.md

fennec-core's text index's words -- the tokenizer's fold, the table of words and its sorted copy -- for code in `crates/fennec-core/src/text/`, which binds `text.rs`'s tokenizer and its reading of a query (`text::grams`, `indexed_terms`, `read_words`, `loose_read`) and `fuzzy.rs` too. The rest of fennec-core's rules, *Text*'s among them, are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Text

**[`@text` matches whole words unless told
otherwise.](../../../../docs/design/text.md#tokenizer)** It folds `I`, `İ`, `ı`, `i`
together and a Latin or Greek letter to its base letter (`sutlac` is
`Sütlaç`) at index and query time, through `text/fold.rs`,
`tools/fold/gen.py`'s alone (`--check`); unspaced scripts go by grams
(`text::grams`). `@text(accents)` (kind 11, a byte of flags) also indexes
a word its accents make another as written (`text::WRITTEN`), by
`indexed_terms` around a tokenizer that tests no flag, case deciding it no
more than the fold. Ranking, `facet`, `highlight()` and `fuzzy` read a
query through `read_words` (`query_terms`): a word typed with accents its
spelling only where a row the statement reads holds it
(`TextIndex::holds`, a scoped token's `within`), never a row it cannot,
else its fold. Nothing else folds: `=`, `like`, `nocase`, collations and
the other indexes compare as they did. A word `fuzzy` or `prefix` reads
loosely holds 255 characters (`MAX_LOOSE_CHARS`), past them [refused
before a row is read](../../../../docs/design/text.md#fuzzy-and-prefix),
never cut (`TextIndex::loose_read`): the walk goes as deep as the word and
its edits.

**[A text index's words are a table of their own
(`text/terms.rs`).](../../../../docs/design/text.md#term-table)** `memory_bytes`
counts each list's allocation past its bytes (`ALLOC`). In a Durable Object's module
a word or a document's length its memory has no room for is left out and its write
refused (`Terms::missed`), and a query's words read loosely are asked for as they
come (`loose_read`, `maps::Places`).

**[`fuzzy` and `prefix` walk a sorted copy of the
words.](../../../../docs/design/text.md#fuzzy-and-prefix)** Every write keeps it up
once built, never in the file, no chunk of it empty -- through its last word
out and the next in (`Dictionary::sound`) -- and a panic's put-back lets it
go (`forget_words`); a word reaching more than `MAX_EXPANSIONS` (10 000)
words is refused, never cut. [What a variant is scaled
by](../../../../docs/design/text.md#what-a-variant-is-scaled-by) -- the longest
document, a list's greatest count -- is of the rows there are, or of `within`'s,
never the bound a write leaves: looked for by who scales by it
(`TextIndex::longest`, `Terms::exact`), never by a write.
