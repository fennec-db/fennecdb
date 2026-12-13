//! `fennec-sim`: the deterministic simulator's runner and its runs
//! (docs/design/simulation.md). Two `main`s: under `--cfg fennec_sim`, which
//! `make sim` alone sets, the runner; without it, one that says how to build
//! it -- CI's workspace builds compile every member's binaries without the
//! cfg, and a binary whose only `main` a cfg removed would not build (E0601).

#![forbid(unsafe_code)]

#[cfg(fennec_sim)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fennec_sim::run::main(args));
}

// The crates the runner runs, named in the build without the cfg too, whose
// library is empty: cargo's `unused_dependencies` lint would call them
// unused there.
#[cfg(not(fennec_sim))]
use {fennec_abi as _, fennec_core as _, fennec_http as _, fennec_ql as _};

#[cfg(not(fennec_sim))]
fn main() {
    eprintln!(
        "fennec-sim is built by `make sim` alone, under --cfg fennec_sim, which no release is \
         built with: this build has no simulator in it (crates/fennec-sim/CLAUDE.md)"
    );
    std::process::exit(2);
}
