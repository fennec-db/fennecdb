//! The crate's integration tests, one binary: each file was a binary of
//! its own, each linked with everything under it, and on macOS each
//! waited out the system's check of a new program on its first run.
//! The files apart (Cargo.toml) read the process's own counts, or run
//! without the indexes.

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
mod exact_lists;
mod exact_places;
mod explain;
mod facets;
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
mod maintenance;
mod mapped;
mod match_filter;
mod mcp_docs;
mod memory;
mod mixed_numbers;
mod model;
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
mod require;
mod returning;
mod rewrite;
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
