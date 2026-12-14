//! fennec-bucket's client against the stand-in S3 server
//! (`src/stand_in.rs`), one binary (crates/CLAUDE.md, "Unit tests live
//! inline"), and against a real store where one is named (`store`,
//! ignored unless asked for).

mod client;
mod container;
mod hostile;
mod multipart;
mod retries;
mod secrets;
mod store;

use fennec_bucket::stand_in::{test_key, Key, StandIn};
use fennec_bucket::{Address, Bucket, Credentials};
use fennec_http::crypto::Secret;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A stand-in holding `bucket`, its key the test key, with a token or not.
pub fn stand_in(token: Option<&str>) -> StandIn {
    StandIn::start(&["bucket", "other"], vec![test_key(token)]).expect("the stand-in starts")
}

/// The lines a bucket logs.
pub type Lines = Arc<Mutex<Vec<String>>>;

/// A bucket of `s` at `url` (`s3://bucket/p`), signed with `key`, its
/// backoffs a few milliseconds and its patience two seconds, its lines
/// kept.
pub fn bucket_with(s: &StandIn, url: &str, key: &Key) -> (Bucket, Lines) {
    let lines: Lines = Arc::default();
    let kept = Arc::clone(&lines);
    let creds = Credentials::new(
        &key.access,
        Secret::from(key.secret.as_str()),
        key.token.as_ref().map(|t| Secret::from(t.as_str())),
    )
    .unwrap();
    let b = Bucket::with(&Address::parse(url).unwrap(), Some(&s.url()), None, creds)
        .unwrap()
        .backoff(Duration::from_millis(5), Duration::from_millis(40))
        .patience(Duration::from_secs(2))
        .logging(move |l| kept.lock().unwrap().push(l.to_string()));
    (b, lines)
}

/// A bucket of `s` at `s3://bucket/p`, signed with the test key.
pub fn bucket(s: &StandIn) -> Bucket {
    bucket_with(s, "s3://bucket/p", &test_key(None)).0
}
