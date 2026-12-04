//! A bench's figures as lines for the results: with `FENNECBENCH_RECORD`
//! naming a file, each figure a bench prints is also a line there --
//! family, cell, metric, value, a tab between -- which `tools/bench_record.py
//! -- <command>` appends to `results/<family>.tsv` under a run's id, commit,
//! machine and date. Without the variable, nothing is written.
//!
//! The value is the `f64` as it was measured, never the figure as printed:
//! a 22 us round trip printed `0.022 ms` moves 4.5% from one digit to the
//! next, past the 3% a release's night holds two commits to
//! (docs/design/benchmarks.md#the-night). Std alone, and no type of the
//! engine's: the night builds this file against the release before too.

use std::io::Write;

/// Appends `values` of `cell` in `family`, a line each, in one write: a
/// bench stopped in the middle leaves whole lines. A value that is no
/// number -- a rate over no time -- is no figure and no line.
pub fn record(family: &str, cell: &str, values: &[(&str, f64)]) {
    let Some(path) = std::env::var_os("FENNECBENCH_RECORD") else {
        return;
    };
    let mut lines = String::new();
    for (metric, value) in values {
        if value.is_finite() {
            lines.push_str(&format!("{family}\t{cell}\t{metric}\t{value}\n"));
        }
    }
    let path = std::path::PathBuf::from(path);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap_or_else(|e| panic!("FENNECBENCH_RECORD {}: {e}", path.display()));
    f.write_all(lines.as_bytes())
        .unwrap_or_else(|e| panic!("FENNECBENCH_RECORD {}: {e}", path.display()));
}
