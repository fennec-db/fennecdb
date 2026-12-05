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
use std::time::{Duration, Instant, SystemTime};

/// The time between two looks at the files at most: a stat of each a
/// second on the accept loop's thread, while connections come, and none
/// while none does.
pub const LOOK_EVERY: Duration = Duration::from_secs(1);

/// What one file is, its links followed. Two stamps differ wherever its
/// bytes may have: another file (a rename, a link retargeted), a length,
/// a time. Its metadata changing alone -- a `touch`, a `chmod` -- moves
/// it too, and the bytes read then are the pair served: nothing is loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// Its device and inode on Unix; on Windows, which std names no file
    /// index for, its creation time.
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

/// The pair a listener serves, the files it is read from, and what was
/// last seen of them: behind [`super::Tls`]'s lock, which the accept loops
/// alone take.
pub(crate) struct Watch {
    cert: PathBuf,
    key: PathBuf,
    /// What a connection accepted now is served.
    pub(crate) server: fennec_tls::Server,
    /// The served pair's bytes, hashed: a change that leaves them as they
    /// were loads nothing and counts nothing.
    digest: u64,
    judged: Seen,
    last: Seen,
    unread: bool,
    /// [`LOOK_EVERY`] unless a test asks for less.
    pub(crate) every: Duration,
    /// When the next look is due.
    pub(crate) next: Instant,
}

impl Watch {
    /// The pair in `cert` and `key`, refused -- naming the file -- where
    /// either cannot be read or parsed or the key is not the certificate's.
    pub(crate) fn open(cert: &Path, key: &Path) -> Result<Watch, String> {
        // Stamped before they are read: a write landing between is a
        // change the first look sees.
        let seen = [stamp(cert), stamp(key)];
        let (c, k) = read(cert, key)?;
        let server = serving(&c, &k)
            .map_err(|e| format!("{} and {}: {e}", cert.display(), key.display()))?;
        Ok(Watch {
            cert: cert.to_path_buf(),
            key: key.to_path_buf(),
            server,
            digest: digest(&c, &k),
            judged: seen,
            last: seen,
            unread: false,
            every: LOOK_EVERY,
            next: Instant::now() + LOOK_EVERY,
        })
    }

    /// A look at the files at `now`, the next one due [`Watch::every`]
    /// after; the pair read and judged where they changed and stand still.
    #[cold]
    #[inline(never)]
    pub(crate) fn look(&mut self, now: Instant, counts: &[AtomicU64; 2]) {
        self.next = now.checked_add(self.every).unwrap_or(now);
        let seen = [stamp(&self.cert), stamp(&self.key)];
        let look = decide(
            &seen,
            &self.judged,
            &self.last,
            self.unread,
            SystemTime::now(),
            self.every,
        );
        self.last = seen;
        if look == Look::Judge {
            self.judge(seen, counts);
        }
    }

    /// The files read as they are, `seen`: served where they are a pair
    /// other than the one served, the one served kept where they are not --
    /// said in the log and counted once a change, never once a look: a
    /// look judges the same stamps again only where they could not be read.
    fn judge(&mut self, seen: Seen, counts: &[AtomicU64; 2]) {
        let fresh = seen != self.judged;
        self.judged = seen;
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
                self.unread = false;
                let digest = digest(&cert, &key);
                if digest == self.digest {
                    return;
                }
                // Parsed by rustls on the accepting thread, which a panic
                // would end, and every connection with it: one is a pair
                // that does not serve, its message in the log by the hook.
                let parsed =
                    std::panic::catch_unwind(|| serving(&cert, &key)).unwrap_or_else(|_| {
                        Err(fennec_tls::Error::Config("reading them panicked".into()))
                    });
                match parsed {
                    Ok(server) => {
                        self.server = server;
                        self.digest = digest;
                        counts[Reload::Loaded as usize].fetch_add(1, Ordering::Relaxed);
                        crate::log!(
                            "--tls-cert {} and --tls-key {} changed: the pair they hold is \
                             served to the connections accepted from now on, those open \
                             keeping theirs",
                            self.cert.display(),
                            self.key.display()
                        );
                        return;
                    }
                    Err(e) => (e.to_string(), "read again when they next change"),
                }
            }
        };
        if fresh {
            let (e, again) = refused;
            counts[Reload::Failed as usize].fetch_add(1, Ordering::Relaxed);
            crate::log!(
                "--tls-cert {} and --tls-key {} changed, and cannot be served: {e}. The pair \
                 read before is served still; they are {again} (counted in /_metrics as a \
                 failed reload)",
                self.cert.display(),
                self.key.display()
            );
        }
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
    use super::{decide, Look, Seen, Stamp};
    use std::time::{Duration, SystemTime};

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
}
