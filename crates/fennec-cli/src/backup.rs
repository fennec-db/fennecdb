//! `fennec backup`, `fennec archive`, `fennec restore` -- a running server's
//! database taken whole, its writes kept, and a file rebuilt from both as it
//! stood at a moment. They speak the replication stream, so the server needs
//! `--replication-token`.

mod bucket;

use crate::exit::{self, Code};
use crate::stop::{on_signals, STOP};
use fennec_abi::given;
use fennec_archive::archive::{self, Archive, Target};
use fennec_archive::node_archive::{self, NodeArchive};
use fennec_archive::seal::Key;
use fennec_http::replication::Upstream;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Each command's help, made of the parts below that it reads: a command's
// `--help` names the flags it takes alone, as its dump in
// `integrations/api-golden/cli-fennec.json` holds them. One help shared by
// the six showed, and so froze, every flag on each -- `fennec key
// --to-change`, `fennec verify --tls-ca` -- which those took and ignored.
const BACKUP: &str = r#"
usage: fennec backup <primary> <file.fennec | archive-dir> [--token <t>] [--force]
                     [--key-file <path>] [--tls-ca <pem>]
       fennec backup <primary> <s3://bucket/prefix/name.fennec | s3://bucket/prefix>
                     [--s3-endpoint <url>]  [the same]

  The database as it stands, taken while the server runs: into a file that
  opens as a database of its own, or into an archive of the same database
  as a base image a restore can start from; one of another database, or
  sealed where this backup is not, is refused. In a bucket, a name ending
  in .fennec is one object, created once and never written over; a prefix
  is a line, which the image goes into.
"#;

const ARCHIVE: &str = r#"
usage: fennec archive <primary> <archive-dir | s3://bucket/prefix> [--token <t>]
                      [--image-every <1h>] [--keep <7d>] [--key-file <path>]
                      [--tls-ca <pem>] [--s3-endpoint <url>] [--archive-every <1s>]
       fennec archive --tenants <node> <root-dir | s3://bucket/prefix>
                      [--node-moved]  [the same]

  Keeps every write that reaches the primary's disk, with when it was made,
  until interrupted; starts with a base image, and takes one of its own end
  every --image-every (1h unless given) without asking the primary, so a
  restore replays at most that much; with --keep, lets go of what no
  restore within it needs. A primary restored to an earlier moment is
  refused at or before the archive's end, where its writes would land
  among the archive's, and another database wherever it stands: an archive
  holds one; archive it into a directory of its own.

  Into a bucket, the archive is a line of objects under the prefix, never
  overwritten, written by one writer at a time: this archiver holds the
  line once its last writer ended or went silent (33 s), and waits as a
  standby while another holds it, asking it nothing. Its writes are put
  every --archive-every (1s unless given; a busy database's PUT a second
  is about $13 a month on S3, $1.34 at 10s), rolled up every ten minutes;
  interrupted, it ends its hold so the next writer takes the line at once.
  An archive into a directory syncs its writes every 250 ms and takes no
  --archive-every.
"#;

const RESTORE: &str = r#"
usage: fennec restore <archive-dir | sealed-file | s3://bucket/prefix[/name.fennec]>
                      <out.fennec> [--to <time> | --to-change <n>] [--force]
                      [--key-file <path>] [--s3-endpoint <url>]
       fennec restore --tenants <root-dir | s3://bucket/prefix> <out-dir> [--to <time>]
                      [--key-file <path>] [--s3-endpoint <url>]

  The database as it stood at <time>, which names its zone
  (2026-09-22T10:15:00Z, or +03:00 for the Z), or after change <n>, or at
  the archive's end: the latest image at or before that point and the
  writes after it. A backup file sealed with a key, given in place of the
  archive, is opened with that key, whole: it holds one moment. A tenant's
  line of a node's root in a bucket (s3://bucket/prefix/<tenant>) is
  restored as any line is, said first where a later line of the tenant
  began.
"#;

const PRUNE: &str = r#"
usage: fennec prune [--tenants] <archive-dir | root-dir | s3://bucket/prefix> --keep <7d>
                    [--key-file <path>] [--s3-endpoint <url>]

  What `archive --keep` lets go of, done once: the images before the
  newest one taken by the start of the window and the segments before the
  oldest image kept -- as on a copy synced elsewhere. In a bucket, also
  the lease's records of writers that are over; with --tenants, every
  line of the root, and the root's own, never a record a reader needs.
"#;

const VERIFY: &str = r#"
usage: fennec verify [--tenants] <archive-dir | root-dir | file.fennec | s3://bucket/prefix>
                     [--key-file <path>] [--s3-endpoint <url>]

  Reads the archive as a restore would: every image opens at its change,
  the segments run on with none missing, a restore to the end opens; says
  from when to when it can restore, and exits 1 when it cannot. Given a
  database file, holds every record of it to its checksum -- the image's
  and those before the point the file was synced to, which an open reads
  unchecked, the sync log's writes put back as an open would -- and exits 1
  naming the first that fails; on a file no server is writing, whose last
  record a write in flight would show cut short. In a bucket, fetches the
  line's oldest image, its newest, every write after the oldest and the
  image each gap among them ends at, into the system's temporary
  directory, and checks them as a directory's.
"#;

const KEY: &str = r#"
usage: fennec key <key-file>

  Writes a new key into <key-file>, 64 hexadecimal digits, readable by its
  owner alone, and never over a file there already. With it an archive's
  images, segments and history, and a backup, are encrypted and
  authenticated (ChaCha20-Poly1305): a byte changed, a file cut short or
  the wrong key is refused, never read. Keep the key apart from the
  archive: without it nothing can be restored.
"#;

const PRIMARY: &str = r#"
  <primary> is its HTTP address, http://host:port -- https://host:port for
  one serving HTTPS, its certificate held to Mozilla's roots or to
  --tls-ca <pem>'s CAs in their place -- and <t> its --replication-token
  (also read from FENNEC_REPLICATION_TOKEN; set and empty, it is unset). An
  empty --token is refused.
"#;

const SEALED: &str = r#"
  --key-file <path>  the key `fennec key` wrote (or FENNEC_KEY_FILE): the
            archive's files, or the backup file, sealed with it. An empty
            key file, from either, is refused.
"#;

const FORCE: &str = r#"
  --force   write over a file there already, which is refused without it
            (exit 2): a database is never replaced unasked. One a server or
            an app has open is refused either way.
"#;

const TENANTS_ARCHIVE: &str = r#"
  --tenants every tenant of a --dir node <node> (fennec-server --dir
            --replication-token), each an archive of its own under
            <root-dir>/<tenant>/, over one connection to the node however
            many tenants it holds: a tenant made there is archived from its
            first image; one deleted or moved to another node is no longer
            followed, its archive kept and noted gone, and noted back where
            it comes back. A tenant whose copy no longer leads from its
            archive -- restored to an earlier moment, or made again under
            its name -- has its line so far moved aside to
            <root-dir>/<tenant>.<history> and a new one begun.
            --image-every and --keep apply to each line. Each directory is
            an archive that restore, verify and prune read alone, or every
            one of them with their own --tenants.

            Into a bucket, the prefix is the node's root: a tenant's line
            at prefix/<tenant>, a later one at prefix/<tenant>.000002 and
            on, each a line that restore, verify and prune read alone. One
            archiver holds the root at a time, another waiting as a
            standby; an idle tenant costs no request. Images that come on
            the stream wait in $TMPDIR for their puts, 4 GiB at most and
            one image.

            A root follows one node: an archiver given another address
            than the one the root's last archiver followed archives
            nothing and exits 2, naming both -- another node's tenants
            would take the place of those the root holds, their lines ended
            or noted gone.
  --node-moved the node now answers at the address given -- moved, or
            named anew: the root follows it there. Given to one archiver
            started after the move, every other one of the node stopped,
            until it says it holds the root (holding generation).
"#;

const TENANTS_READ: &str = r#"
  --tenants every archive of a node's tenants kept under <root-dir>, or
            in the root at s3://bucket/prefix (fennec archive --tenants),
            the lines moved aside or numbered too.
"#;

const TENANTS_RESTORE: &str = r#"
            Writes <out-dir>/<tenant>.fennec for each tenant the node held
            at that moment, from the line that began last by then -- a
            directory a node serves (fennec-server --dir) -- passes over a
            tenant gone then or archived only after, and fails on one whose
            moment the archive's keeping let go of. Never over a file there
            already, and to a moment alone: a change is one database's.
"#;

const BUCKET: &str = r#"
  s3://bucket/prefix is an S3-compatible bucket: AWS S3, Cloudflare R2,
  MinIO, SeaweedFS. --s3-endpoint <url> names a store other than AWS
  (else, or where it is empty, AWS_ENDPOINT_URL_S3, then AWS_ENDPOINT_URL),
  reached path-style, https:// or, said once, plain http:// -- never with a
  session token to another machine. The key pair is AWS_ACCESS_KEY_ID and
  AWS_SECRET_ACCESS_KEY (AWS_SESSION_TOKEN with it), else the container's
  (AWS_CONTAINER_CREDENTIALS_RELATIVE_URI or _FULL_URI, on ECS, Fargate
  and EKS Pod Identity); the region AWS_REGION or AWS_DEFAULT_REGION. A
  store that does not honour If-None-Match: * is refused before anything
  is written.
"#;

const DURATION: &str = r#"
  A duration is a number and s, m, h or d: 90s, 30m, 6h, 7d; 36500d at most.
"#;

// The family named in each help: the desktop app's build reads `fennec
// verify` in `fennec backup --help` to know a shell has its backups
// (integrations/studio-desktop/scripts/get-server.sh).
const KIN: &str = r#"
  Each of fennec backup, fennec archive, fennec restore, fennec prune,
  fennec verify and fennec key says its own flags with --help.
"#;

/// The help of `command`, one of the six: its own flags alone.
fn usage(command: &str) -> String {
    let parts: &[&str] = match command {
        "backup" => &[BACKUP, PRIMARY, SEALED, FORCE, BUCKET, KIN],
        "archive" => &[
            ARCHIVE,
            PRIMARY,
            SEALED,
            TENANTS_ARCHIVE,
            BUCKET,
            DURATION,
            KIN,
        ],
        "restore" => &[
            RESTORE,
            SEALED,
            FORCE,
            TENANTS_READ,
            TENANTS_RESTORE,
            BUCKET,
            KIN,
        ],
        "prune" => &[PRUNE, SEALED, TENANTS_READ, BUCKET, DURATION, KIN],
        "verify" => &[VERIFY, SEALED, TENANTS_READ, BUCKET, KIN],
        _ => &[KEY, KIN],
    };
    parts.concat()
}

/// Whether `command` reads `flag`: any other is refused as unknown (2),
/// never taken and ignored.
fn reads(command: &str, flag: &str) -> bool {
    match flag {
        "-h" | "--help" => true,
        "--key-file" => command != "key",
        "--token" | "--tls-ca" => matches!(command, "backup" | "archive"),
        "--force" => matches!(command, "backup" | "restore"),
        "--tenants" => matches!(command, "archive" | "restore" | "prune" | "verify"),
        "--to" | "--to-change" => command == "restore",
        "--image-every" | "--archive-every" | "--node-moved" => command == "archive",
        "--keep" => matches!(command, "archive" | "prune"),
        "--s3-endpoint" => command != "key",
        _ => false,
    }
}

/// How many arguments `command` takes, and what they are, for its refusal.
fn arguments(command: &str, tenants: bool) -> (usize, &'static str) {
    match (command, tenants) {
        ("key", _) => (1, "the file to write the key into"),
        ("archive", true) => (2, "the node and the root directory or s3://bucket/prefix"),
        ("verify" | "prune", true) => (1, "the root directory or s3://bucket/prefix"),
        ("restore", true) => (
            2,
            "the root directory or s3://bucket/prefix and the directory to restore into",
        ),
        ("verify" | "prune", false) => (1, "the archive's directory"),
        _ => (2, "two arguments"),
    }
}

/// Writes `text` into a new file only its owner can read: a DACL on Windows.
fn write_private(path: &str, text: &str) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    #[cfg(windows)]
    fennec_http::owner_only::options(&mut opts);
    let mut f = opts.open(path)?;
    #[cfg(windows)]
    fennec_http::owner_only::restrict(&f)?;
    std::io::Write::write_all(&mut f, text.as_bytes())?;
    f.sync_all()
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    exit::now(Code::Refused);
}

/// Whether `v`, a time `time::parse` read, says its zone: a `Z` at its end,
/// or an offset, which stands past the date's own `-`s as the parser reads
/// one.
fn names_zone(v: &str) -> bool {
    let v = v.trim();
    v.ends_with(['Z', 'z']) || v.chars().skip(10).any(|c| matches!(c, '+' | '-'))
}

/// What the file at `path` begins with, as many bytes as say what it is: a
/// database, or a sealed file.
fn first_of(path: &str) -> std::io::Result<Vec<u8>> {
    let mut first = Vec::new();
    let file = std::fs::File::open(path)?;
    std::io::Read::read_to_end(&mut std::io::Read::take(file, 8), &mut first)?;
    Ok(first)
}

/// Runs `fennec backup|archive|restore ...`; the return value is the process
/// exit code. The whole line is read, and every refusal of it -- a flag not
/// the command's or wanting a value it lacks, the arguments, a flag the
/// command needs, the primary's address and token, a sealed backup's key --
/// comes before anything a flag names is read, made or opened, and before
/// a lock is taken: only a file there already, which a backup or a restore
/// writes over with `--force` alone, is asked about under its lock.
pub fn main(command: &str, args: &[String]) -> Code {
    let mut positional = Vec::new();
    let mut token: Option<String> = None;
    let mut target = Target::End;
    // The flag that gave it.
    let mut moment: Option<&str> = None;
    let mut every = Duration::from_secs(3600);
    // `--archive-every`: a bucket's alone, refused with a directory.
    let mut put_every: Option<Duration> = None;
    let mut node_moved = false;
    let mut keep: Option<Duration> = None;
    let mut key_file: Option<String> = None;
    // Asked for by the flag, which says the file named is sealed: the
    // variable, which a machine sets for its archives, says nothing of one.
    let mut key_asked = false;
    let mut tenants = false;
    let mut force = false;
    // Read once the line is: as it was read, `--tls-ca --help <no such
    // flag>` read a file named `--help` before the flag after it was refused.
    let mut tls_ca: Option<String> = None;
    let mut s3_endpoint: Option<String> = None;
    let mut i = 0;
    let next = |i: &mut usize, flag: &str| -> String {
        *i += 1;
        let whose = format!("fennec {command}");
        given::value(args, *i, flag, &whose, |w| reads(command, w)).unwrap_or_else(|e| fail(&e))
    };
    while i < args.len() {
        let flag = args[i].as_str();
        if flag.starts_with('-') && !reads(command, flag) {
            fail(&format!("unknown option: {flag}\n{}", usage(command)));
        }
        if let Some(refused) = given::again(args, i, &[given::ONE_CA]) {
            fail(&refused);
        }
        match flag {
            "--token" => token = Some(next(&mut i, "--token")),
            "--tenants" => tenants = true,
            "--node-moved" => node_moved = true,
            "--force" => force = true,
            "--key-file" => {
                key_file = Some(next(&mut i, "--key-file"));
                key_asked = true;
            }
            "--tls-ca" => tls_ca = Some(next(&mut i, "--tls-ca")),
            "--s3-endpoint" => s3_endpoint = Some(next(&mut i, "--s3-endpoint")),
            // A restore stops at one moment: of two the later was taken,
            // the other said nowhere.
            "--to" | "--to-change" if moment.is_some_and(|m| m != flag) => {
                fail("--to and --to-change: pick one")
            }
            "--to" | "--to-change" if moment.is_some() => fail(&format!(
                "{flag} a second time: a restore stops at one moment"
            )),
            "--to" => {
                moment = Some(flag);
                let v = next(&mut i, "--to");
                match fennec_core::time::parse(&v) {
                    // Read as UTC, a time typed from the clock on the wall
                    // was hours off: east of UTC the copy still held the
                    // mistake, west of it it lacked what came before one,
                    // and both exited 0.
                    Ok(_) if !names_zone(&v) => fail(&format!(
                        "--to {v} names no zone: end it with Z for UTC, or with an offset, +03:00"
                    )),
                    Ok(ms) if ms >= 0 => target = Target::Time(ms as u64),
                    _ => fail(&format!(
                        "--to expects a time like 2026-09-22T10:15:00Z, got `{v}`"
                    )),
                }
            }
            "--to-change" => {
                moment = Some(flag);
                let v = next(&mut i, "--to-change");
                match v.parse() {
                    Ok(n) => target = Target::Change(n),
                    Err(_) => fail(&format!("--to-change expects a number, got `{v}`")),
                }
            }
            "--image-every" => {
                let v = next(&mut i, "--image-every");
                every = given::duration("--image-every", "1h", &v).unwrap_or_else(|e| fail(&e));
            }
            "--archive-every" => {
                let v = next(&mut i, "--archive-every");
                let d = given::duration("--archive-every", "1s or 10s", &v);
                put_every = Some(d.unwrap_or_else(|e| fail(&e)));
            }
            "--keep" => {
                let v = next(&mut i, "--keep");
                let d = given::duration("--keep", "7d", &v);
                keep = Some(d.unwrap_or_else(|e| fail(&e)));
            }
            "-h" | "--help" => {
                println!("{}", usage(command));
                return Code::Ok;
            }
            // `"$DIR"` with DIR unset: an archive into it was asked for again
            // for ever, `connecting again` its only word.
            "" => fail(&format!(
                "an argument of `fennec {command}` is empty -- a variable given it unset?"
            )),
            other if other.starts_with('-') => unreachable!("{other}: refused above"),
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    // The variables, where the command reads the flag and was given none. Set
    // and empty the token's is unset, as an environment file leaves a line it
    // does not use: the primary's ask for its token is then said here.
    if reads(command, "--token") {
        token =
            token.or_else(|| given::token("FENNEC_REPLICATION_TOKEN").unwrap_or_else(|e| fail(&e)));
    }
    if reads(command, "--key-file") {
        key_file =
            key_file.or_else(|| given::variable("FENNEC_KEY_FILE").unwrap_or_else(|e| fail(&e)));
    }
    // `restore --tenants` writes no tenant's file over one there already,
    // forced or not.
    if force && tenants {
        fail(
            "--force writes one database's restore over a file there already: `restore \
             --tenants` writes no tenant's file over one, forced or not",
        );
    }
    // A change is one database's: the tenants' are restored to a moment.
    // Refused here, with the line, before the directory to restore into is
    // made.
    if tenants && matches!(target, Target::Change(_)) {
        fail("--to-change names one database's change: a node's tenants are restored to a moment (--to)");
    }
    // The root's binding to its node is a node archive's: one database's
    // archive is held to its primary's history instead.
    if node_moved && !tenants {
        fail(
            "--node-moved is a node's archive's (--tenants): it lets a root follow its node \
             at a new address; one database's archive is held to its primary's history",
        );
    }
    // Every refusal of the line comes before any file a flag names is read
    // -- `--tls-ca`'s, `--key-file`'s -- or before the lock on a file
    // restored into is taken: the arguments, `prune`'s `--keep`, the
    // primary's address and token, a sealed backup's key.
    let (count, what) = arguments(command, tenants);
    if positional.len() != count {
        let tenants = if tenants { " --tenants" } else { "" };
        fail(&format!(
            "`fennec {command}{tenants}` takes {what}\n{}",
            usage(command)
        ));
    }
    if command == "key" {
        let path = &positional[0];
        if Path::new(path).exists() {
            fail(&format!(
                "{path} is there already: a key written over is an archive lost"
            ));
        }
        // The system failing the work, not the line refused: 1, as a key
        // that cannot be written is.
        let Some(hex) = Key::generate() else {
            eprintln!("fennec key: no randomness from the system to make a key with");
            return Code::Failed;
        };
        return match write_private(path, &format!("{hex}\n")) {
            Ok(()) => {
                println!("{path}: a new key; keep it apart from the archive");
                Code::Ok
            }
            Err(e) => {
                eprintln!("fennec key: {path}: {e}");
                Code::Failed
            }
        };
    }
    // A bucket's address, its store, region and credentials: read with the
    // line, before anything is fetched, made or locked. The archive's
    // place -- what an archive or a backup writes, what a restore, a
    // verify or a prune reads -- may be one; a restore's output never is.
    let at = match command {
        "archive" | "backup" => 1,
        _ => 0,
    };
    if command == "restore" && positional[1].starts_with("s3://") {
        fail("a restore writes a database file on this machine: name one, not an s3:// address");
    }
    let place = positional
        .get(at)
        .filter(|a| a.starts_with("s3://"))
        .map(|url| {
            bucket::place(command, url, s3_endpoint.as_deref(), tenants)
                .unwrap_or_else(|e| fail(&e))
        });
    if place.is_none() && s3_endpoint.is_some() {
        fail("--s3-endpoint names the store of an s3:// address, and none was given");
    }
    if place.is_none() && put_every.is_some() {
        fail(
            "--archive-every is a bucket's: an archive into a directory syncs its writes every \
             250 ms",
        );
    }
    let put_every = put_every.unwrap_or(Duration::from_secs(1));
    if place.is_some() && force && command == "backup" {
        fail(
            "--force replaces a file; an object in a bucket is created once, never written \
             over: name a new one",
        );
    }
    // `--token "$REPL"` with REPL unset: refused, not sent as a token.
    match token.as_deref() {
        Some("") => {
            fail("--token is empty: give the primary's replication token, or leave the flag out")
        }
        Some(t) => given::carried("--token", t).unwrap_or_else(|e| fail(&e)),
        None => {}
    }
    // An empty key file is refused, from the environment too, never taken
    // for none: none writes the archive or the backup in the clear, and an
    // environment file's line left empty is a key meant.
    if key_file.as_deref() == Some("") {
        fail(
            "the key file is empty (--key-file or FENNEC_KEY_FILE): name the key, or leave both \
             out for an archive or a backup in the clear",
        );
    }
    if command == "prune" && keep.is_none() {
        fail("`fennec prune` needs --keep <duration>");
    }
    // The stream a backup or an archive reads: one database's primary, or
    // a node's every tenant.
    let upstream = match (command, tenants) {
        ("backup" | "archive", false) => {
            let token = token
                .unwrap_or_else(|| fail("the primary asks for its replication token: --token"));
            Some(Upstream::new(&positional[0], token).unwrap_or_else(|e| fail(&e)))
        }
        ("archive", true) => {
            let token =
                token.unwrap_or_else(|| fail("the node asks for its replication token: --token"));
            Some(node_archive::node_upstream(&positional[0], token).unwrap_or_else(|e| fail(&e)))
        }
        _ => None,
    };
    // One backup holds one moment, and the whole of it was written for any
    // other asked: a restore to before a mistake gave the mistake back.
    let whole = || -> ! {
        fail(&format!(
            "--to and --to-change choose a moment of an archive: {} is one backup, restored whole",
            positional[0]
        ))
    };
    if moment.is_some() && place.as_ref().is_some_and(|p| p.object.is_some()) {
        whole();
    }
    // A backup file is sealed, and opens with its key: refused without one
    // before `<file>.lock` is taken -- after it, the refusal left the lock
    // file made. Looked at once: the restore below is the one this says.
    let one_file = !tenants && Path::new(&positional[0]).is_file();
    let sealed = command == "restore" && one_file;
    if sealed {
        // What the file is, from its first bytes: a backup taken without a
        // key is the database itself, which nothing restores, and was told
        // to give a key it never had, or, given one, that it is "not a
        // sealed file", once its lock was taken.
        let path = &positional[0];
        let first = match first_of(path) {
            Ok(first) => first,
            Err(e) => {
                eprintln!("fennec restore: {path}: {e}");
                return Code::Failed;
            }
        };
        if first.starts_with(&fennec_core::engine::MAGIC[..]) {
            fail(&format!(
                "{path} is a database file, not a sealed backup: a backup taken without \
                 --key-file is the database itself, opened as it is; `fennec restore` takes a \
                 sealed backup or an archive's directory"
            ));
        }
        if !fennec_archive::seal::is_sealed(&first) {
            fail(&format!(
                "{path} is neither a sealed backup nor a database file: `fennec restore` takes \
                 a sealed backup or an archive's directory"
            ));
        }
        if moment.is_some() {
            whole();
        }
        if key_file.is_none() {
            fail("a sealed backup opens with --key-file");
        }
    }
    // A file in the clear verified with a key was said whole, the key
    // passed over: a backup meant sealed, and written in the clear.
    if command == "verify" && one_file && key_asked {
        let first = first_of(&positional[0]);
        if first.is_ok_and(|first| !fennec_archive::seal::is_sealed(&first)) {
            fail(&format!(
                "--key-file opens a sealed file, and {} is not one",
                positional[0]
            ));
        }
    }
    // The files the flags name, once the line is not refused.
    if let Some(pem) = &tls_ca {
        fennec_http::dial::trust_ca(pem).unwrap_or_else(|e| fail(&e));
    }
    let key = key_file.as_ref().map(|p| {
        Key::from_file(Path::new(p)).unwrap_or_else(|e| fail(&format!("--key-file {p}: {e}")))
    });
    let archive = |dir: &str| Archive::with_key(dir, key.clone());
    // The archive a verify, a prune or a restore reads: one there, never
    // made at a name with nothing at it, and not there a failure (1), as
    // `--tenants` meets a root not there. Opened as an archiver's, a path
    // mistyped or not yet synced down became an empty directory of that
    // name, which a verify and a restore then failed as an archive with no
    // image and a prune let go of nothing in, exiting 0.
    let existing = |dir: &str| std::fs::metadata(dir).and_then(|_| archive(dir));
    // A bucket's: a restore goes on below, under the lock of the file it
    // writes.
    if let Some(p) = &place {
        if tenants {
            return every_tenant_in(
                command,
                p,
                key,
                &positional,
                (target, every, keep, put_every, node_moved),
                upstream,
            );
        }
        let done = match command {
            "verify" => return bucket::verify(p, key.clone()),
            "prune" => {
                let keep = keep.expect("`fennec prune` without --keep: refused with the line");
                return bucket::prune(p, key.clone(), keep);
            }
            "archive" => {
                on_signals();
                let upstream = upstream
                    .as_ref()
                    .expect("an archive's primary: made with the line");
                bucket::archive(p, key.clone(), upstream, (every, keep, put_every), &STOP)
            }
            "backup" => {
                let upstream = upstream
                    .as_ref()
                    .expect("a backup's primary: made with the line");
                bucket::backup(p, key.as_ref(), upstream)
            }
            _ => Ok(()),
        };
        if command != "restore" {
            return match done {
                Ok(()) => Code::Ok,
                Err(e) => {
                    eprintln!("fennec {command}: {e}");
                    Code::Failed
                }
            };
        }
    }
    if tenants {
        return every_tenant(
            command,
            &positional,
            key.as_ref(),
            (target, every, keep, node_moved),
            upstream,
        );
    }
    if command == "verify" {
        let dir = &positional[0];
        if one_file {
            // Read as a database, a sealed backup was told corrupt, under
            // its right key too.
            if first_of(dir).is_ok_and(|first| fennec_archive::seal::is_sealed(&first)) {
                eprintln!(
                    "fennec verify: {dir} is sealed: restore it with its key, then verify the \
                     file that gives"
                );
                return Code::Failed;
            }
            // The sync log's writes put back first, as an open would: after
            // the machine went down they are in the log alone, and the file
            // read as it was failed their sums.
            let checked = match fennec_core::fs::read_with_sync_log(dir) {
                Ok(Some(bytes)) => fennec_core::engine::check_records(&bytes),
                Ok(None) => std::fs::File::open(dir)
                    .map_err(fennec_core::error::Error::from)
                    .and_then(|mut f| fennec_core::engine::check_reader(&mut f)),
                Err(e) => Err(e),
            }
            .map_err(|e| e.to_string());
            return match checked {
                Ok(n) => {
                    println!("{dir}: {n} records, each whole by its checksum or carrying none");
                    Code::Ok
                }
                Err(e) => {
                    eprintln!("fennec verify: {dir}: {e}");
                    Code::Failed
                }
            };
        }
        let iso = |t: u64| fennec_core::time::format_iso(t as i64);
        return match existing(dir).and_then(|a| a.verify()) {
            Ok(v) => {
                println!("{dir}: {} images, {} segments", v.images, v.segments);
                // A tenant's line read as one database's says whose it is:
                // only `--tenants` holds it to its directory's name.
                if let Some(t) = &v.tenant {
                    println!("  sealed as tenant `{t}`'s archive");
                }
                println!(
                    "  restores changes {} to {}, from {} to {}",
                    v.first,
                    v.last,
                    iso(v.from),
                    v.to.map_or("its last image".into(), iso)
                );
                for (a, b) in &v.gaps {
                    println!(
                        "  changes {a} to {b} are in no segment: no restore to a moment among them"
                    );
                }
                if v.torn > 0 {
                    println!("  the last segment ends in a record cut short ({} bytes), which a restore passes over", v.torn);
                }
                Code::Ok
            }
            Err(e) => {
                eprintln!("fennec verify: {dir}: {e}");
                Code::Failed
            }
        };
    }
    if command == "prune" {
        let dir = &positional[0];
        let keep = keep.expect("`fennec prune` without --keep: refused with the line");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        return match existing(dir).and_then(|a| a.prune(keep.as_millis() as u64, now)) {
            Ok((images, segments)) => {
                println!("{dir}: let go of {images} images and {segments} segments");
                Code::Ok
            }
            Err(e) => {
                eprintln!("fennec prune: {dir}: {e}");
                Code::Failed
            }
        };
    }
    let (a, b) = (&positional[0], &positional[1]);

    // A database file a backup or a restore writes is renamed into its
    // place, its sync log removed first: held meanwhile, so a server or an
    // app with the file open -- whose writes would go on into the file
    // renamed away, and whose log would be gone -- refuses it and is
    // refused while it is written. An archive's directory is not one.
    let writes = match command {
        "backup" => !Path::new(b).is_dir(),
        "restore" => true,
        _ => false,
    };
    let take = || {
        crate::held::take(b, crate::held::Way::Copy).unwrap_or_else(|why| {
            eprintln!("fennec {command}: {why}");
            exit::now(Code::Failed);
        })
    };
    let there = || {
        fail(&format!(
            "fennec {command}: {b} is there already, and a {command} never writes over a \
             database unasked: name a new file, or give --force to replace it"
        ))
    };
    // Asked under the lock, so nothing makes the file between the asking
    // and the rename. Renamed over unasked, a restore or a backup into the
    // name of a database replaced it whole and exited 0.
    //
    // A name a power cut left half swapped is met as the database's open
    // meets it (`fennec_core::fs::finish_swap`), under the lock: a swap's
    // image that reads whole is the database there, the swap finished and
    // said; what the open refuses is kept, refused in its words, for a
    // person -- or `--force`, which replaces what is at the name. Written
    // by the name alone, the file put there had the next open remove what
    // a refusal kept, an image among it.
    //
    // A restore's own file is none of that: where `.restoring` is all that
    // is beside the name, a restore before this one was cut before it was
    // done, and this one writes it anew, as the open's refusal of it says
    // to ("run the restore again"), and says so as it does. Refused here
    // too, a restore killed and run again exited 2 until given `--force`,
    // the flag that writes over a database, where the restore before #782
    // wrote over its file unasked.
    let asked = || {
        if force {
            return;
        }
        if Path::new(b).exists() {
            there();
        }
        let at = fennec_core::fs::resolved(Path::new(b));
        if command == "restore" && fennec_core::fs::restore_left_alone(&at).is_some() {
            return;
        }
        match fennec_core::fs::finish_swap(&at) {
            Ok(None) => {}
            Ok(Some(taken)) => {
                eprintln!("{}", taken.said(&b));
                there();
            }
            Err(e) => fail(&format!(
                "fennec {command}: {e}; or give --force to replace what is beside it"
            )),
        }
    };
    // The lock comes first where something is at the name -- a file, a
    // link, what a cut left beside it: a file held is refused naming its
    // holder, and one there unasked before the primary or the archive is
    // asked. Where nothing is, `--force` or not, what can refuse the copy
    // is asked first (`source`) and the lock taken once nothing there
    // refused it: taken first, a primary unreached, a token refused, an
    // archive with no image to start from, a sealed file's wrong key or a
    // database at the side file's name left `<file>.lock` beside no file,
    // and a lock file is never removed
    // (docs/design/engine.md#single-writer). A file made at the name
    // meanwhile is met under the lock as one there before: refused, never
    // written over -- by `--force` too, which replaces what was at the
    // name when it was given, and nothing was.
    let early = writes && crate::held::anything_at(b);
    let mut held = early.then(&take);
    if early {
        asked();
    }
    // The primary's stream, for a backup or an archive: made with the line.
    let primary = || {
        upstream
            .as_ref()
            .expect("a backup's or an archive's primary: made with the line")
    };
    // What a backup or a restore copies from, asked as far as it can refuse
    // before anything is written.
    enum Source {
        Image(archive::Taking),
        Sealed(Vec<u8>),
        Planned(archive::Plan, Box<Archive>),
        Bucket(bucket::From),
    }
    let source = || -> std::io::Result<Source> {
        // A name the copy goes through, a database's: refused whatever the
        // source says, so before it is asked.
        if writes && !early {
            let sides = match command {
                "backup" => archive::BACKUP_SIDES,
                _ => archive::RESTORE_SIDES,
            };
            archive::sides_free(Path::new(b), sides)?;
        }
        Ok(match command {
            "backup" => Source::Image(archive::backup_from(primary())?),
            "restore" if place.is_some() => {
                let p = place.as_ref().expect("looked at above");
                Source::Bucket(bucket::restore_from(
                    p,
                    (key.as_ref(), key_asked),
                    target,
                    Path::new(b),
                    s3_endpoint.as_deref(),
                )?)
            }
            // A sealed backup file: the database it holds, its key asked
            // for with the line.
            "restore" if sealed => {
                let key = key
                    .as_ref()
                    .expect("a sealed backup's key: refused without one with the line");
                Source::Sealed(archive::open_sealed(Path::new(a), key)?)
            }
            "restore" => {
                let arch =
                    existing(a).map_err(|e| std::io::Error::new(e.kind(), format!("{a}: {e}")))?;
                Source::Planned(arch.plan(target)?, Box::new(arch))
            }
            _ => unreachable!("dispatched by main"),
        })
    };
    let result = match command {
        "archive" => {
            on_signals();
            let upstream = primary();
            archive(b).and_then(|arch| {
                eprintln!("archiving {} into {b}; interrupt to stop", upstream.url());
                // Its own images and the pruning beside the stream, on a
                // thread of their own: an image of a large database takes
                // a while, and the stream goes on meanwhile.
                std::thread::scope(|s| {
                    let beside =
                        s.spawn(|| arch.keep_up(every, keep, &STOP, &|line| eprintln!("{line}")));
                    let followed = arch.follow(upstream, &STOP, &|line| eprintln!("{line}"));
                    STOP.store(true, std::sync::atomic::Ordering::SeqCst);
                    let kept = beside.join().unwrap_or(Ok(()));
                    followed.and(kept)
                })
            })
        }
        _ => source().and_then(|source| {
            if writes && !early {
                held = Some(take());
                if force && crate::held::anything_at(b) {
                    fail(&format!(
                        "fennec {command}: {b} was made while the {command} read its source, \
                         and --force replaces only what was at the name when it began: run it \
                         again to replace it"
                    ));
                }
                asked();
            }
            match source {
                Source::Image(taking) => archive::backup_into(taking, Path::new(b), key.as_ref())
                    .map(|seq| println!("{b}: the database at change {seq}")),
                Source::Sealed(bytes) => archive::unseal_into(Path::new(a), &bytes, Path::new(b))
                    .map(|seq| println!("{b}: the database at change {seq}")),
                Source::Bucket(bucket::From::Object(bytes)) => {
                    archive::unseal_into(Path::new(a), &bytes, Path::new(b))
                        .map(|seq| println!("{b}: the database at change {seq}"))
                }
                // Copied from disk as it is read, never held whole.
                Source::Bucket(bucket::From::Fetched(fetched)) => {
                    archive::unseal_into_by(Path::new(a), Path::new(b), &mut |f| {
                        std::io::copy(&mut std::fs::File::open(&fetched.file)?, f).map(|_| ())
                    })
                    .map(|seq| println!("{b}: the database at change {seq}"))
                }
                Source::Bucket(bucket::From::Line(line)) => {
                    let scratch = bucket::scratch_beside(Path::new(b));
                    fennec_archive::bucket_line::read::restore(
                        &line,
                        Path::new(b),
                        target,
                        &scratch,
                    )
                    .map(|r| restored(b, &r))
                }
                Source::Planned(plan, arch) => arch
                    .restore_planned(Path::new(b), plan)
                    .map(|r| restored(b, &r)),
            }
        }),
    };
    // The file written and renamed into place: a server may open it from
    // here, not a minute later, once success is said.
    drop(held);
    // A file `--force` replaced is cut a step at a time on a thread
    // (`fennec_core::fs::release`): waited for, a minute at most, or the
    // exit closes the rest in one go -- on a disk mounted with `discard`, a
    // pause for whatever else runs on it. Not an archive's, which stops
    // when interrupted, what is left closed as it ends.
    if matches!(command, "backup" | "restore") {
        fennec_core::fs::releases_settled(std::time::Duration::from_secs(60));
    }
    match result {
        Ok(()) => Code::Ok,
        Err(e) => {
            eprintln!("fennec {command}: {e}");
            Code::Failed
        }
    }
}

/// What a restore from an archive says it wrote into `b`.
fn restored(b: &str, r: &archive::Restored) {
    let when = r.time.map_or(String::new(), |t| {
        format!(
            ", the last written {}",
            fennec_core::time::format_iso(t as i64)
        )
    });
    println!(
        "{b}: change {} -- image {} and the writes after it{when}",
        r.seq, r.image
    );
    // A tenant's line restored as one database's says whose it is, as
    // `verify` does: only `--tenants` holds a line to its directory's name,
    // and one database's archive names none.
    if let Some(t) = &r.tenant {
        println!("  sealed as tenant `{t}`'s archive");
    }
}

/// `fennec archive|verify|restore|prune --tenants`: every tenant of a node,
/// an archive each under a root.
fn every_tenant(
    command: &str,
    positional: &[String],
    key: Option<&Key>,
    (target, every, keep, moved): (Target, Duration, Option<Duration>, bool),
    upstream: Option<Upstream>,
) -> Code {
    // The arguments' count, `--keep` and the node's stream were each held
    // with the line.
    match command {
        "archive" => {
            let root = &positional[1];
            let upstream = upstream.expect("the node's stream: made with the line");
            on_signals();
            let report = |line: &str| eprintln!("{line}");
            let result = NodeArchive::new(root, key.cloned()).and_then(|arch| {
                // Before the node is asked anything: a root that followed
                // another node is refused (2), naming both.
                arch.bind_node(upstream.url(), moved, &report)?;
                eprintln!(
                    "archiving every tenant of {} into {root} ({} archived so far); \
                     interrupt to stop",
                    upstream.url(),
                    arch.tenants().len()
                );
                // Each tenant's images and pruning on a thread of their own,
                // as for one database: the stream goes on meanwhile.
                std::thread::scope(|s| {
                    let beside =
                        s.spawn(|| arch.keep_up(every, keep, &STOP, &|line| eprintln!("{line}")));
                    let followed = arch.follow(&upstream, &STOP, &|line| eprintln!("{line}"));
                    STOP.store(true, std::sync::atomic::Ordering::SeqCst);
                    let kept = beside.join().unwrap_or(Ok(()));
                    followed.and(kept)
                })
            });
            match result {
                Ok(()) => Code::Ok,
                Err(e) => {
                    eprintln!("fennec archive: {e}");
                    match node_archive::bucket::is_node_moved(&e) {
                        true => Code::Refused,
                        false => Code::Failed,
                    }
                }
            }
        }
        "verify" | "prune" => {
            // `prune`'s, which `verify` reads none of.
            let root = &positional[0];
            // Every line, those moved aside too: each is an archive a restore
            // to a moment may take. A root that cannot be read is the work
            // failing (1), as an archive's directory that cannot be is to
            // `verify` and `prune` of one.
            let lines = match node_archive::root_lines(Path::new(root)) {
                Ok(lines) => lines,
                Err(e) => {
                    eprintln!("fennec {command} --tenants: {root}: {e}");
                    return Code::Failed;
                }
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let iso = |t: u64| fennec_core::time::format_iso(t as i64);
            let mut failed = 0;
            for line in &lines {
                let name = &line.label;
                // Held to its tenant: another tenant's files in its place
                // are refused by name (`Line::archive`).
                let arch = line.archive(key);
                // A presence that does not read fails the line's verify,
                // which reads it, and says why.
                let gone = arch
                    .as_ref()
                    .ok()
                    .and_then(|a| node_archive::gone_at(a).ok().flatten())
                    .map_or(String::new(), |t| {
                        format!(", gone from the node {}", iso(t))
                    });
                match keep {
                    None => match arch.and_then(|a| a.verify()) {
                        Ok(v) => println!(
                            "{name}: changes {} to {}, from {} to {}{}{gone}",
                            v.first,
                            v.last,
                            iso(v.from),
                            v.to.map_or("its last image".into(), iso),
                            match v.gaps.len() {
                                0 => String::new(),
                                n => format!(", {n} gaps"),
                            }
                        ),
                        Err(e) => {
                            eprintln!("{name}: {e}");
                            failed += 1;
                        }
                    },
                    Some(keep) => match arch.and_then(|a| a.prune(keep.as_millis() as u64, now)) {
                        Ok((images, segments)) => {
                            println!("{name}: let go of {images} images and {segments} segments")
                        }
                        Err(e) => {
                            eprintln!("{name}: {e}");
                            failed += 1;
                        }
                    },
                }
            }
            let tenants: std::collections::BTreeSet<&str> =
                lines.iter().map(|l| l.tenant.as_str()).collect();
            println!(
                "{root}: {} tenants in {} archives, {failed} failed",
                tenants.len(),
                lines.len()
            );
            match failed {
                0 => Code::Ok,
                _ => Code::Failed,
            }
        }
        "restore" => {
            let (root, out) = (&positional[0], &positional[1]);
            // Failing here -- a root that cannot be read, a directory that
            // cannot be made or synced -- the restore did not do its work
            // (1), as one database's restore failing does; `--to-change`
            // was refused with the line.
            restored_tenants(
                out,
                node_archive::restore_all(Path::new(root), Path::new(out), target, key),
            )
        }
        _ => unreachable!("`fennec {command}` reads no --tenants: refused with the line"),
    }
}

/// What `restore --tenants` did, tenant by tenant, from a directory's root
/// or a bucket's: 1 where a tenant failed, where none was restored and the
/// moment asked for is before one's archive began, or the root could not be
/// read. A node its tenants had all left by then held none: 0.
fn restored_tenants(
    out: &str,
    done: std::io::Result<Vec<(String, node_archive::Restoring)>>,
) -> Code {
    let iso = |t: u64| fennec_core::time::format_iso(t as i64);
    let done = match done {
        Ok(done) => done,
        Err(e) => {
            eprintln!("fennec restore --tenants: {e}");
            return Code::Failed;
        }
    };
    let (mut restored, mut passed, mut failed) = (0, 0, 0);
    let mut not_yet = 0;
    for (name, outcome) in &done {
        match outcome {
            node_archive::Restoring::Restored(seq, from) if from == name => {
                println!("{name}: change {seq}");
                restored += 1;
            }
            node_archive::Restoring::Restored(seq, from) => {
                println!("{name}: change {seq}, from {from}");
                restored += 1;
            }
            node_archive::Restoring::Gone(t) => {
                println!("{name}: gone from the node {}, passed over", iso(*t));
                passed += 1;
            }
            node_archive::Restoring::NotYet => {
                println!("{name}: archived only from after then, passed over");
                passed += 1;
                not_yet += 1;
            }
            node_archive::Restoring::LetGo(first) => {
                eprintln!(
                    "{name}: that moment was let go of (--keep): its archive holds nothing from \
                     before {}",
                    iso(*first)
                );
                failed += 1;
            }
            node_archive::Restoring::Failed(e) => {
                eprintln!("{name}: {e}");
                failed += 1;
            }
        }
    }
    println!("{out}: {restored} tenants restored, {passed} passed over, {failed} failed");
    match (restored, not_yet, failed) {
        // A moment before the root's first is refused of one database's
        // archive too.
        (0, 1.., 0) => {
            eprintln!("fennec restore --tenants: every tenant was passed over, none restored");
            Code::Failed
        }
        (_, _, 0) => Code::Ok,
        _ => Code::Failed,
    }
}

/// `fennec archive|verify|restore|prune --tenants` over a node's root in a
/// bucket. A root that followed another node is refused as an address is
/// (2), naming both: an archiver restarted by its supervisor meets it
/// again, and a unit stops on it (`RestartPreventExitStatus=2`).
fn every_tenant_in(
    command: &str,
    p: &bucket::Place,
    key: Option<Key>,
    positional: &[String],
    (target, every, keep, put_every, moved): (Target, Duration, Option<Duration>, Duration, bool),
    upstream: Option<Upstream>,
) -> Code {
    match command {
        "archive" => {
            on_signals();
            let upstream = upstream.expect("the node's stream: made with the line");
            let done =
                bucket::archive_tenants(p, key, &upstream, (every, keep, put_every, moved), &STOP);
            match done {
                Ok(()) => Code::Ok,
                Err(e) => {
                    eprintln!("fennec archive --tenants: {}: {e}", p.url);
                    match node_archive::bucket::is_node_moved(&e) {
                        true => Code::Refused,
                        false => Code::Failed,
                    }
                }
            }
        }
        "verify" => bucket::verify_tenants(p, key),
        "prune" => {
            let keep = keep.expect("`fennec prune` without --keep: refused with the line");
            bucket::prune_tenants(p, key, keep)
        }
        "restore" => {
            let out = &positional[1];
            restored_tenants(out, bucket::restore_tenants(p, key, target, Path::new(out)))
        }
        _ => unreachable!("`fennec {command}` reads no --tenants: refused with the line"),
    }
}
