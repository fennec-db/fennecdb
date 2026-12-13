//! A stand-in for a 0.2.0 primary, as a replica's comparison meets it
//! (`--replica-compare`): a file's replica's (`tests/replica.rs`) and a
//! standby router's (fennec-shard's `tests/standby.rs`, which takes this
//! file by its path).

/// A stand-in for a 0.2.0 primary: its stream refused, and
/// `/_replication/digest` answered as 0.2.0 answers a path under
/// `/_replication` it does not know -- a file's, a tenant's and a router's
/// alike, through its one `replication::handle`. The token of each ask of
/// the digest is kept.
pub fn primary() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = std::sync::Arc::clone(&asked);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let kept = std::sync::Arc::clone(&kept);
            std::thread::spawn(move || {
                let mut r = BufReader::new(&conn);
                let (mut first, mut token) = (String::new(), String::new());
                if r.read_line(&mut first).is_err() {
                    return;
                }
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(t) = line.strip_prefix("Authorization: Bearer ") {
                        token = t.trim().to_string();
                    }
                }
                let (status, body) = if first.starts_with("GET /_replication/digest ") {
                    kept.lock().unwrap().push(token);
                    (
                        "404 Not Found",
                        r#"{"error":"path `/_replication/digest`"}"#,
                    )
                } else {
                    (
                        "401 Unauthorized",
                        r#"{"error":"invalid or missing replication token"}"#,
                    )
                };
                let _ = (&conn).write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            });
        }
    });
    (port, asked)
}
