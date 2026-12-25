//! A bucket in memory, [`Objects`] as a strongly consistent store answers
//! it, with the faults a line must outlive: a store's throttling, an answer
//! lost after the write ran, a client cut off, a put or a delete held and
//! let go later, a listing's sizes that lie. The line's records, its fence
//! and its restore's selection are tested against it with no socket
//! (docs/design/replication.md#an-archive-in-a-bucket); the S3 client is
//! tested against the stand-in S3 server, each without the other.
//!
//! It lists as R2 does unless asked for bytes ([`MemObjects::list_in`],
//! [`Order`]), and refuses a listing out of byte order as the client does
//! (`fennec-bucket`'s `xml::list_page`): a line under R2 meets here what it
//! meets there.
//!
//! One [`MemObjects`] is the store; each [`MemObjects::client`] reaches it
//! with faults of its own, as two servers reach one bucket each over its
//! own connections.

use super::SINGLE_MOST;
use fennec_http::objects::{Created, Objects, Order};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How long a request of a client cut off waits before it is refused.
const CUT_TIMEOUT: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone)]
struct Object {
    bytes: Arc<Vec<u8>>,
    /// Put in parts: the store keeps no sum to judge a resend by.
    parts: bool,
}

#[derive(Default)]
struct Store {
    objects: Mutex<BTreeMap<String, Object>>,
    /// What each listing says a key's size is, where a fault says it lies.
    sizes: Mutex<BTreeMap<String, u64>>,
    /// Every key fetched, in order, and every key deleted.
    gets: Mutex<Vec<String>>,
    deleted: Mutex<Vec<String>>,
    /// Uploads in parts begun and neither completed nor aborted: a crash's.
    uploads: Mutex<Vec<String>>,
    /// Creates that ignore `If-None-Match` and write over.
    overwrite: AtomicBool,
    /// Listings in byte order, S3's, rather than R2's.
    bytes_order: AtomicBool,
}

/// A store in memory, shared by its clients.
#[derive(Clone, Default)]
pub struct MemObjects {
    store: Arc<Store>,
}

/// One client's way to the store, with its own faults.
pub struct Client {
    store: Arc<Store>,
    faults: Faults,
}

#[derive(Default)]
struct Faults {
    /// In a thousand, how many creates the store throttles: refused, as
    /// R2's 429 and S3's 503 `SlowDown` are, without running -- once the
    /// client's patience ran out, the caller's error.
    throttle: AtomicU32,
    /// How many creates run and then lose their answer: the caller's error,
    /// but for one in parts, whose completion the call reads again by its
    /// label and finds its own.
    lose: AtomicU32,
    /// How many creates run and then fail, in parts too: a call that gave
    /// up after its upload landed.
    drop: AtomicU32,
    /// Every request waits while this is set: a client cut off.
    cut: Mutex<bool>,
    /// The key prefixes whose creates, and whose deletes, wait until let go.
    held_puts: Mutex<Vec<String>>,
    held_deletes: Mutex<Vec<String>>,
    /// A `HEAD` refused, as a stretch of 503s is.
    heads_fail: AtomicBool,
    /// How many listings fail.
    lists_fail: AtomicU32,
    /// How many sweeps of uploads in progress fail, nothing aborted.
    aborts_fail: AtomicU32,
    /// Requests made, and creates and heads refused.
    requests: AtomicU64,
    /// Requests waiting on a held prefix now: what a test waits for to
    /// know a put is on its way.
    held_now: AtomicU64,
    wake: Condvar,
}

/// Whether this request is one of the `n` told to fail: one fewer to.
fn one_fails(n: &AtomicU32) -> bool {
    n.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

impl MemObjects {
    pub fn new() -> MemObjects {
        MemObjects::default()
    }

    /// A client of the store, with no fault until one is set.
    pub fn client(&self) -> Arc<Client> {
        Arc::new(Client {
            store: Arc::clone(&self.store),
            faults: Faults::default(),
        })
    }

    /// `key` written as it is, whatever is there: a hostile bucket's hand.
    pub fn put_raw(&self, key: &str, bytes: &[u8]) {
        lock(&self.store.objects).insert(
            key.to_string(),
            Object {
                bytes: Arc::new(bytes.to_vec()),
                parts: false,
            },
        );
    }

    /// `key`'s bytes, if it is there.
    pub fn bytes(&self, key: &str) -> Option<Vec<u8>> {
        lock(&self.store.objects).get(key).map(|o| o.bytes.to_vec())
    }

    /// Every key, ascending.
    pub fn keys(&self) -> Vec<String> {
        lock(&self.store.objects).keys().cloned().collect()
    }

    /// A listing says `key` holds `size` bytes, whatever it holds.
    pub fn lie_size(&self, key: &str, size: u64) {
        lock(&self.store.sizes).insert(key.to_string(), size);
    }

    /// The order its listings are in: R2's until a test asks for another.
    pub fn list_in(&self, order: Order) {
        self.store
            .bytes_order
            .store(order == Order::Bytes, Ordering::SeqCst);
    }

    /// Creates write over what is there: a store that ignores
    /// `If-None-Match`.
    pub fn ignore_if_none_match(&self, on: bool) {
        self.store.overwrite.store(on, Ordering::SeqCst);
    }

    /// The keys fetched so far, in order, and forgets them.
    pub fn take_gets(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.store.gets))
    }

    /// The keys deleted so far, in order.
    pub fn deleted(&self) -> Vec<String> {
        lock(&self.store.deleted).clone()
    }

    /// An upload in parts of `key` left in progress, as a crash leaves one.
    pub fn left_upload(&self, key: &str) {
        lock(&self.store.uploads).push(key.to_string());
    }

    /// The uploads left in progress.
    pub fn uploads(&self) -> Vec<String> {
        lock(&self.store.uploads).clone()
    }
}

impl Store {
    fn order(&self) -> Order {
        match self.bytes_order.load(Ordering::SeqCst) {
            true => Order::Bytes,
            false => Order::R2,
        }
    }
}

impl Client {
    /// `per_thousand` of its creates throttled.
    pub fn throttle(&self, per_thousand: u32) {
        self.faults.throttle.store(per_thousand, Ordering::SeqCst);
    }

    /// Its next `n` creates run and lose their answer.
    pub fn lose_answers(&self, n: u32) {
        self.faults.lose.store(n, Ordering::SeqCst);
    }

    /// Its next `n` creates run and fail, those in parts too.
    pub fn drop_answers(&self, n: u32) {
        self.faults.drop.store(n, Ordering::SeqCst);
    }

    /// Every request of it waits while `on`: cut off from the store.
    pub fn cut(&self, on: bool) {
        *lock(&self.faults.cut) = on;
        self.faults.wake.notify_all();
    }

    /// Its next `n` sweeps of uploads in progress (`abort_uploads`) fail,
    /// aborting none: a store down as a takeover lists them.
    pub fn fail_aborts(&self, n: u32) {
        self.faults.aborts_fail.store(n, Ordering::SeqCst);
    }

    /// Its next `n` listings fail: a store down as a line is looked at.
    pub fn fail_lists(&self, n: u32) {
        self.faults.lists_fail.store(n, Ordering::SeqCst);
    }

    /// Its `HEAD`s refused while `on`.
    pub fn fail_heads(&self, on: bool) {
        self.faults.heads_fail.store(on, Ordering::SeqCst);
    }

    /// Its creates of keys under `prefix` wait until [`Self::let_puts_go`].
    pub fn hold_puts(&self, prefix: &str) {
        lock(&self.faults.held_puts).push(prefix.to_string());
    }

    pub fn let_puts_go(&self) {
        lock(&self.faults.held_puts).clear();
        self.faults.wake.notify_all();
    }

    /// Lets the creates under `prefix` go, those under any other prefix
    /// held still.
    pub fn let_go_of(&self, prefix: &str) {
        lock(&self.faults.held_puts).retain(|p| p != prefix);
        self.faults.wake.notify_all();
    }

    /// Its deletes of keys under `prefix` wait until [`Self::let_deletes_go`].
    pub fn hold_deletes(&self, prefix: &str) {
        lock(&self.faults.held_deletes).push(prefix.to_string());
    }

    pub fn let_deletes_go(&self) {
        lock(&self.faults.held_deletes).clear();
        self.faults.wake.notify_all();
    }

    /// Requests it made.
    pub fn requests(&self) -> u64 {
        self.faults.requests.load(Ordering::SeqCst)
    }

    /// Its requests waiting on a held prefix now ([`Self::hold_puts`]).
    pub fn held(&self) -> u64 {
        self.faults.held_now.load(Ordering::SeqCst)
    }

    /// Waits while `key` is under a prefix held in `held`, and while the
    /// client is cut off -- a request's timeout at most, then refused, as a
    /// partitioned client's request ends.
    fn pass(&self, key: &str, held: Option<&Mutex<Vec<String>>>) -> io::Result<()> {
        self.faults.requests.fetch_add(1, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let mut cut = lock(&self.faults.cut);
        let mut counted = false;
        let out = |counted: bool, r| {
            if counted {
                self.faults.held_now.fetch_sub(1, Ordering::SeqCst);
            }
            r
        };
        loop {
            let holding = held.is_some_and(|h| lock(h).iter().any(|p| key.starts_with(p.as_str())));
            if *cut && start.elapsed() >= CUT_TIMEOUT {
                return out(
                    counted,
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{key}: no answer: the client is cut off"),
                    )),
                );
            }
            if !*cut && !holding {
                return out(counted, Ok(()));
            }
            if holding && !counted {
                counted = true;
                self.faults.held_now.fetch_add(1, Ordering::SeqCst);
            }
            cut = self
                .faults
                .wake
                .wait_timeout(cut, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn throttled(&self) -> bool {
        let p = self.faults.throttle.load(Ordering::SeqCst);
        p > 0 && (fennec_http::crypto::id_u64() % 1000) < u64::from(p)
    }

    fn losing(&self) -> bool {
        Client::one_of(&self.faults.lose)
    }

    fn one_of(lose: &AtomicU32) -> bool {
        let mut n = lose.load(Ordering::SeqCst);
        while n > 0 {
            match lose.compare_exchange(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(now) => n = now,
            }
        }
        false
    }

    /// A create of `bytes` at `key`, judged by its sum where `parts` is not
    /// set; where it is, only `own` -- this call's upload that had landed
    /// -- is ours.
    fn put(&self, key: &str, bytes: Vec<u8>, parts: bool) -> io::Result<Created> {
        self.pass(key, Some(&self.faults.held_puts))?;
        if self.throttled() {
            return Err(io::Error::other(format!(
                "{key}: 429 Too Many Requests, tried until the client's patience ran out"
            )));
        }
        let lose = self.losing();
        let dropped = Client::one_of(&self.faults.drop);
        let created = {
            let mut objects = lock(&self.store.objects);
            match objects.get(key) {
                Some(_) if self.store.overwrite.load(Ordering::SeqCst) => {
                    objects.insert(
                        key.to_string(),
                        Object {
                            bytes: Arc::new(bytes),
                            parts,
                        },
                    );
                    Created::Created
                }
                Some(o) if !o.parts && !parts && *o.bytes == bytes => Created::Ours,
                Some(_) => Created::Theirs,
                None => {
                    objects.insert(
                        key.to_string(),
                        Object {
                            bytes: Arc::new(bytes),
                            parts,
                        },
                    );
                    Created::Created
                }
            }
        };
        if dropped {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{key}: no answer within the client's patience"),
            ));
        }
        match lose {
            // A part upload's completion is read again by its label within
            // the call: its own, landed.
            true if parts && created == Created::Created => Ok(Created::Ours),
            true => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{key}: the answer was lost"),
            )),
            false => Ok(created),
        }
    }
}

impl Objects for Client {
    fn create(&self, key: &str, body: &[u8]) -> io::Result<Created> {
        self.put(key, body.to_vec(), false)
    }

    fn create_with(
        &self,
        key: &str,
        len: u64,
        fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Created> {
        let mut bytes = Vec::new();
        fill(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} bytes written of an object said to hold {len}",
                    bytes.len()
                ),
            ));
        }
        self.put(key, bytes, len > SINGLE_MOST)
    }

    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64> {
        self.pass(key, None)?;
        let o = lock(&self.store.objects).get(key).cloned();
        let Some(o) = o else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{key}: no such key"),
            ));
        };
        lock(&self.store.gets).push(key.to_string());
        if o.bytes.len() as u64 > most {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{key}: {} bytes, past the {most} asked for", o.bytes.len()),
            ));
        }
        out.write_all(&o.bytes)?;
        Ok(o.bytes.len() as u64)
    }

    fn exists(&self, key: &str) -> io::Result<bool> {
        self.pass(key, None)?;
        if self.faults.heads_fail.load(Ordering::SeqCst) {
            return Err(io::Error::other(format!("{key}: 503 Slow Down")));
        }
        Ok(lock(&self.store.objects).contains_key(key))
    }

    fn list(
        &self,
        prefix: &str,
        after: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()> {
        self.pass(prefix, None)?;
        if one_fails(&self.faults.lists_fail) {
            return Err(io::Error::other("the store failed a listing (a fault)"));
        }
        use std::ops::Bound;
        let order = self.store.order();
        let mut page: Vec<(String, u64)> = {
            let objects = lock(&self.store.objects);
            let sizes = lock(&self.store.sizes);
            objects
                .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
                .take_while(|(k, _)| k.starts_with(prefix))
                .map(|(k, o)| {
                    let size = sizes.get(k).copied().unwrap_or(o.bytes.len() as u64);
                    (k.clone(), size)
                })
                .collect()
        };
        // In the store's order, after `after` by it; then held to the
        // bytes' as the client holds a store's page, before any is seen.
        page.sort_by(|a, b| order.cmp(&a.0, &b.0));
        if !after.is_empty() {
            page.retain(|(k, _)| order.cmp(k, after).is_gt());
        }
        let mut before = after;
        for (k, _) in &page {
            if k.as_str() <= before {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{prefix}: the store's listing is out of order"),
                ));
            }
            before = k;
        }
        for (k, size) in page {
            if !each(&k, size) {
                break;
            }
        }
        Ok(())
    }

    fn first(&self, prefix: &str) -> io::Result<Option<String>> {
        let mut first = None;
        self.list(prefix, "", &mut |k, _| {
            first = Some(k.to_string());
            false
        })?;
        Ok(first)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        self.pass(key, Some(&self.faults.held_deletes))?;
        lock(&self.store.objects).remove(key);
        lock(&self.store.deleted).push(key.to_string());
        Ok(())
    }

    fn abort_uploads(&self, prefix: &str, stale: &dyn Fn(&str) -> bool) -> io::Result<usize> {
        self.pass(prefix, None)?;
        if one_fails(&self.faults.aborts_fail) {
            return Err(io::Error::other(
                "the store failed the listing of uploads (a fault)",
            ));
        }
        let mut uploads = lock(&self.store.uploads);
        let before = uploads.len();
        uploads.retain(|k| !(k.starts_with(prefix) && stale(k)));
        Ok(before - uploads.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(c: &Client, prefix: &str, after: &str) -> io::Result<Vec<String>> {
        let mut keys = Vec::new();
        c.list(prefix, after, &mut |k, _| {
            keys.push(k.to_string());
            true
        })?;
        Ok(keys)
    }

    /// A line of the first layout, its claim `gen/<g>` beside its records:
    /// listed as R2 lists it, out of byte order, and refused as the client
    /// refuses it; in bytes' order, listed. Keys of which none begins
    /// another list alike in both. Mutation: R2's order off by default.
    #[test]
    fn a_listing_out_of_byte_order_is_refused_as_the_client_refuses_it() {
        let m = MemObjects::new();
        for k in [
            "gen/0000000001",
            "gen/0000000001.start",
            "gen/0000000001.end",
        ] {
            m.put_raw(k, b"");
        }
        let c = m.client();
        let e = listed(&c, "gen/", "").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(
            e.to_string()
                .contains("the store's listing is out of order"),
            "{e}"
        );
        m.list_in(Order::Bytes);
        assert_eq!(
            listed(&c, "gen/", "").unwrap(),
            [
                "gen/0000000001",
                "gen/0000000001.end",
                "gen/0000000001.start"
            ]
        );
        m.list_in(Order::R2);
        let n = MemObjects::new();
        for k in ["writes-2", "writes-1", "writes-3", "roll-1"] {
            n.put_raw(k, b"");
        }
        let c = n.client();
        assert_eq!(
            listed(&c, "writes-", "writes-1").unwrap(),
            ["writes-2", "writes-3"]
        );
        assert_eq!(c.first("writes-").unwrap().as_deref(), Some("writes-1"));
    }
}
