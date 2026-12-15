//! The engine held to its model (`mod.rs`), in a binary of its own: among
//! the crate's other tests (`tests/all.rs`) its threads shared the runner
//! with theirs, and on CI's ubuntu-latest it took 31 to 71 s by what ran
//! beside it. Alone, the time CI's test job holds to a minute is the
//! model's (docs/design/engine.md#the-model). The build without the
//! indexes runs it in `tests/features.rs`, beside a few tests done in
//! their first two seconds.

#[path = "mod.rs"]
mod model;
