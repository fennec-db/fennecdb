//! `fennec-server --archive-to <dir>`: the server archives its own stream.
//!
//! An archive was a second process, `fennec archive`, following the server
//! over HTTP: a replication token for it to send, a listener it could reach,
//! a connection slot, and a second machine or container to run it in. Here a
//! thread of the server's, `fennec-archive`, follows the stream the server
//! serves a replica -- `fennec_http::replication::serve_self`, the same code
//! as `GET /_replication`'s, the same images pinned and the same records
//! read off the file once the ring let go of them -- over a loopback socket
//! pair the server makes itself ([`pair`]), with no token and no listener,
//! into the directory with `fennec archive`'s own code
//! (`Archive::follow_on`): the same files, read by the same `fennec
//! restore`, `verify` and `prune`. An image of the live database is taken
//! on a second pair beside it once one is due -- the writes since the last
//! outweighing it, or `--archive-image-every` passed -- so that it never
//! holds the writes' segments up.
//!
//! A directory archive fences nothing: a write is answered whatever the
//! archive does, and the archive takes it once its disk does
//! (docs/design/replication.md#the-server-archives-itself). It stops in the
//! one shutdown, after the database's last writes reached its disk and the
//! archive took them, its last segment synced ([`start`]).

use fennec_archive::archive::{Archive, Own};
use fennec_archive::seal::Key;
use fennec_core::prelude::*;
use fennec_http::replication::{self, Asking, Feed, Receiver};
use std::io;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// `--archive-image-every`'s default: Litestream's snapshot interval
/// ("Defaults to `24h`"), the longest a restore replays writes for once
/// they stop outweighing the last image.
pub const IMAGE_EVERY: Duration = Duration::from_secs(24 * 3600);

/// How long the shutdown waits, from its start, for the archive to take
/// the writes the database synced as it began, as the mirror's wait counts
/// (`mirror::STOP_WAIT`): the stream sends them as soon as they are on
/// disk, a loopback copy, and the archive writes them where it writes the
/// rest. Past it the archive stops where it stands, and the server's next
/// start sends it the rest from the file.
const CATCH_UP: Duration = Duration::from_secs(4);

/// How long, past [`CATCH_UP`] or once the archive caught up, the shutdown
/// waits for its thread to sync its last segment and end: its stream is cut
/// first, so it is the segment's fsync.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// How many connections to the pair's listener are looked at for the
/// server's own before the pair is given up ([`pair`]): another process
/// that connected first is closed, never served.
const PAIR_TRIES: usize = 16;

/// What `--archive-to` and the flags beside it were given.
pub struct ArchiveTo {
    pub dir: PathBuf,
    /// `--archive-key-file`'s, or `FENNEC_KEY_FILE`'s: the archive sealed.
    pub key: Option<Key>,
    pub image_every: Duration,
    pub keep: Option<Duration>,
}

/// `90s`, `30m`, `6h`, `7d`: `fennec archive`'s durations, read alike.
pub fn duration(v: &str) -> Option<Duration> {
    let (n, unit) = v.split_at(v.len().checked_sub(1)?);
    let n: u64 = n.parse().ok().filter(|&n| n > 0)?;
    let secs = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    Some(Duration::from_secs(n.checked_mul(secs)?))
}

/// A connected pair of loopback sockets: a listener on a port the system
/// picks, the server's own connection to it, and the end it accepts, held
/// to the address that connection was bound to -- a connection another
/// process made to the port first is closed, never served -- and the
/// listener closed as this returns. The stream's end first.
pub fn pair() -> io::Result<(TcpStream, TcpStream)> {
    pair_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)
}

/// [`pair`] on `listener`, which it closes.
fn pair_on(listener: TcpListener) -> io::Result<(TcpStream, TcpStream)> {
    let ours = TcpStream::connect(listener.local_addr()?)?;
    let want = ours.local_addr()?;
    for _ in 0..PAIR_TRIES {
        let (theirs, from) = listener.accept()?;
        if from == want {
            // Each message goes out as it is flushed, never held for an
            // acknowledgement: a write's batch is small, and a loopback
            // round trip under Nagle's rule waited on the delayed one.
            ours.set_nodelay(true)?;
            theirs.set_nodelay(true)?;
            return Ok((theirs, ours));
        }
    }
    Err(io::Error::other(
        "the archive's loopback pair: other connections came to its port first",
    ))
}

/// The streams the archive reads now, each cut at the shutdown; the stop
/// flag beside them, so a stream opened as the shutdown cuts the others
/// is cut as it is opened. A bucket's archive's too (`bucket_home`).
pub(crate) struct Cuts {
    /// Each stream's two ends: the archive's, which its `Receiver` holds,
    /// and a handle on the server's, which `serve_self` writes to.
    open: Mutex<Vec<(Arc<TcpStream>, TcpStream)>>,
    stop: AtomicBool,
}

impl Cuts {
    pub(crate) fn new() -> Cuts {
        Cuts {
            open: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        }
    }

    /// Every stream open now cut, the archive going on: a bucket's archive
    /// asks its stream again from what the bucket holds once a put failed.
    pub(crate) fn cut_open(&self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        for ends in open.iter() {
            cut(ends);
        }
    }

    /// `rx`'s socket and `theirs`, the server's end of it, kept to be cut;
    /// those the archive let go of forgotten.
    fn hold(&self, rx: &Receiver, theirs: TcpStream) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|(s, _)| Arc::strong_count(s) > 1);
        let ends = (rx.handle(), theirs);
        // Under the lock the shutdown cuts under: either it sees this
        // stream, or this sees its flag.
        if self.stop.load(Ordering::SeqCst) {
            cut(&ends);
        }
        open.push(ends);
    }

    /// Stops the archive: its flag, then every stream it reads cut, so a
    /// read waiting on one returns at once.
    pub(crate) fn stop(&self) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        self.stop.store(true, Ordering::SeqCst);
        for ends in open.iter() {
            cut(ends);
        }
    }
}

/// Both ends of a stream shut: the server's first, whose end of the
/// connection reaches the archive's read as the end of the stream on every
/// system. On Windows a read waiting on a socket goes on waiting when that
/// socket is shut (`SD_RECEIVE` changes nothing a waiting `recv` sees), so
/// the archive's own end cut alone held its thread past the shutdown's
/// wait there; on Linux and macOS it returns at once.
fn cut((ours, theirs): &(Arc<TcpStream>, TcpStream)) {
    let _ = theirs.shutdown(Shutdown::Both);
    let _ = ours.shutdown(Shutdown::Both);
}

/// A stream of the server's own, as `asking` asks it: a pair, its server's
/// end fed by `serve_self` on a thread of its own, which ends as the
/// archive's end goes away.
pub(crate) fn own_stream(
    db: &Arc<RwLock<Database>>,
    feed: &Arc<Feed>,
    cuts: &Cuts,
    asking: Asking,
) -> io::Result<Receiver> {
    let (theirs, ours) = pair()?;
    let held = theirs.try_clone()?;
    let (db, feed) = (Arc::clone(db), Arc::clone(feed));
    std::thread::Builder::new()
        .name("fennec-archive-feed".into())
        .spawn(move || replication::serve_self(theirs, &db, &feed, asking))?;
    let rx = Receiver::of_own(ours)?;
    cuts.hold(&rx, held);
    Ok(rx)
}

/// Starts the archive's thread, `fennec-archive`, into `to.dir` -- made
/// here, as the user the server runs as -- and the shutdown's wait for it.
/// An archive that cannot go on -- another database's line in the
/// directory, a key that opens none of it, a panic -- stops the server, exit
/// code 1, through the one shutdown, as `--follow`'s mirror does: a server
/// answering with an archive that no longer moves would say so only once,
/// in its log.
pub fn start(to: ArchiveTo, db: Arc<RwLock<Database>>, feed: Arc<Feed>) -> io::Result<()> {
    let shown = to.dir.display().to_string();
    let archive = Archive::with_key(&to.dir, to.key)?;
    let own = Arc::new(Own::new(to.image_every, to.keep));
    let cuts = Arc::new(Cuts::new());
    let (done, stopped) = mpsc::channel::<bool>();
    {
        let (own, cuts, db, shown) = (
            Arc::clone(&own),
            Arc::clone(&cuts),
            Arc::clone(&db),
            shown.clone(),
        );
        std::thread::Builder::new()
            .name("fennec-archive".into())
            .spawn(move || {
                // First, so that it is dropped last, an unwind's drops
                // before it.
                let mut ending = Ending {
                    dir: shown.clone(),
                    done: Some(done),
                    ended: None,
                };
                let open = |a: Asking| own_stream(&db, &feed, &cuts, a);
                let report = |line: &str| fennec_http::log!("archive {shown}: {line}");
                ending.ended = Some(archive.follow_on(&open, Some(&own), &cuts.stop, &report));
            })?;
    }
    crate::durability::before_shutdown(move |began| {
        stop_archive(&db, &own, &cuts, &stopped, &shown, began)
    });
    Ok(())
}

/// The shutdown's part: the database's writes onto its disk, so its stream
/// sends them; the archive waited for until it holds them ([`CATCH_UP`]
/// from the shutdown's start); then stopped, its streams cut, and waited
/// for as it syncs its last segment ([`STOP_WAIT`]).
fn stop_archive(
    db: &RwLock<Database>,
    own: &Own,
    cuts: &Cuts,
    stopped: &mpsc::Receiver<bool>,
    dir: &str,
    began: Instant,
) {
    // As the syncer flushes: the fsync after the lock, a failure the
    // database's.
    let (target, flushed) = {
        let mut g = db.write().unwrap_or_else(|e| e.into_inner());
        (g.change_seq(), g.flush())
    };
    match flushed {
        Ok(Some(durability)) => {
            if let Err(e) = durability() {
                fennec_http::log!("sync error: {e}");
                db.write().unwrap_or_else(|e| e.into_inner()).fail(&e);
            }
        }
        Ok(None) => {}
        Err(e) => fennec_http::log!("sync error: {e}"),
    }
    let caught_up = began + CATCH_UP;
    let mut ended = false;
    while own.at() < target && Instant::now() < caught_up {
        match stopped.recv_timeout(Duration::from_millis(10)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => {
                ended = true;
                break;
            }
        }
    }
    let at = own.at();
    if at < target && !ended {
        fennec_http::log!(
            "archive {dir}: at change {at} of the database's {target} as the server stops; \
             its next start sends the archive the rest"
        );
    }
    cuts.stop();
    if ended {
        return;
    }
    match stopped.recv_timeout(STOP_WAIT) {
        Err(mpsc::RecvTimeoutError::Timeout) => fennec_http::log!(
            "archive {dir}: still writing at change {} as the server exits",
            own.at()
        ),
        Ok(true) => fennec_http::log!("archive {dir}: stopped at change {}, synced", own.at()),
        // Its error -- a last sync that failed among them -- said by
        // `Ending`, which exits 1.
        Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
    }
}

/// How the archive's thread ends: a guard that runs on an unwind too. Its
/// end before a stop asked for -- an error it cannot go on past, or a
/// panic -- stops the server, exit code 1.
struct Ending {
    dir: String,
    /// Told whether it ended `Ok`: only then did its last session sync.
    done: Option<mpsc::Sender<bool>>,
    ended: Option<io::Result<()>>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        let failed = !matches!(self.ended, Some(Ok(())));
        // The code first, before the wait is let go, as the mirror's: a
        // shutdown already waiting exits as soon as it is.
        if failed {
            crate::durability::exit_with(crate::exit::Code::Failed);
        }
        match &self.ended {
            Some(Ok(())) => {}
            Some(Err(e)) => fennec_http::log!("archive {}: stopped: {e}", self.dir),
            None => fennec_http::log!("archive {}: stopped: its thread panicked", self.dir),
        }
        if let Some(done) = self.done.take() {
            let _ = done.send(!failed);
        }
        if failed {
            crate::durability::request_shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The durations `fennec archive` reads, read alike, and nothing else:
    /// a unit, a number past zero, no overflow.
    #[test]
    fn durations_are_fennec_archives() {
        assert_eq!(duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(duration("24h"), Some(IMAGE_EVERY));
        assert_eq!(duration("7d"), Some(Duration::from_secs(7 * 86_400)));
        for refused in ["", "0s", "5", "1w", "-1h", "1.5h", "99999999999999999999d"] {
            assert_eq!(duration(refused), None, "{refused}");
        }
    }

    /// The pair's ends reach each other, and nothing else is served: a
    /// connection made to the port first is closed, the server's own taken.
    /// Mutation: the accepted end not held to the connecting one's address
    /// hands the stream to the first connection.
    #[test]
    fn a_pair_is_its_two_ends() {
        use std::io::{Read, Write};
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut first = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut theirs, mut ours) = pair_on(listener).unwrap();
        assert_eq!(theirs.peer_addr().unwrap(), ours.local_addr().unwrap());
        theirs.write_all(b"ping").unwrap();
        let mut got = [0u8; 4];
        ours.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");
        // The first was closed, never served.
        first
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert!(matches!(first.read(&mut got), Ok(0) | Err(_)));
    }
}
