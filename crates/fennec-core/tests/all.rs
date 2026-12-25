//! The crate's integration tests, one binary: each file was a binary of
//! its own, each linked with everything under it, and on macOS each
//! waited out the system's check of a new program on its first run.
//! The files apart (Cargo.toml) read the process's own counts, run
//! without the indexes, or -- the model, `tests/model/` -- run alone, so
//! that the time CI holds them to is their own.

mod aggregate;
mod alter;
mod analytics;
mod analytics_docs;
mod and_terms;
mod approx;
mod autocompact;
mod blocks;
mod bound;
mod buckets;
mod calls;
mod changes;
mod claims;
mod collate;
mod compact_places;
mod compat;
mod composite;
mod composite_lookup;
mod counts;
mod crash;
mod damage;
mod derived;
mod digest;
mod edges;
mod exact_lists;
mod exact_places;
mod explain;
mod facets;
mod far_ids;
mod file_bytes;
mod filtered;
mod fuse;
mod fuzzy;
mod geo;
mod geo_docs;
mod handover;
mod having;
mod highlight;
mod hooked;
mod in_param;
mod in_turn;
mod insert;
mod int_range;
mod json;
mod kinds;
mod language_file;
mod limit;
mod limits_docs;
mod lookup;
mod lookup_aggregate;
mod lookup_memo;
mod made;
mod maintenance;
mod mapped;
mod match_filter;
mod mcp_docs;
mod memory;
mod mixed_numbers;
mod nan;
mod read_calls;
mod reader;
// Its fold is held to Python's by the fold's own functions, which a build
// without the feature has no fold to call.
#[cfg(feature = "nocase")]
mod nocase;
mod order_expr;
mod paging;
mod persist;
mod pinned;
mod prepared;
mod quant;
mod query_json;
mod queues_docs;
mod redis_docs;
mod release;
mod replica;
mod request_rows;
mod require;
mod returning;
mod rewrite;
mod row_weight;
mod scheduled;
mod side_files;
mod sorted;
mod sparse;
mod spill;
mod sql_docs;
mod storage;
mod stored;
mod subquery;
mod synclog;
mod tail;
mod ttl;
mod two_indexes;
mod unique;
mod unwinding;
mod upsert;
mod vector_range;
mod wakes;
mod windows;
mod within;
mod writes;
#[cfg(feature = "analytics")]
mod zones;

/// `file`, as an open that writes it left it, without the history the open
/// forked where the file did not stop clean (`Database::forked_on_open`)
/// where it holds `want` and then that fork alone: its record, after the
/// cut's mark or at the file's end, and the close's mark after it. What a
/// test holding an open to the bytes it left compares, the fork's id drawn
/// at random; anything else after `want` is left for the test to see.
#[cfg(feature = "std-fs")]
pub fn unforked(file: Vec<u8>, want: &[u8]) -> Vec<u8> {
    let Some(rest) = file.strip_prefix(want) else {
        return file;
    };
    let forked = fennec_core::engine::record_body(rest, fennec_core::history::RECORD)
        .and_then(|b| fennec_core::history::History::decode(b).ok())
        .map(|h| h.record())
        .filter(|r| rest.starts_with(r));
    let mark = fennec_core::engine::record_claiming(14, 0, &[], 4096, 4096);
    match forked {
        Some(r) if rest[r.len()..].is_empty() || rest[r.len()..] == mark[..] => want.to_vec(),
        _ => file,
    }
}

/// [`unforked`] of the file at `path`, held to its first `at` bytes: the
/// length an open that writes it left it at, less its fork.
#[cfg(feature = "std-fs")]
pub fn unforked_len(path: &std::path::Path, at: u64) -> u64 {
    let file = std::fs::read(path).unwrap();
    let want = file[..(at as usize).min(file.len())].to_vec();
    unforked(file, &want).len() as u64
}
