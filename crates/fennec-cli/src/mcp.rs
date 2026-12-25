//! `fennec mcp`: the MCP server over stdio, for a client that starts its
//! tools as processes -- Claude Code's and Cursor's `command`, Claude
//! Desktop's configuration.
//!
//! Over a file (`--file`) the session holds the database itself, as the
//! native library does: it takes `<file>.lock`, so a server or an app over
//! the same file refuses it and it refuses them, and each write is fsynced
//! before it is answered. `--read-only` takes no lock and reads the file
//! as it stood when the session began, beside a server writing it. Over a
//! server (`--url`) it posts each message to the server's endpoint, where
//! the tools run under the server's options and the token's rules: the
//! token comes from the environment, `FENNEC_TOKEN`, never from argv, which
//! `ps` shows.

use crate::exit::{self, Code};
use fennec_abi::given;
use fennec_http::mcp;
use std::io;
use std::sync::{Arc, RwLock};

const USAGE: &str = "\
usage: fennec mcp --file <path> [options]
       fennec mcp --url <http://host:port/_mcp>

MCP, the Model Context Protocol, over stdio: a message a line on stdin, an
answer a line on stdout, logs on stderr.

  --file <path>           the database: made when missing, locked while the
                          session lasts (<path>.lock), each write fsynced
    --read-only           take no lock and write nothing: the file as it
                          stood when the session began, beside a server
    --write               the write tool: put, insert, set and del
    --memory <collection> remember, recall and forget, in this collection
    --max-rows <n>        the most rows a tool answers, 1 to 10000; past it
                          the call is refused, never cut  default: 100
    --max-bytes <size>    the most bytes a tool answers  default: 64K
  --url <url>             a server started with --mcp: its endpoint,
                          http://127.0.0.1:8080/_mcp, or /t/<tenant>/_mcp. The
                          tools are the server's, and --file's options are
                          refused with it. https:// is dialed over TLS
    --tls-ca <pem>        the CAs an https:// endpoint is held to, in place
                          of Mozilla's roots
    --token-env <name>    the environment variable holding the token
                          default: FENNEC_TOKEN

Claude Code: claude mcp add fennecdb -- fennec mcp --file notes.fennec --memory memories
";

fn fail(msg: &str) -> ! {
    eprintln!("fennec mcp: {msg}");
    exit::now(Code::Refused);
}

pub fn main(args: &[String]) -> Code {
    let mut file: Option<String> = None;
    let mut url: Option<String> = None;
    let mut read_only = false;
    let mut token_env = String::from("FENNEC_TOKEN");
    // A local session's agent is the file's one caller: a bound would
    // only stop it.
    let mut opts = mcp::Options {
        calls_per_sec: 0,
        ..mcp::Options::default()
    };
    let mut local_flag: Option<&str> = None;
    // A flag of `--url`'s, refused with `--file` as `--file`'s are with
    // `--url`: taken and unused, it told its writer it did something.
    let mut url_flag: Option<&str> = None;
    // Read once the line is: as it was read, `--tls-ca --help <no such
    // flag>` read a file named `--help` before the flag after it was refused.
    let mut tls_ca: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if let Some(refused) = given::again(args, i, &[given::ONE_CA]) {
            fail(&refused);
        }
        // No flag here has a use for an empty value: `--token-env ''` was a
        // session with no token.
        let mut value = || -> String {
            i += 1;
            let own = |word: &str| given::lists(USAGE, word);
            given::value(args, i, flag, "fennec mcp", own)
                .and_then(|v| given::filled(flag, &v).map(|()| v))
                .unwrap_or_else(|e| fail(&e))
        };
        match flag {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Code::Ok;
            }
            "--file" => {
                let path = value();
                let instead = "a session is over a database on disk: name one";
                given::on_disk(flag, &path, instead).unwrap_or_else(|e| fail(&e));
                file = Some(path);
            }
            "--url" => url = Some(value()),
            "--tls-ca" => {
                url_flag = Some("--tls-ca");
                tls_ca = Some(value());
            }
            "--token-env" => {
                url_flag = Some("--token-env");
                token_env = value();
            }
            "--read-only" => read_only = true,
            "--write" => {
                local_flag = Some("--write");
                opts.write = true;
            }
            "--memory" => {
                local_flag = Some("--memory");
                let c = value();
                mcp::memory_named(flag, &c).unwrap_or_else(|e| fail(&e));
                opts.memory = Some(c);
            }
            "--max-rows" => {
                local_flag = Some("--max-rows");
                opts.max_rows = mcp::rows(flag, &value()).unwrap_or_else(|e| fail(&e));
            }
            "--max-bytes" => {
                local_flag = Some("--max-bytes");
                let v = value();
                opts.max_bytes = match fennec_http::quota::size(&v) {
                    Some(n) if n > 0 => n as usize,
                    _ => fail(&format!(
                        "--max-bytes expects a size above 0 (64K, 2M, bytes), got `{v}`"
                    )),
                };
            }
            other => {
                eprintln!("fennec mcp: unknown option `{other}`\n\n{USAGE}");
                return Code::Refused;
            }
        }
        i += 1;
    }
    // Every refusal of the line before `--tls-ca`'s file is read: one
    // of `--file` and `--url`, the flags each takes, the URL.
    let session = match (file, url) {
        (Some(path), None) => {
            if read_only && opts.write {
                eprintln!("fennec mcp: --write and --read-only: pick one");
                return Code::Refused;
            }
            if let Some(f) = url_flag {
                eprintln!("fennec mcp: {f} is --url's: over --file no server is dialed");
                return Code::Refused;
            }
            Session::File(path)
        }
        (None, Some(url)) => {
            if let Some(f) = local_flag {
                eprintln!(
                    "fennec mcp: {f} is the server's to set (fennec-server --mcp ...): over --url the tools are its own"
                );
                return Code::Refused;
            }
            // Taken and ignored, it told an agent's configuration the agent
            // could not write, which the server and the token decide.
            if read_only {
                eprintln!(
                    "fennec mcp: --read-only is --file's: over --url the server decides what an agent \
                     may write -- a server with --http-read-only, one without --mcp-write, or a token \
                     whose rules grant no write"
                );
                return Code::Refused;
            }
            let token = given::token(&token_env).unwrap_or_else(|e| fail(&e));
            match mcp::bridge::Upstream::parse(&url, token) {
                Ok(up) => Session::Server(url, up),
                Err(e) => {
                    eprintln!("fennec mcp: {e}");
                    return Code::Refused;
                }
            }
        }
        _ => {
            eprintln!("fennec mcp: give --file or --url\n\n{USAGE}");
            return Code::Refused;
        }
    };
    if let Some(pem) = &tls_ca {
        if let Err(e) = fennec_http::dial::trust_ca(pem) {
            eprintln!("fennec mcp: {e}");
            return Code::Refused;
        }
    }
    match session {
        Session::File(path) => local(&path, read_only, opts),
        Session::Server(url, up) => remote(&url, &up),
    }
}

/// What a session is over, its line read and not refused.
enum Session {
    /// A database file, held by the session.
    File(String),
    /// A server's endpoint, as given and as parsed.
    Server(String, mcp::bridge::Upstream),
}

fn local(path: &str, read_only: bool, opts: mcp::Options) -> Code {
    let lock = match read_only {
        true => None,
        false => match crate::held::take(path, crate::held::Way::Mcp) {
            Ok(l) => Some(l),
            Err(why) => {
                eprintln!("fennec mcp: {why}");
                return Code::Failed;
            }
        },
    };
    let opened = match read_only {
        true => fennec_core::fs::open_read_only(path),
        false => fennec_core::fs::open(path),
    };
    let db = match opened {
        Ok(db) => Arc::new(RwLock::new(db)),
        Err(e) => {
            eprintln!("fennec mcp: could not open {path}: {e}");
            return Code::Failed;
        }
    };
    let cfg = fennec_http::Config {
        read_only,
        // An agent's write is answered once it is on the disk, as the
        // native library answers an app's.
        sync_on_write: !read_only,
        ..fennec_http::Config::default()
    };
    let who = fennec_http::access::Who::Full;
    let ctx = mcp::Ctx {
        db: &db,
        cfg: &cfg,
        who: &who,
        opts: &opts,
        run: mcp::Run::local(),
        tenant: None,
    };
    eprintln!(
        "fennec mcp {}: {path}{}, over stdio",
        fennec_core::VERSION,
        if read_only { ", read only" } else { "" }
    );
    // What the open removed beside the file, or kept for a lock file beside
    // it, on stderr beside the line above, in the line a server logs: stdout
    // is the agent's.
    for s in db.read().unwrap_or_else(|e| e.into_inner()).swept_on_open() {
        eprintln!("fennec mcp: {}", s.said(&path));
    }
    let served = mcp::serve_lines(&ctx, io::stdin().lock(), io::stdout().lock());
    let mut code = match served {
        Ok(()) => Code::Ok,
        Err(e) => {
            eprintln!("fennec mcp: {e}");
            Code::Failed
        }
    };
    if !read_only {
        let mut g = db.write().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = g.sync() {
            eprintln!("fennec mcp: could not push the writes to disk: {e}");
            code = Code::Failed;
        }
    }
    // The database before the lock: its drop still writes the file -- what
    // is pending, the fsync and the sync log's removal (Linux, `synclog.rs`),
    // the synced mark -- and let go after the lock, a server or another
    // `fennec` taking it meanwhile opened the file under those writes. The
    // session holds the one `Arc`: nothing it ran kept a clone.
    drop(db);
    drop(lock);
    code
}

fn remote(url: &str, up: &mcp::bridge::Upstream) -> Code {
    eprintln!(
        "fennec mcp {}: {url}{}, over stdio",
        fennec_core::VERSION,
        if up.token.is_some() {
            ""
        } else {
            " with no token"
        }
    );
    if let Some(said) = up.plain_past_loopback() {
        eprintln!("fennec mcp: {said}");
    }
    match mcp::bridge::bridge(up, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => Code::Ok,
        Err(e) => {
            eprintln!("fennec mcp: {e}");
            Code::Failed
        }
    }
}
