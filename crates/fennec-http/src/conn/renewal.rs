//! A listener's certificate and key read again as their files change:
//! looked at by the accept loops, once in [`LOOK_EVERY`] at most, never by
//! a handshake -- docs/design/http.md#renewal.
//!
//! What is looked at is each file's stamp, its links followed: device and
//! inode, length, modified and changed times. Every way a certificate is
//! renewed moves one: certbot retargets `live/<name>/fullchain.pem` to a
//! file of its own, a Kubernetes secret volume swaps its `..data` link to a
//! new directory, an atomic writer renames a new file into place -- a new
//! inode each -- and a copy over the file in place moves its times and,
//! as it is written, its length. A change is read once it has stood still
//! for a look: a copy in progress, or a pair whose certificate has been
//! swapped and whose key is about to be, is not judged on what it is in
//! the middle.

use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// The time between two looks at the files at most: while connections
/// come, an accept begins one a second -- a stat of each -- on a thread of
/// its own and waits for it [`LOOK_WITHIN`] at most, and none while none
/// does.
pub const LOOK_EVERY: Duration = Duration::from_secs(1);

/// What one file is, its links followed. Two stamps differ wherever its
/// bytes may have: another file (a rename, a link retargeted), a length,
/// a time. Its metadata changing alone -- a `touch`, a `chmod` -- moves
/// it too, and the bytes read then are the pair served: nothing is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// Its device and inode on Unix; on Windows, which std names no file
    /// index for, its creation time -- which NTFS gives a file renamed over
    /// another from that other (its tunnelling), so a renewal renamed into
    /// place is told there by its length and write time.
    file: (u64, u64),
    len: u64,
    modified: Option<SystemTime>,
    /// When it last changed: its ctime on Unix, which neither `touch -d`
    /// nor `cp -p` can set back; its write time on Windows.
    changed: Option<SystemTime>,
}

/// The certificate's stamp and the key's, `None` for a file that cannot
/// be looked at (missing, a link to nothing, no permission).
pub(crate) type Seen = [Option<Stamp>; 2];

/// `path`'s stamp, its links followed.
fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (file, changed) = {
        use std::os::unix::fs::MetadataExt;
        let changed = u64::try_from(m.ctime()).ok().and_then(|s| {
            let ns = u32::try_from(m.ctime_nsec()).unwrap_or(0) % 1_000_000_000;
            SystemTime::UNIX_EPOCH.checked_add(Duration::new(s, ns))
        });
        ((m.dev(), m.ino()), changed)
    };
    #[cfg(not(unix))]
    let (file, changed) = {
        let born = m
            .created()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        (
            born.map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos().into())),
            m.modified().ok(),
        )
    };
    Some(Stamp {
        file,
        len: m.len(),
        modified: m.modified().ok(),
        changed,
    })
}

/// What a look makes of the files it saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// As they were when last judged: nothing to do.
    Unchanged,
    /// Changed, and changing still or changed too lately to tell: a copy
    /// in progress, a pair half swapped. Judged at a later look.
    Settling,
    /// Read now, and served where they are a pair.
    Judge,
}

/// What a look at `now` makes of `seen`: `judged` is what the files were
/// when last judged, `last` what the look before this one saw -- one
/// `every` ago at least -- and `unread` whether the judged files could not
/// be read, which says nothing of what they hold. A change is judged once
/// it has stood still for `every`: by the look before (the same stamps),
/// or by the files' own changed times (a listener that accepted nothing
/// for hours takes a pair renewed in them at its first connection). A
/// zero `every`, a test's, judges every change at once.
pub(crate) fn decide(
    seen: &Seen,
    judged: &Seen,
    last: &Seen,
    unread: bool,
    now: SystemTime,
    every: Duration,
) -> Look {
    if seen == judged {
        return match unread {
            true => Look::Judge,
            false => Look::Unchanged,
        };
    }
    let stood = |s: &Option<Stamp>| {
        s.and_then(|s| s.changed)
            .and_then(|at| at.checked_add(every))
            .is_some_and(|at| at <= now)
    };
    if every.is_zero() || seen == last || seen.iter().all(stood) {
        Look::Judge
    } else {
        Look::Settling
    }
}

/// Why a pair was read again, as `outcome` labels it in `/_metrics`
/// (`fennec_tls_reloads_total`, `fennec_router_tls_reloads_total`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reload {
    /// The files changed to a pair that serves: the connections accepted
    /// after are served it.
    Loaded = 0,
    /// The files changed to what cannot be served -- a file unread or
    /// unparsed, a key not the certificate's -- and the pair before is
    /// served still: counted once a change.
    Failed = 1,
}

/// [`Reload`] as `outcome` labels it, in its order.
pub const RELOADS: [(Reload, &str); 2] = [(Reload::Loaded, "loaded"), (Reload::Failed, "failed")];

/// How long an accept waits for the look it began. A look the storage
/// answers takes a thread's start and two `stat`s, well under a
/// millisecond, and a read and a parse once a change; one it does not -- a
/// hard-mounted network file system gone quiet, a FIFO at the path -- is
/// left to end on its own thread, the listeners accepting meanwhile under
/// the pair they have.
pub const LOOK_WITHIN: Duration = Duration::from_millis(100);

/// The pair a listener serves, the files it is read from and the looks at
/// them: shared by the listeners that serve it -- the HTTP one and
/// `--metrics` -- and by a look under way.
pub(crate) struct Renewal {
    /// What the accept loops take: never held through a file's I/O.
    serving: Mutex<Serving>,
    /// Told when a look ends.
    looked: Condvar,
    /// The files and what was last seen of them: a look's alone, held
    /// through its `stat`s, reads and parse, which no accept waits on.
    files: Mutex<Watch>,
    /// The files' changes read again, by [`Reload`]: moved under
    /// `serving` with the look's end, so a count seen is a pair the
    /// accepts after take.
    pub(crate) reloads: [AtomicU64; 2],
}

/// The accept loops' side of a [`Renewal`].
struct Serving {
    /// What a connection accepted now is served.
    server: fennec_tls::Server,
    /// When the next look is due.
    next: Instant,
    /// Whether one is under way: one at a time, so a look the storage
    /// holds up is never joined by another.
    looking: bool,
    /// [`LOOK_EVERY`] unless a test asks for less.
    every: Duration,
    /// [`LOOK_WITHIN`] unless a test asks for more.
    within: Duration,
    /// How far ahead of the wall clock a look reads it: zero unless a test
    /// sets the clock a look judges the files' times by.
    ahead: Duration,
    /// A test's thread limit: the next look's thread is refused.
    #[cfg(test)]
    refuse_look: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Renewal {
    /// The pair in `cert` and `key`, refused -- naming the file -- where
    /// either cannot be read or parsed or the key is not the certificate's.
    pub(crate) fn open(cert: &Path, key: &Path) -> Result<Arc<Renewal>, String> {
        let (files, server) = Watch::open(cert, key)?;
        Ok(Arc::new(Renewal {
            serving: Mutex::new(Serving {
                server,
                next: Instant::now() + LOOK_EVERY,
                looking: false,
                every: LOOK_EVERY,
                within: LOOK_WITHIN,
                ahead: Duration::ZERO,
                #[cfg(test)]
                refuse_look: false,
            }),
            looked: Condvar::new(),
            files: Mutex::new(files),
            reloads: Default::default(),
        }))
    }

    /// The pair a connection accepted at `now` is served: a look begun
    /// where one is due and none is under way, and waited for
    /// [`LOOK_WITHIN`] at most.
    #[inline]
    pub(crate) fn served(self: &Arc<Self>, now: Instant) -> fennec_tls::Server {
        let mut serving = lock(&self.serving);
        if now >= serving.next && !serving.looking {
            serving = self.look(serving, now);
        }
        serving.server.clone()
    }

    /// A look begun at `now` on a thread of its own, the next one due
    /// [`LOOK_EVERY`] after, and waited for [`LOOK_WITHIN`] at most: a
    /// `stat` or a read the storage does not answer holds up no accept,
    /// and the first connection after hours of none is served what the
    /// files hold where it does. No thread to be had -- a process at its
    /// limit -- is no look: the pair served stays until the next is due.
    #[cold]
    #[inline(never)]
    fn look<'a>(
        self: &'a Arc<Self>,
        mut serving: MutexGuard<'a, Serving>,
        now: Instant,
    ) -> MutexGuard<'a, Serving> {
        serving.next = now.checked_add(serving.every).unwrap_or(now);
        let (every, ahead) = (serving.every, serving.ahead);
        let renewal = Arc::clone(self);
        let builder = std::thread::Builder::new().name("fennec-tls-look".into());
        // A stack no address space holds, refused as a thread past the
        // limit is (`accept::FailSpawns`).
        #[cfg(test)]
        let builder = match std::mem::take(&mut serving.refuse_look) {
            true => builder.stack_size(1 << (usize::BITS - 3)),
            false => builder,
        };
        let looker = builder.spawn(move || renewal.look_now(every, ahead));
        if looker.is_err() {
            return serving;
        }
        serving.looking = true;
        let within = serving.within;
        match self
            .looked
            .wait_timeout_while(serving, within, |s| s.looking)
        {
            Ok((serving, _)) => serving,
            Err(e) => e.into_inner().0,
        }
    }

    /// A look, on its own thread: the files' stamps, and where they changed
    /// and stand still the pair they hold, read and parsed; what it comes
    /// to taken under the accept loops' lock with the look's end, a panic's
    /// too, so a look that panicked is over and the next one runs, reading
    /// the files again.
    fn look_now(&self, every: Duration, ahead: Duration) {
        let wall = SystemTime::now().checked_add(ahead);
        let looked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lock(&self.files).look(wall.unwrap_or_else(SystemTime::now), every)
        }));
        let mut serving = lock(&self.serving);
        match looked {
            Ok(Looked::Loaded(server)) => {
                serving.server = server;
                self.reloads[Reload::Loaded as usize].fetch_add(1, Ordering::Relaxed);
            }
            Ok(Looked::Failed) => {
                self.reloads[Reload::Failed as usize].fetch_add(1, Ordering::Relaxed);
            }
            Ok(Looked::Kept) => {}
            // It may have marked a change judged before it read it: the
            // files are read at the next look, as files that could not be
            // read are, or that change is lost until they change again.
            // Nothing else holds them: one look is under way at a time,
            // and this one let them go as it unwound.
            Err(_) => lock(&self.files).unread = true,
        }
        serving.looking = false;
        drop(serving);
        self.looked.notify_all();
    }

    /// The time between two looks, for a test to make zero: every accept
    /// looks, and a change is judged at once (`decide`).
    pub(crate) fn every(&self, every: Duration) {
        let mut serving = lock(&self.serving);
        serving.every = every;
        serving.next = Instant::now() + every;
    }

    /// The bound on an accept's wait for its look, for a test to lengthen.
    pub(crate) fn within(&self, within: Duration) {
        lock(&self.serving).within = within;
    }

    /// The next accept looks, however lately the last look was, and the
    /// looks from it on read the wall clock `ahead` of where it is.
    pub(crate) fn look_at_next_accept(&self, ahead: Duration) {
        let mut serving = lock(&self.serving);
        serving.next = Instant::now();
        serving.ahead = ahead;
    }
}

/// What a look came to, taken by the accept loops' side.
enum Looked {
    /// Nothing to serve or count: unchanged, settling, the bytes served
    /// read again, or a failure already counted.
    Kept,
    /// A pair that serves, read from files that changed.
    Loaded(fennec_tls::Server),
    /// Files that changed to what cannot be served: counted once a change.
    Failed,
}

/// The files a listener's pair is read from and what was last seen of
/// them: behind [`Renewal`]'s lock that the looks alone take.
struct Watch {
    cert: PathBuf,
    key: PathBuf,
    /// The served pair's bytes, hashed: a change that leaves them as they
    /// were loads nothing and counts nothing.
    digest: u64,
    judged: Seen,
    last: Seen,
    unread: bool,
    /// A test's: the next look to judge a change panics once it marked it
    /// judged, before it read the files.
    #[cfg(test)]
    panic_judging: bool,
}

impl Watch {
    /// The files and the pair they hold now.
    fn open(cert: &Path, key: &Path) -> Result<(Watch, fennec_tls::Server), String> {
        // Stamped before they are read: a write landing between is a
        // change the first look sees.
        let seen = [stamp(cert), stamp(key)];
        let (c, k) = read(cert, key)?;
        let server = serving(&c, &k)
            .map_err(|e| format!("{} and {}: {e}", cert.display(), key.display()))?;
        let watch = Watch {
            cert: cert.to_path_buf(),
            key: key.to_path_buf(),
            digest: digest(&c, &k),
            judged: seen,
            last: seen,
            unread: false,
            #[cfg(test)]
            panic_judging: false,
        };
        Ok((watch, server))
    }

    /// A look at the files, `wall` the clock their times are judged by:
    /// the pair read and judged where they changed and stand still.
    fn look(&mut self, wall: SystemTime, every: Duration) -> Looked {
        let seen = [stamp(&self.cert), stamp(&self.key)];
        let look = decide(&seen, &self.judged, &self.last, self.unread, wall, every);
        self.last = seen;
        match look {
            Look::Judge => self.judge(seen),
            Look::Unchanged | Look::Settling => Looked::Kept,
        }
    }

    /// The files read as they are, `seen`: served where they are a pair
    /// other than the one served, the one served kept where they are not --
    /// said in the log and counted once a change, never once a look: a
    /// look judges the same stamps again only where they could not be read.
    fn judge(&mut self, seen: Seen) -> Looked {
        let mut fresh = seen != self.judged;
        self.judged = seen;
        #[cfg(test)]
        if std::mem::take(&mut self.panic_judging) {
            panic!("a test's look, panicking once it marked a change judged");
        }
        let refused = match read(&self.cert, &self.key) {
            // An error reading says nothing of what the files hold -- a
            // process out of descriptors, a file renamed away as it was
            // opened -- so they are read again at every look until they
            // read.
            Err(e) => {
                self.unread = true;
                (e, "read again at each look until they read")
            }
            Ok((cert, key)) => {
                // Read at last: what they hold is said, though their
                // stamps are those the failure to read them was said for.
                fresh |= std::mem::take(&mut self.unread);
                let digest = digest(&cert, &key);
                if digest == self.digest {
                    return Looked::Kept;
                }
                // Parsed by rustls, which a panic would leave unsaid: one
                // is a pair that does not serve, its message in the log by
                // the hook.
                let parsed =
                    std::panic::catch_unwind(|| serving(&cert, &key)).unwrap_or_else(|_| {
                        Err(fennec_tls::Error::Config("reading them panicked".into()))
                    });
                match parsed {
                    Ok(server) => {
                        self.digest = digest;
                        crate::log!(
                            "--tls-cert {} and --tls-key {} changed: the pair they hold is \
                             served to the connections accepted from now on, those open \
                             keeping theirs",
                            self.cert.display(),
                            self.key.display()
                        );
                        #[cfg(any(unix, windows))]
                        super::warn_if_open(&self.key.to_string_lossy());
                        return Looked::Loaded(server);
                    }
                    Err(e) => (e.to_string(), "read again when they next change"),
                }
            }
        };
        if !fresh {
            return Looked::Kept;
        }
        let (e, again) = refused;
        crate::log!(
            "--tls-cert {} and --tls-key {} changed, and cannot be served: {e}. The pair \
             read before is served still; they are {again} (counted in /_metrics as a \
             failed reload)",
            self.cert.display(),
            self.key.display()
        );
        Looked::Failed
    }
}

/// A file's bytes, an error naming it.
fn file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn read(cert: &Path, key: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    Ok((file(cert)?, file(key)?))
}

/// A pair as a listener serves it: ALPN `http/1.1` alone, so a client
/// offering only `h2` is refused in the handshake rather than spoken to in
/// a protocol it did not ask for.
fn serving(cert: &[u8], key: &[u8]) -> Result<fennec_tls::Server, fennec_tls::Error> {
    Ok(fennec_tls::Server::from_pem(cert, key)?.alpn(&[b"http/1.1"]))
}

fn digest(cert: &[u8], key: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(cert);
    h.write_usize(cert.len());
    h.write(key);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::{decide, lock, Look, Reload, Renewal, Seen, Stamp, LOOK_EVERY};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime};

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// A file `ino` of `len` bytes, last changed at `changed`.
    fn file(ino: u64, len: u64, changed: u64) -> Option<Stamp> {
        Some(Stamp {
            file: (1, ino),
            len,
            modified: Some(at(changed)),
            changed: Some(at(changed)),
        })
    }

    const EVERY: Duration = Duration::from_secs(1);

    /// A change is judged once it has stood still for a look: by the look
    /// before, or by the files' own times. A copy in progress -- its length
    /// growing, look to look -- and a pair whose key is still to come are
    /// left until they stand.
    #[test]
    fn a_change_is_judged_once_it_has_stood_still() {
        let served: Seen = [file(1, 900, 100), file(2, 200, 100)];
        // Nothing moved: nothing to do.
        let look = decide(&served, &served, &served, false, at(5000), EVERY);
        assert_eq!(look, Look::Unchanged);

        // A certificate renewed hours before the first connection after
        // it: judged at once, never left for a second look.
        let renewed: Seen = [file(3, 910, 1000), file(4, 200, 1000)];
        let look = decide(&renewed, &served, &served, false, at(9000), EVERY);
        assert_eq!(look, Look::Judge);

        // A copy over the certificate in place, its first part written at
        // 2000: the same inode, a new length and time. Changed a moment
        // ago, it is left; the next look, a second on, sees it grown and
        // leaves it again; the one after sees it as it was and judges it.
        let copying: Seen = [file(1, 512, 2000), file(2, 200, 100)];
        let look = decide(&copying, &served, &served, false, at(2000), EVERY);
        assert_eq!(look, Look::Settling);
        let copied: Seen = [file(1, 905, 2001), file(2, 200, 100)];
        let look = decide(&copied, &served, &copying, false, at(2001), EVERY);
        assert_eq!(look, Look::Settling);
        let look = decide(&copied, &served, &copied, false, at(2002), EVERY);
        assert_eq!(look, Look::Judge);

        // A key missing a moment -- deleted before its new one is written
        // -- has no time of its own to stand on: judged once a look saw
        // it missing the look before.
        let gone: Seen = [file(1, 905, 3000), None];
        assert_eq!(
            decide(&gone, &served, &served, false, at(9000), EVERY),
            Look::Settling
        );
        assert_eq!(
            decide(&gone, &served, &gone, false, at(9001), EVERY),
            Look::Judge
        );

        // A clock set back puts the files' times ahead of it: judged at
        // the next look, never waited on until the clock catches up.
        let ahead: Seen = [file(5, 900, 50_000), file(6, 200, 50_000)];
        assert_eq!(
            decide(&ahead, &served, &served, false, at(9000), EVERY),
            Look::Settling
        );
        assert_eq!(
            decide(&ahead, &served, &ahead, false, at(9001), EVERY),
            Look::Judge
        );

        // A test's zero interval judges every change at once.
        assert_eq!(
            decide(&copying, &served, &served, false, at(2000), Duration::ZERO),
            Look::Judge
        );
    }

    /// Files that could not be read are read again at every look, though
    /// nothing about them moved: the error said nothing of what they hold.
    /// A pair that read and did not serve is read again only once they
    /// change.
    #[test]
    fn an_unread_pair_is_read_again_at_every_look() {
        let judged: Seen = [file(1, 900, 100), file(2, 200, 100)];
        assert_eq!(
            decide(&judged, &judged, &judged, true, at(9000), EVERY),
            Look::Judge
        );
        assert_eq!(
            decide(&judged, &judged, &judged, false, at(9000), EVERY),
            Look::Unchanged
        );
    }

    /// A pair's files in a directory of their own, removed with it.
    struct Pair(PathBuf);

    impl Pair {
        /// `tests/certs/server.pem` and its key, as `cert.pem` and `key.pem`.
        fn new(name: &str) -> Pair {
            let dir =
                std::env::temp_dir().join(format!("fennec-renewal-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let pair = Pair(dir);
            pair.renew("server");
            pair
        }

        fn cert(&self) -> PathBuf {
            self.0.join("cert.pem")
        }

        fn key(&self) -> PathBuf {
            self.0.join("key.pem")
        }

        /// `tests/certs/<name>.pem` and `<name>.key` renamed into place, as
        /// an atomic writer puts them: two new inodes on Unix. On Windows a
        /// file renamed into place keeps the creation time of the one it
        /// replaces (NTFS's tunnelling), and these are of the lengths they
        /// replace: a renewal is told there by its write time alone. So each
        /// is written, never copied -- a copy keeps its source's write time,
        /// which fixtures checked out in one tick share -- at a write time
        /// of its own (`written_apart`), as a renewal written weeks after
        /// the pair it replaces is.
        fn renew(&self, name: &str) {
            let certs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/certs");
            for (to, from) in [(self.cert(), "pem"), (self.key(), "key")] {
                let bytes = std::fs::read(certs.join(format!("{name}.{from}"))).unwrap();
                let next = to.with_extension("next");
                written_apart(&next, &bytes, &to);
                std::fs::rename(&next, &to).unwrap();
            }
        }
    }

    /// `bytes` written to `next` at a write time other than `replaced`'s:
    /// written again until the file system's clock gives it one. That
    /// clock moves in ticks -- 15.6 ms on Windows by default -- and a file
    /// written in the tick of the one it is renamed over would be that
    /// file's stamp there.
    fn written_apart(next: &Path, bytes: &[u8], replaced: &Path) {
        let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let was = modified(replaced);
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            std::fs::write(next, bytes).unwrap();
            if modified(next) != was {
                return;
            }
            assert!(
                Instant::now() < until,
                "the file system's clock stood still"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    impl Drop for Pair {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The changes read again so far: loaded, failed.
    fn reloads(r: &Renewal) -> (u64, u64) {
        let count = |why: Reload| r.reloads[why as usize].load(Ordering::SeqCst);
        (count(Reload::Loaded), count(Reload::Failed))
    }

    /// The pair in `pair`'s files, each accept waiting for its look as long
    /// as a loaded machine takes one: what an accept is served is what the
    /// look it began came to.
    fn watching(pair: &Pair) -> Arc<Renewal> {
        let r = Renewal::open(&pair.cert(), &pair.key()).unwrap();
        r.within(Duration::from_secs(60));
        r
    }

    /// A process at its thread limit begins no look: the accept that would
    /// have is served the pair it has, and the next look is due a second
    /// on, as after a look that ran -- neither at the next accept, which at
    /// the limit would ask for a thread at each, nor never, which a look
    /// left marked under way would make it. The thread is refused by a
    /// fault only a test build has (`refuse_look`).
    #[test]
    fn a_look_no_thread_can_be_made_for_is_begun_a_second_later() {
        let pair = Pair::new("no-thread");
        let r = watching(&pair);
        pair.renew("renewed");
        // The next accept looks, the files' times judged by a clock an
        // hour on: the look that sees the renewal reads it.
        r.look_at_next_accept(Duration::from_secs(3600));
        lock(&r.serving).refuse_look = true;
        let at = Instant::now();
        let _ = r.served(at);
        assert!(!lock(&r.serving).refuse_look, "no look was begun");
        assert!(
            !lock(&r.serving).looking,
            "a look no thread was made for is marked under way"
        );
        assert_eq!(reloads(&r), (0, 0));
        let _ = r.served(at + LOOK_EVERY - Duration::from_millis(1));
        assert_eq!(
            reloads(&r),
            (0, 0),
            "a look begun before the second was out"
        );
        let _ = r.served(at + LOOK_EVERY);
        assert_eq!(
            reloads(&r),
            (1, 0),
            "no look after one no thread was made for"
        );
    }

    /// The pair in `pair`'s files, every accept looking, after a look that
    /// panicked once it marked the pair renewed in them judged -- before it
    /// read them -- by a fault only a test build has (`panic_judging`).
    fn panicked_judging(pair: &Pair) -> Arc<Renewal> {
        let r = watching(pair);
        r.every(Duration::ZERO);
        pair.renew("renewed");
        lock(&r.files).panic_judging = true;
        let _ = r.served(Instant::now());
        assert!(!lock(&r.files).panic_judging, "the look judged nothing");
        assert!(r.files.is_poisoned(), "the look did not panic");
        assert_eq!(reloads(&r), (0, 0));
        r
    }

    /// A look that panics is over: its end is taken as any look's
    /// (`Renewal::look_now`), the accept that began it is served the pair
    /// it had, and the next look runs, through the lock the panic
    /// poisoned -- a renewal after it read and served.
    #[test]
    fn a_look_that_panics_is_over_and_the_next_one_runs() {
        let pair = Pair::new("panics");
        let r = panicked_judging(&pair);
        assert!(
            !lock(&r.serving).looking,
            "a look that panicked is marked under way still"
        );
        pair.renew("renewed");
        let _ = r.served(Instant::now());
        assert_eq!(reloads(&r), (1, 0), "no look after one that panicked");
    }

    /// The change a look panicked judging is read again at the next look,
    /// though nothing of the files moved since: marked judged and never
    /// read, it would be served only once they changed again. Read once,
    /// it is judged.
    #[test]
    fn a_change_a_look_panicked_judging_is_read_again() {
        let pair = Pair::new("judging");
        let r = panicked_judging(&pair);
        let _ = r.served(Instant::now());
        assert_eq!(
            reloads(&r),
            (1, 0),
            "a change a look panicked judging was never read"
        );
        let _ = r.served(Instant::now());
        assert_eq!(reloads(&r), (1, 0), "read again once read");
    }
}
