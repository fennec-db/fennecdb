//! # fennec-tls
//!
//! TLS for fennecdb's dials and listeners: a thin layer over rustls with
//! ring for the cryptography and Mozilla's roots (webpki-roots) for the
//! default trust store. The one crate besides fennec-bench that takes
//! dependencies from outside the workspace
//! (docs/design/crates.md#zero-dependencies): fennec-core, fennec-ql,
//! fennec-abi, fennec-wasm and the browser module never reach it, and a
//! crate that does takes it behind its `tls` feature.
//!
//! A dial ([`Client::dial`]) completes the handshake before it hands the
//! stream back, so a certificate refused is refused before a byte of the
//! caller's has gone out. What a dial checks of the certificate is the
//! [`Client`]'s: chain and name ([`Client::new`], [`Client::trusting`]),
//! the chain alone ([`Client::chain_only`], PostgreSQL's `verify-ca`), or
//! nothing ([`Client::unverified`], PostgreSQL's `prefer` and `require`:
//! encrypted against whoever listens, authenticated to no one).
//!
//! No type of rustls's crosses the API: a config is built from DER or PEM
//! bytes or files, a stream is `Read` and `Write`, and a failure is this
//! crate's [`Error`]. The backend can be changed here -- BoringSSL, as Bun
//! takes it, is weighed against rustls -- without touching a caller.

// No unsafe code, in the crate or its tests and examples: forbidden, so nothing allows it.
#![forbid(unsafe_code)]

mod end_point;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, ServerConfig,
    ServerConnection, SignatureScheme,
};
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// ring's provider, named rather than left to rustls's crate features: in a
/// build where another crate turned on aws-lc-rs too (fennec-bench's
/// clients), `ClientConfig::builder()` cannot pick one and panics.
fn provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())))
}

/// Why a config could not be built or a handshake not completed, in this
/// crate's words: the backend's own error never crosses the API.
#[derive(Debug)]
pub enum Error {
    /// The socket failed, the peer ended the connection, or a file could
    /// not be read.
    Io(io::Error),
    /// The peer's certificate was refused -- its chain, its name, its
    /// dates -- before anything of the caller's was sent.
    Certificate(String),
    /// The handshake failed otherwise: no protocol version, cipher suite or
    /// ALPN protocol in common, bytes that are not TLS.
    Handshake(String),
    /// The peer ended the handshake with an alert: it refused this side --
    /// most often a server's certificate -- or was refused a connection
    /// ([`REFUSAL`]). Told apart from [`Error::Handshake`] for a server to
    /// count why its handshakes fail; said the same.
    Alert(String),
    /// A certificate, key or name given to build a config or to dial is
    /// unusable.
    Config(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Certificate(m) => write!(f, "certificate refused: {m}"),
            Error::Handshake(m) | Error::Alert(m) => write!(f, "TLS handshake failed: {m}"),
            Error::Config(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        match e {
            Error::Io(e) => e,
            Error::Config(m) => io::Error::new(ErrorKind::InvalidInput, m),
            e => io::Error::new(ErrorKind::InvalidData, e.to_string()),
        }
    }
}

impl Error {
    /// What a handshake's I/O failed with, sorted: rustls hands its own
    /// error inside an `InvalidData`, and a certificate refused is told
    /// apart from the rest.
    fn of_handshake(e: io::Error, peer: &str) -> Error {
        let Some(tls) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) else {
            return Error::Io(io::Error::new(e.kind(), format!("TLS with {peer}: {e}")));
        };
        Error::of_tls(tls, peer)
    }

    /// rustls's error of a handshake, sorted: a certificate refused, an
    /// alert the peer sent, or the rest.
    fn of_tls(e: &rustls::Error, peer: &str) -> Error {
        match e {
            rustls::Error::InvalidCertificate(_) => Error::Certificate(format!("{peer}: {e}")),
            _ => Error::refused(e, peer),
        }
    }

    /// rustls's error of a handshake that failed in the protocol: an alert
    /// the peer sent, or the rest.
    fn refused(e: &rustls::Error, peer: &str) -> Error {
        match e {
            rustls::Error::AlertReceived(_) => Error::Alert(format!("{peer}: {e}")),
            _ => Error::Handshake(format!("{peer}: {e}")),
        }
    }
}

fn config(e: impl fmt::Display) -> Error {
    Error::Config(e.to_string())
}

fn invalid(e: impl fmt::Display) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, e.to_string())
}

/// A PEM file's bytes, an error naming it. A byte order mark at its head is
/// blanked: PEM passes over what stands before a `-----BEGIN` line (RFC
/// 7468), and on that line the mark hid it, a CA bundle's first certificate
/// dropped unsaid.
fn read_file(path: &Path) -> Result<Vec<u8>, Error> {
    let mut pem = std::fs::read(path)
        .map_err(|e| Error::Io(io::Error::new(e.kind(), format!("{}: {e}", path.display()))))?;
    if pem.starts_with(b"\xef\xbb\xbf") {
        pem[..3].fill(b'\n');
    }
    Ok(pem)
}

/// The certificates of a PEM text, each as its DER bytes: what
/// [`Client::trusting`] takes from a CA file such as PostgreSQL's
/// `sslrootcert`.
pub fn pem_certs(pem: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
    CertificateDer::pem_slice_iter(pem)
        .map(|c| c.map(|c| c.to_vec()))
        .collect::<Result<_, _>>()
        .map_err(|e| config(format!("not a PEM certificate: {e}")))
}

// ------------------------------------------------------------------ client

/// What a dial checks of the certificate it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// The chain up to a trusted root, and the name dialed.
    Name,
    /// The chain alone.
    Chain,
    /// Nothing: encryption against a passive listener, no more.
    Nothing,
}

/// Whom a dial trusts and what it checks, and the protocols it offers by
/// ALPN. Built once and dialed many times: its session cache is shared by
/// its dials.
#[derive(Clone)]
pub struct Client {
    config: Arc<ClientConfig>,
    roots: Arc<RootCertStore>,
    check: Check,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("roots", &self.roots.len())
            .field("check", &self.check)
            .field("alpn", &self.config.alpn_protocols)
            .finish()
    }
}

impl Default for Client {
    fn default() -> Client {
        Client::new()
    }
}

impl Client {
    /// Mozilla's roots, compiled in (webpki-roots), the chain and the name
    /// dialed both checked. Compiled in rather than read from the system:
    /// a static binary in a scratch image has no store to read.
    pub fn new() -> Client {
        Client::with_roots(RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        })
    }

    /// Only the CAs given, each a certificate's DER bytes ([`pem_certs`]
    /// reads them from a PEM file); the chain and the name dialed both
    /// checked. None given, or one that does not parse, is an error.
    pub fn trusting<C: AsRef<[u8]>>(cas: &[C]) -> Result<Client, Error> {
        let mut roots = RootCertStore::empty();
        for der in cas {
            roots
                .add(CertificateDer::from(der.as_ref().to_vec()))
                .map_err(|e| config(format!("not a CA certificate: {e}")))?;
        }
        if roots.is_empty() {
            return Err(config("no CA certificate to trust"));
        }
        Ok(Client::with_roots(roots))
    }

    /// [`Client::trusting`] the certificates of a PEM file, such as
    /// PostgreSQL's `sslrootcert`; an error names the file.
    pub fn trusting_pem_file(path: &Path) -> Result<Client, Error> {
        let pem = read_file(path)?;
        pem_certs(&pem)
            .and_then(|cas| Client::trusting(&cas))
            .map_err(|e| config(format!("{}: {e}", path.display())))
    }

    /// Any certificate, unchecked: the connection is encrypted against a
    /// passive listener, and anyone in the path can still stand in for the
    /// server. PostgreSQL's `prefer` and `require`, which libpq checks
    /// nothing under either.
    pub fn unverified() -> Client {
        let mut c = Client::with_roots(RootCertStore::empty());
        c.check = Check::Nothing;
        c.set_verifier(Arc::new(Unverified(provider())));
        c
    }

    /// The chain checked up to these roots, the name not: PostgreSQL's
    /// `verify-ca`, for a private CA that signs only its own servers.
    pub fn chain_only(mut self) -> Client {
        if self.check == Check::Name {
            self.check = Check::Chain;
            let v = ChainOnly {
                roots: Arc::clone(&self.roots),
                provider: provider(),
            };
            self.set_verifier(Arc::new(v));
        }
        self
    }

    /// The protocols offered by ALPN, the first preferred: `b"http/1.1"`
    /// for HTTP, none (the default) for PostgreSQL, whose servers before 17
    /// take no ALPN.
    pub fn alpn(mut self, protocols: &[&[u8]]) -> Client {
        Arc::make_mut(&mut self.config).alpn_protocols =
            protocols.iter().map(|p| p.to_vec()).collect();
        self
    }

    fn with_roots(roots: RootCertStore) -> Client {
        let roots = Arc::new(roots);
        let config = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("ring's provider speaks TLS 1.2 and 1.3")
            .with_root_certificates(Arc::clone(&roots))
            .with_no_client_auth();
        Client {
            config: Arc::new(config),
            roots,
            check: Check::Name,
        }
    }

    fn set_verifier(&mut self, v: Arc<dyn ServerCertVerifier>) {
        Arc::make_mut(&mut self.config)
            .dangerous()
            .set_certificate_verifier(v);
    }

    /// TLS over `sock`, the handshake completed before it returns: a
    /// refused certificate, a handshake that fails or a peer that ends it is
    /// an error with nothing of the caller's sent. `server_name` is the name
    /// dialed, a host name or an address, sent as SNI and held to the
    /// certificate unless the client checks less.
    pub fn dial(&self, mut sock: TcpStream, server_name: &str) -> Result<TlsStream, Error> {
        let name = self.server_name(&sock, server_name)?;
        let mut conn = ClientConnection::new(Arc::clone(&self.config), name)
            .map_err(|e| config(format!("TLS with {server_name}: {e}")))?;
        while conn.is_handshaking() {
            conn.complete_io(&mut sock)
                .map_err(|e| Error::of_handshake(e, server_name))?;
        }
        Ok(TlsStream {
            conn: Conn::Client(conn),
            sock: Arc::new(sock),
        })
    }

    /// [`Client::dial`] bounded as a whole, as [`Server::accept_within`]
    /// bounds an accept: past `within` the handshake is a timeout
    /// (`ErrorKind::TimedOut`) however the server trickles its bytes, each
    /// read and write waiting the time left and no more. fennecdb's own
    /// HTTP dials take it -- a router's to its nodes, a replica's to its
    /// primary -- so a node that took the connection and never finishes a
    /// handshake holds a lease grant or a forward no longer than its
    /// connect could. The socket is left with neither timeout set, for the
    /// caller to set its own.
    pub fn dial_within(
        &self,
        mut sock: TcpStream,
        server_name: &str,
        within: Duration,
    ) -> Result<TlsStream, Error> {
        let deadline = Instant::now() + within;
        let name = self.server_name(&sock, server_name)?;
        let mut conn = ClientConnection::new(Arc::clone(&self.config), name)
            .map_err(|e| config(format!("TLS with {server_name}: {e}")))?;
        handshake_by(
            &mut conn,
            &mut sock,
            deadline,
            within,
            server_name,
            "server",
        )?;
        Ok(TlsStream {
            conn: Conn::Client(conn),
            sock: Arc::new(sock),
        })
    }

    /// The name as rustls takes it. One it takes as neither a host name
    /// nor an address is an error where the name is checked, and the peer's
    /// address where it is not, which sends no SNI, as libpq sends none for
    /// an address. (An underscore is a host name's: Docker's names hold
    /// them.)
    fn server_name(&self, sock: &TcpStream, name: &str) -> Result<ServerName<'static>, Error> {
        let bare = name
            .strip_prefix('[')
            .and_then(|n| n.strip_suffix(']'))
            .unwrap_or(name);
        match ServerName::try_from(bare.to_string()) {
            Ok(n) => Ok(n),
            Err(_) if self.check != Check::Name => Ok(ServerName::from(sock.peer_addr()?.ip())),
            Err(e) => Err(config(format!(
                "`{name}` is not a name a certificate can be checked against: {e}"
            ))),
        }
    }
}

/// The chain up to the roots, the name not looked at (`verify-ca`). The
/// handshake's signatures are checked as rustls checks them.
#[derive(Debug)]
struct ChainOnly {
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for ChainOnly {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let cert = ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_cert_signed_by_trust_anchor(
            &cert,
            &self.roots,
            intermediates,
            now,
            self.provider.signature_verification_algorithms.all,
        )?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Any certificate (`prefer`, `require`). The handshake's signatures are
/// still checked against the certificate shown, so the key exchange is the
/// shown key's holder's, whoever that is.
#[derive(Debug)]
struct Unverified(Arc<CryptoProvider>);

impl ServerCertVerifier for Unverified {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

// ------------------------------------------------------------------ server

/// A certificate chain and its key, served to whoever connects, and the
/// protocols taken by ALPN. No client certificate is asked for.
#[derive(Clone)]
pub struct Server {
    config: Arc<ServerConfig>,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("alpn", &self.config.alpn_protocols)
            .finish()
    }
}

impl Server {
    /// A chain (the server's certificate first, then any intermediates) and
    /// its private key (PKCS#8, PKCS#1 or SEC1), each a PEM text.
    pub fn from_pem(chain: &[u8], key: &[u8]) -> Result<Server, Error> {
        let chain = CertificateDer::pem_slice_iter(chain)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| config(format!("the certificate is not PEM: {e}")))?;
        if chain.is_empty() {
            return Err(config("no certificate in the certificate's PEM"));
        }
        let key = PrivateKeyDer::from_pem_slice(key)
            .map_err(|e| config(format!("no private key in the key's PEM: {e}")))?;
        let built = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("ring's provider speaks TLS 1.2 and 1.3")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(|e| config(format!("the certificate and key do not serve: {e}")))?;
        Ok(Server {
            config: Arc::new(built),
        })
    }

    /// [`Server::from_pem`] from two files, an error naming the file it
    /// could not read or use.
    pub fn from_pem_files(chain: &Path, key: &Path) -> Result<Server, Error> {
        Server::from_pem(&read_file(chain)?, &read_file(key)?)
            .map_err(|e| config(format!("{} and {}: {e}", chain.display(), key.display())))
    }

    /// The protocols taken by ALPN, the server's order deciding: a client
    /// offering protocols, none of them these, is refused.
    pub fn alpn(mut self, protocols: &[&[u8]]) -> Server {
        Arc::make_mut(&mut self.config).alpn_protocols =
            protocols.iter().map(|p| p.to_vec()).collect();
        self
    }

    /// TLS over an accepted `sock`, the handshake completed before it
    /// returns.
    pub fn accept(&self, mut sock: TcpStream) -> Result<TlsStream, Error> {
        let mut conn = ServerConnection::new(Arc::clone(&self.config)).map_err(config)?;
        let peer = sock
            .peer_addr()
            .map_or_else(|_| "the client".to_string(), |a| a.to_string());
        while conn.is_handshaking() {
            conn.complete_io(&mut sock)
                .map_err(|e| Error::of_handshake(e, &peer))?;
        }
        Ok(TlsStream {
            conn: Conn::Server(conn),
            sock: Arc::new(sock),
        })
    }

    /// [`Server::accept`] bounded as a whole: past `within` the handshake
    /// is a timeout however the client trickles its bytes. Each read and
    /// write waits the time left and no more -- rustls's `complete_io` reads
    /// again inside one call, so a timeout set once for it was a bound on
    /// each read, and a client sending a byte short of it held a server's
    /// thread for as long as it liked. The socket is left with neither
    /// timeout set, for the caller to set its own.
    pub fn accept_within(&self, mut sock: TcpStream, within: Duration) -> Result<TlsStream, Error> {
        let deadline = Instant::now() + within;
        let mut conn = ServerConnection::new(Arc::clone(&self.config)).map_err(config)?;
        let peer = sock_peer(&sock);
        handshake_by(&mut conn, &mut sock, deadline, within, &peer, "client")?;
        Ok(TlsStream {
            conn: Conn::Server(conn),
            sock: Arc::new(sock),
        })
    }
}

/// A handshake driven to its end by `deadline`, `within` from its start,
/// each read and write waiting the time left: [`Server::accept_within`]'s
/// and [`Client::dial_within`]'s, `peer` named in an error and `them` the
/// side that may end it early. The socket is left with neither timeout set.
fn handshake_by<D>(
    conn: &mut rustls::ConnectionCommon<D>,
    sock: &mut TcpStream,
    deadline: Instant,
    within: Duration,
    peer: &str,
    them: &str,
) -> Result<(), Error> {
    let late = || {
        Error::Io(io::Error::new(
            ErrorKind::TimedOut,
            format!("TLS with {peer}: no handshake within {within:?}"),
        ))
    };
    while conn.is_handshaking() || conn.wants_write() {
        // Rounded up to a millisecond: a zero timeout is refused by the
        // socket, and is "forever" to the kernel.
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(late());
        }
        let left = left.max(Duration::from_millis(1));
        if conn.wants_write() {
            unless_gone(sock.set_write_timeout(Some(left)))?;
            match conn.write_tls(sock) {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(late())
                }
                Err(e) => return Err(Error::of_handshake(e, peer)),
            }
            continue;
        }
        unless_gone(sock.set_read_timeout(Some(left)))?;
        match conn.read_tls(sock) {
            Ok(0) => {
                return Err(Error::Io(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    format!("TLS with {peer}: the {them} ended the handshake"),
                )))
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(late())
            }
            Err(e) => return Err(Error::of_handshake(e, peer)),
        }
        if let Err(e) = conn.process_new_packets() {
            // The alert rustls queued for the peer, then the error: a
            // client refusing a certificate tells the server so, with no
            // byte of its own sent.
            let _ = conn.write_tls(sock);
            return Err(Error::of_tls(&e, peer));
        }
    }
    // The handshake is done: a client that wrote and closed at once has
    // its kernel answer the session tickets just sent with a reset, which
    // can land before these, and the stream goes back all the same.
    unless_gone(sock.set_read_timeout(None))?;
    unless_gone(sock.set_write_timeout(None))?;
    Ok(())
}

/// A socket timeout set, or left where the connection is gone: macOS
/// refuses any option on a socket shut both ways -- a peer's reset does
/// that -- with EINVAL, and a reset or an end may be told as ECONNRESET or
/// ENOTCONN. A read or a write on such a socket returns at once (what is
/// left to read, then the end or the reset), so the timeout has nothing to
/// bound; failing on it failed a handshake already done, its client's
/// request unread. std's own refusal, a zero timeout, carries no OS code.
/// fennec-http's `conn::unless_gone` is the same rule for its sockets.
fn unless_gone(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(e)
            if e.raw_os_error().is_some()
                && matches!(
                    e.kind(),
                    ErrorKind::InvalidInput | ErrorKind::ConnectionReset | ErrorKind::NotConnected
                ) =>
        {
            Ok(())
        }
        set => set,
    }
}

/// A peer's address for an error, or "the client".
fn sock_peer(sock: &TcpStream) -> String {
    sock.peer_addr()
        .map_or_else(|_| "the client".to_string(), |a| a.to_string())
}

// ------------------------------------------------------ channel binding

/// RFC 5929's `tls-server-end-point` of a certificate, its DER bytes: their
/// hash by the hash function the certificate's `signatureAlgorithm` uses,
/// SHA-256 where that is MD5 or SHA-1 (section 4.1), as PostgreSQL's server
/// and libpq compute it (`be_tls_get_certificate_hash`,
/// `pgtls_get_peer_certificate_hash`) -- RSASSA-PSS by the hash its
/// parameters name, SHA-1 where they name none. Where the algorithm uses no
/// single hash (Ed25519, Ed448) the binding is undefined, an error, as it is
/// to PostgreSQL ("could not find digest"); so is SHA-224, which ring has
/// not. The walk reads three elements of the DER and no further, each length
/// held to the bytes there: a certificate from whoever answered a dial that
/// checked nothing is no one's to trust.
pub fn server_end_point(cert: &[u8]) -> Result<Vec<u8>, Error> {
    let undefined = |why: &str| config(format!("tls-server-end-point is undefined here: {why}"));
    let hash = end_point_hash(cert).map_err(undefined)?;
    Ok(ring::digest::digest(hash, cert).as_ref().to_vec())
}

/// The ring digest of the hash a certificate's binding is made with
/// ([`end_point::hash_of`], the DER walk).
fn end_point_hash(cert: &[u8]) -> Result<&'static ring::digest::Algorithm, &'static str> {
    use end_point::Hash;
    Ok(match end_point::hash_of(cert)? {
        Hash::Sha256 => &ring::digest::SHA256,
        Hash::Sha384 => &ring::digest::SHA384,
        Hash::Sha512 => &ring::digest::SHA512,
    })
}

/// A fatal `internal_error` alert, a record of its own in the clear: what
/// a listener tells a connection it will not serve without running a
/// handshake for it, the one answer TLS has before keys are agreed. Its
/// client reports the alert ("tlsv1 alert internal error", rustls's
/// `AlertReceived(InternalError)`, Go's "remote error: tls: internal
/// error") and knows it sent nothing of its own: no application data goes
/// before a handshake ends.
pub const REFUSAL: [u8; 7] = [0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x50];

// ------------------------------------------------------------------ stream

enum Conn {
    Client(ClientConnection),
    Server(ServerConnection),
}

/// One side's connection, whichever side, as a `rustls::Stream` over the
/// socket.
macro_rules! with_stream {
    ($self:ident, $s:ident => $e:expr) => {
        match &mut $self.conn {
            Conn::Client(c) => {
                let mut sock: &TcpStream = &$self.sock;
                let mut $s = rustls::Stream::new(c, &mut sock);
                $e
            }
            Conn::Server(c) => {
                let mut sock: &TcpStream = &$self.sock;
                let mut $s = rustls::Stream::new(c, &mut sock);
                $e
            }
        }
    };
}

/// When a record that comes in parts must be whole ([`TlsStream::read_by`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    /// By this moment.
    At(Instant),
    /// Within this of its first part, read first by the socket's own
    /// timeout: the clock is read only once a part came and more is waited
    /// for, and the bound is `At` that moment and this from then on --
    /// written back to the caller's, who learns so when the record began
    /// (fennec-http's `conn::Paced` runs a request's time from it). Left
    /// `Within` where the record came whole, the clock never read, or where
    /// the moment is past what `Instant` can name.
    Within(Duration),
}

/// A connection whose handshake is done: plaintext in, plaintext out.
///
/// Its socket is one handle, shared ([`Self::socket`]) rather than
/// duplicated: an option a caller sets beside the session -- a timeout,
/// blocking or not -- is set on the handle the session reads and writes
/// through. On Windows a `try_clone` is `WSADuplicateSocketW` and a new
/// `SOCKET`, and the timeouts that bound a blocking `recv` and `send`
/// are the handle's own: one set through the clone left the session's
/// reads with none (docs/design/http.md#slow-clients).
pub struct TlsStream {
    conn: Conn,
    sock: Arc<TcpStream>,
}

impl fmt::Debug for TlsStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsStream")
            .field("sock", &self.sock)
            .field("alpn", &self.alpn_protocol())
            .finish()
    }
}

impl TlsStream {
    /// The socket beneath, for its addresses and options. Reading or
    /// writing it directly would break the stream.
    pub fn get_ref(&self) -> &TcpStream {
        &self.sock
    }

    /// The socket beneath as a handle to keep beside the session, for its
    /// options, its address, a `poll` or a shutdown while the session is
    /// borrowed elsewhere: the session's own handle, never a `dup`, so
    /// what is set through it bounds the session's reads and writes on
    /// every platform. Closed once the session and every such handle are
    /// gone. Reading or writing it directly would break the stream.
    pub fn socket(&self) -> Arc<TcpStream> {
        Arc::clone(&self.sock)
    }

    /// The protocol ALPN settled on, if any.
    pub fn alpn_protocol(&self) -> Option<&[u8]> {
        match &self.conn {
            Conn::Client(c) => c.alpn_protocol(),
            Conn::Server(c) => c.alpn_protocol(),
        }
    }

    /// A dial's channel binding, RFC 5929's `tls-server-end-point`: the hash
    /// of the certificate the server showed ([`server_end_point`]), which
    /// SCRAM-SHA-256-PLUS signs into its exchange, so a bound sign-in
    /// relayed through someone else's TLS fails at the server (one the
    /// relay kept from binding, taking `-PLUS` out of the offer, does not:
    /// fennec-wire's `channel_binding=require` refuses that). The one channel
    /// binding PostgreSQL takes. The certificate is the one shown whatever
    /// the dial checked of it: under an unverified dial it is whoever
    /// answered, which is the point -- the server compares it with its own.
    /// An error for an accepted connection, which has no server's.
    pub fn server_end_point(&self) -> Result<Vec<u8>, Error> {
        let shown = match &self.conn {
            Conn::Client(c) => c.peer_certificates().and_then(|c| c.first()),
            Conn::Server(_) => None,
        };
        let cert = shown.ok_or_else(|| config("the server showed no certificate"))?;
        server_end_point(cert.as_ref())
    }

    /// Whether plaintext is ready to read, waiting up to `wait` for it:
    /// `false` when none arrived, an `UnexpectedEof` error when the peer
    /// closed. A wait that runs out never leaves a record half read -- the
    /// part that came stays in rustls's buffer -- and a record that carries
    /// no plaintext (a session ticket, a key update) is taken in and waited
    /// past, so a read after `true` finds bytes, where a peek at the socket
    /// would have woken for a record holding none and left the read to wait
    /// out the socket's own timeout.
    pub fn readable(&mut self, wait: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + wait;
        loop {
            let state = match &mut self.conn {
                Conn::Client(c) => c.process_new_packets(),
                Conn::Server(c) => c.process_new_packets(),
            };
            let state = match state {
                Ok(s) => s,
                Err(e) => {
                    // The alert rustls queued for the peer, then the error.
                    let _ = self.flush_tls();
                    return Err(invalid(e));
                }
            };
            if state.plaintext_bytes_to_read() > 0 {
                return Ok(true);
            }
            if state.peer_has_closed() {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "the peer closed the connection",
                ));
            }
            // What a post-handshake message asked to have sent (a key
            // update's answer) goes out before the wait.
            self.flush_tls()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            let before = self.sock.read_timeout()?;
            // A zero timeout is refused by the socket, and means "forever"
            // to the kernel.
            unless_gone(
                self.sock
                    .set_read_timeout(Some(left.max(Duration::from_millis(1)))),
            )?;
            let got = match &mut self.conn {
                Conn::Client(c) => c.read_tls(&mut &*self.sock),
                Conn::Server(c) => c.read_tls(&mut &*self.sock),
            };
            // What the read took in is read whatever the peer did since.
            unless_gone(self.sock.set_read_timeout(before))?;
            match got {
                Ok(0) => {
                    return Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "the peer closed the connection",
                    ))
                }
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(false)
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// [`Read::read`], a record that comes in parts read by `by`, and a
    /// second past it for every `rate` bytes of it that came in the call
    /// (`0`: none): the first read of the socket waits as the socket's
    /// timeout says, as `read`'s does, and each one after it in the call --
    /// the record not whole yet, which `read` reads again inside one call
    /// until plaintext comes -- the time left at most, the socket's timeout
    /// put back after. A peer sending a record a byte at a time, each
    /// inside the socket's timeout, held a `read` as long as it liked; a
    /// served connection holds a request to a pace with this (fennec-http's
    /// `conn::Paced`), and a record's bytes earn their time as they come,
    /// as a plain request's do, where its plaintext counts only once the
    /// record is whole: a 16 KiB record held to the bound alone was a floor
    /// of 1.6 KiB a second within ten seconds. A wait run out is
    /// `TimedOut`, the part that came kept in rustls's buffer for the next
    /// read. Plaintext already buffered is read with no read of the socket,
    /// as `read` reads it. A `By::Within` whose clock was read is left `By::At`
    /// ([`By::Within`]).
    pub fn read_by(&mut self, buf: &mut [u8], by: &mut By, rate: u64) -> io::Result<usize> {
        let mut before = None;
        let read = self.read_parts_by(buf, by, rate, &mut before);
        if let Some(before) = before {
            unless_gone(self.sock.set_read_timeout(before))?;
        }
        read
    }

    /// [`Self::read_by`]'s reads, `before` the socket's timeout where they
    /// changed it.
    fn read_parts_by(
        &mut self,
        buf: &mut [u8],
        by: &mut By,
        rate: u64,
        before: &mut Option<Option<Duration>>,
    ) -> io::Result<usize> {
        // The bound, named once a part came: `Some(None)` past what the
        // clock can name.
        let mut named = None;
        // Bytes read off the socket in this call, and whether the read
        // waiting now waits under a timeout set here.
        let (mut got, mut timed) = (0u64, false);
        loop {
            let (plain, closed) = self.processed()?;
            if plain || closed {
                return with_stream!(self, s => s.read(buf));
            }
            // What a post-handshake message asked to have sent (a key
            // update's answer) goes out before the wait, as `read` sends it.
            self.flush_tls()?;
            if got > 0 {
                // A bound past what the clock can name -- `Within`
                // centuries, which `+` would panic at -- is none: the
                // socket's own timeout a part, as `read`'s.
                let at = *named.get_or_insert_with(|| match *by {
                    By::At(at) => Some(at),
                    By::Within(within) => {
                        let at = Instant::now().checked_add(within);
                        if let Some(at) = at {
                            *by = By::At(at);
                        }
                        at
                    }
                });
                let earned = match rate {
                    0 => Duration::ZERO,
                    rate => Duration::from_millis(got.saturating_mul(1000) / rate),
                };
                if let Some(at) = at.and_then(|at| at.checked_add(earned)) {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::Error::new(
                            ErrorKind::TimedOut,
                            "a TLS record not whole in time",
                        ));
                    }
                    if before.is_none() {
                        *before = Some(self.sock.read_timeout()?);
                    }
                    // A zero timeout is refused by the socket, and is
                    // "forever" to the kernel.
                    unless_gone(
                        self.sock
                            .set_read_timeout(Some(left.max(Duration::from_millis(1)))),
                    )?;
                    timed = true;
                }
            }
            let read = match &mut self.conn {
                Conn::Client(c) => c.read_tls(&mut &*self.sock),
                Conn::Server(c) => c.read_tls(&mut &*self.sock),
            };
            match read {
                // The end: told as `read` tells it, `close_notify` or not.
                Ok(0) => return with_stream!(self, s => s.read(buf)),
                Ok(n) => got += n as u64,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // The time left ran out in the read (EAGAIN, or Windows'
                // timeout): the bound's, told as one.
                Err(e)
                    if timed && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        "a TLS record not whole in time",
                    ))
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Everything rustls holds to send, sent.
    fn flush_tls(&mut self) -> io::Result<()> {
        match &mut self.conn {
            Conn::Client(c) => send_queued(c, &mut &*self.sock),
            Conn::Server(c) => send_queued(c, &mut &*self.sock),
        }
    }
}

/// Every record `conn` holds to send, written to `to`. A write that took
/// none of them is `WriteZero`, never asked again: `write_tls` returns 0
/// only with nothing queued, which `wants_write` rules out, and a socket's
/// `writev` of bytes takes one at least -- but the loop that read 0 as
/// progress would spin for good the day either did not, where rustls's own
/// `complete_io` reads it as the end. One compare a `writev`, the error a
/// bare kind: one carrying a message is an allocation's code, which had
/// LLVM stop inlining this loop into every write.
fn send_queued<D>(conn: &mut rustls::ConnectionCommon<D>, to: &mut dyn Write) -> io::Result<()> {
    while conn.wants_write() {
        if conn.write_tls(to)? == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
    }
    Ok(())
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        with_stream!(self, s => s.read(buf))
    }
}

/// What a peer did, looked at without waiting ([`TlsStream::peer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    /// Nothing arrived, or records carrying no plaintext (a key update).
    Quiet,
    /// Plaintext waits to be read: the peer sent more.
    Sent,
    /// Its `close_notify`, or its end, came with no plaintext left before
    /// it: closed, or done writing and still reading.
    Ended,
}

impl TlsStream {
    /// What the peer did, looked at without waiting: what has arrived is
    /// taken in and read as TLS, so a `close_notify` -- a record of bytes
    /// -- is the end it is, where a peek at the socket took it for bytes
    /// of a next request. An error is a reset, or a record the session
    /// cannot take (its alert sent back first): the peer can be answered
    /// nothing more. The socket is left blocking.
    pub fn peer(&mut self) -> io::Result<Peer> {
        let state = self.processed()?;
        if state.0 {
            return Ok(Peer::Sent);
        }
        if state.1 {
            return Ok(Peer::Ended);
        }
        self.sock.set_nonblocking(true)?;
        let got = match &mut self.conn {
            Conn::Client(c) => c.read_tls(&mut &*self.sock),
            Conn::Server(c) => c.read_tls(&mut &*self.sock),
        };
        self.sock.set_nonblocking(false)?;
        let ended = match got {
            Ok(n) => n == 0,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                return Ok(Peer::Quiet)
            }
            Err(e) => return Err(e),
        };
        let (plaintext, closed) = self.processed()?;
        Ok(if plaintext {
            Peer::Sent
        } else if ended || closed {
            Peer::Ended
        } else {
            Peer::Quiet
        })
    }

    /// Whether the peer is gone, looked at without waiting ([`Self::peer`]
    /// says [`Peer::Ended`]): a server's client gone while its request is
    /// held.
    pub fn peer_gone(&mut self) -> io::Result<bool> {
        Ok(self.peer()? == Peer::Ended)
    }

    /// The records arrived, taken in: whether plaintext waits, and whether
    /// the peer's `close_notify` came. A record refused has its alert sent
    /// before the error.
    fn processed(&mut self) -> io::Result<(bool, bool)> {
        let state = match &mut self.conn {
            Conn::Client(c) => c.process_new_packets(),
            Conn::Server(c) => c.process_new_packets(),
        };
        match state {
            Ok(s) => Ok((s.plaintext_bytes_to_read() > 0, s.peer_has_closed())),
            Err(e) => {
                let _ = self.flush_tls();
                Err(invalid(e))
            }
        }
    }

    /// Whether records are queued that the socket has not taken: a write
    /// on a non-blocking socket that would have blocked left them, for the
    /// next write or [`Write::flush`] to send first.
    pub fn has_unsent(&self) -> bool {
        match &self.conn {
            Conn::Client(c) => c.wants_write(),
            Conn::Server(c) => c.wants_write(),
        }
    }

    /// Sends `close_notify`, the end of what this side writes, and whatever
    /// was queued before it.
    pub fn close(&mut self) -> io::Result<()> {
        match &mut self.conn {
            Conn::Client(c) => c.send_close_notify(),
            Conn::Server(c) => c.send_close_notify(),
        }
        self.flush_tls()
    }

    /// The socket beneath, the TLS session let go of: once [`Self::close`]
    /// has sent its end, what is left is to read off what the peer still
    /// sends before closing it. Shared with the handles [`Self::socket`]
    /// gave out, open while any of them is.
    pub fn into_socket(self) -> Arc<TcpStream> {
        self.sock
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_vectored(&[io::IoSlice::new(buf)])
    }

    /// The slices taken as one plaintext, so a small answer's head and body
    /// go in one record, and the records sent at once, in one `writev`
    /// (rustls's own queue): written a slice at a time, each was a record
    /// and a send of its own. Unlike rustls's `Stream`, a write never reads:
    /// one that took nothing there waited for the peer to send. What an
    /// earlier write left queued goes first; a failure sending what this
    /// one took is the next call's, the plaintext being taken (rustls's
    /// rule too), and [`Write::flush`] tells it. Returning that failure
    /// here was weighed and refused: an error says nothing was taken, so
    /// `write_all` and fennec-http's `write_parts`, which write again on
    /// `Interrupted`, would send the plaintext twice, and fennec-http's
    /// `write_or_hold`, which holds a non-blocking stream on an `Ok` that
    /// left records queued ([`Self::has_unsent`]), would end a node stream
    /// on the trailing `WouldBlock` whenever its reader fell a socket's
    /// buffer behind (`a_write_that_would_block_takes_its_plaintext`).
    fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        self.flush_tls()?;
        let n = match &mut self.conn {
            Conn::Client(c) => c.writer().write_vectored(bufs)?,
            Conn::Server(c) => c.writer().write_vectored(bufs)?,
        };
        let _ = self.flush_tls();
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.conn {
            Conn::Client(c) => c.writer().flush()?,
            Conn::Server(c) => c.writer().flush()?,
        }
        self.flush_tls()
    }
}

#[cfg(test)]
mod tests {
    //! A private CA made as each test runs (rcgen, this crate's dev-dependency
    //! alone), a server on a port of its own, and the dials it is held to.

    use super::end_point::{der, OID, SEQUENCE};
    use super::*;
    use rcgen::{
        date_time_ymd, BasicConstraints, CertificateParams, CertifiedIssuer, DnType,
        ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
    };
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    struct Ca {
        cert: CertifiedIssuer<'static, KeyPair>,
    }

    fn ca(name: &str) -> Ca {
        let key = KeyPair::generate().unwrap();
        let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        p.distinguished_name.push(DnType::CommonName, name);
        p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        p.not_before = date_time_ymd(2026, 1, 1);
        p.not_after = date_time_ymd(2126, 1, 1);
        Ca {
            cert: CertifiedIssuer::self_signed(p, key).unwrap(),
        }
    }

    /// A server certificate `ca` signs for `names`: its PEM and its key's.
    fn leaf(ca: &Ca, names: &[&str]) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut p = CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>())
            .unwrap();
        p.distinguished_name.push(DnType::CommonName, names[0]);
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.not_before = date_time_ymd(2026, 1, 1);
        p.not_after = date_time_ymd(2126, 1, 1);
        let cert = p.signed_by(&key, &ca.cert).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    fn server_for(ca: &Ca, names: &[&str]) -> Server {
        let (chain, key) = leaf(ca, names);
        Server::from_pem(chain.as_bytes(), key.as_bytes()).unwrap()
    }

    /// One connection served: the handshake, then four bytes read and `reply`
    /// written. What came over TLS, or how the handshake ended, on the channel.
    fn serve(
        server: Server,
        reply: &'static [u8],
    ) -> (u16, mpsc::Receiver<Result<Vec<u8>, String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut s = match server.accept(sock) {
                Ok(s) => s,
                Err(e) => return tx.send(Err(e.to_string())).unwrap(),
            };
            let mut got = [0u8; 4];
            let r = s.read_exact(&mut got).map_err(|e| e.to_string());
            if r.is_ok() {
                s.write_all(reply).unwrap();
                s.flush().unwrap();
            }
            tx.send(r.map(|()| got.to_vec())).unwrap();
        });
        (port, rx)
    }

    fn dial(client: &Client, port: u16, name: &str) -> Result<TlsStream, Error> {
        client.dial(TcpStream::connect(("127.0.0.1", port)).unwrap(), name)
    }

    fn trusting(ca: &Ca) -> Client {
        Client::trusting(&[ca.cert.der()]).unwrap()
    }

    fn ping(s: &mut TlsStream) -> Vec<u8> {
        s.write_all(b"ping").unwrap();
        s.flush().unwrap();
        let mut got = [0u8; 4];
        s.read_exact(&mut got).unwrap();
        got.to_vec()
    }

    #[test]
    fn a_good_handshake_carries_bytes_both_ways() {
        let ca = ca("fennec test CA");
        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let mut s = dial(&trusting(&ca), port, "localhost").unwrap();
        assert_eq!(ping(&mut s), b"pong");
        assert_eq!(served.recv().unwrap().unwrap(), b"ping");
        assert_eq!(s.alpn_protocol(), None, "no ALPN unless asked for");
    }

    #[test]
    fn alpn_is_settled_per_use() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]).alpn(&[b"http/1.1"]);
        let (port, served) = serve(server, b"pong");
        let mut s = dial(
            &trusting(&ca).alpn(&[b"h2", b"http/1.1"]),
            port,
            "localhost",
        )
        .unwrap();
        assert_eq!(s.alpn_protocol(), Some(&b"http/1.1"[..]));
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();
    }

    /// The name dialed is not the certificate's: refused in the dial, and the
    /// server never read a byte of the caller's.
    #[test]
    fn a_name_the_certificate_does_not_hold_is_refused_before_a_byte_is_sent() {
        let ca = ca("fennec test CA");
        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let e = dial(&trusting(&ca), port, "127.0.0.1").unwrap_err();
        assert!(
            matches!(e, Error::Certificate(_)) && e.to_string().contains("not valid for name"),
            "{e}"
        );
        let at_server = served.recv().unwrap().unwrap_err();
        assert!(at_server.contains("alert"), "{at_server}");
    }

    #[test]
    fn an_unknown_issuer_is_refused_before_a_byte_is_sent() {
        let (ca, other) = (ca("fennec test CA"), ca("another CA"));
        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let e = dial(&trusting(&other), port, "localhost").unwrap_err();
        assert!(
            matches!(e, Error::Certificate(_)) && e.to_string().contains("UnknownIssuer"),
            "{e}"
        );
        let at_server = served.recv().unwrap().unwrap_err();
        assert!(at_server.contains("alert"), "{at_server}");
    }

    /// Mozilla's roots, which the default client trusts, never signed a CA
    /// made a moment ago.
    #[test]
    fn the_default_roots_refuse_a_private_ca() {
        assert!(
            Client::new().roots.len() > 100,
            "webpki-roots is compiled in"
        );
        let ca = ca("fennec test CA");
        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let e = dial(&Client::new(), port, "localhost").unwrap_err();
        assert!(e.to_string().contains("UnknownIssuer"), "{e}");
        served.recv().unwrap().unwrap_err();
    }

    /// `verify-ca`: the chain is checked, the name is not.
    #[test]
    fn chain_only_takes_any_name_under_its_ca_and_nothing_else() {
        let (ca, other) = (ca("fennec test CA"), ca("another CA"));
        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let mut s = dial(&trusting(&ca).chain_only(), port, "127.0.0.1").unwrap();
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();

        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let e = dial(&trusting(&other).chain_only(), port, "localhost").unwrap_err();
        assert!(e.to_string().contains("UnknownIssuer"), "{e}");
        served.recv().unwrap().unwrap_err();
    }

    /// `prefer` and `require`: any certificate, any name, a name no
    /// certificate could hold included.
    #[test]
    fn unverified_takes_any_certificate() {
        let ca = ca("fennec test CA");
        for name in [
            "localhost",
            "db.example",
            "127.0.0.1",
            "a_container",
            "no such host",
        ] {
            let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
            let mut s = dial(&Client::unverified(), port, name).unwrap();
            assert_eq!(ping(&mut s), b"pong", "{name}");
            served.recv().unwrap().unwrap();
        }
        let ca = self::ca("fennec test CA");
        let (port, _served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let e = dial(&trusting(&ca), port, "no such host").unwrap_err();
        assert!(matches!(e, Error::Config(_)), "{e}");
    }

    #[test]
    fn trusting_nothing_or_something_else_is_an_error() {
        assert!(Client::trusting::<&[u8]>(&[]).is_err());
        assert!(Client::trusting(&[b"not a certificate".as_slice()]).is_err());
        let ca = ca("fennec test CA");
        let ders = pem_certs(ca.cert.pem().as_bytes()).unwrap();
        assert_eq!(ders, vec![ca.cert.der().to_vec()]);
        assert!(pem_certs(b"").unwrap().is_empty());
    }

    #[test]
    fn a_server_is_read_from_its_pem_files() {
        let dir = std::env::temp_dir().join(format!("fennec-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ca = ca("fennec test CA");
        let (chain, key) = leaf(&ca, &["localhost"]);
        let (chain_at, key_at) = (dir.join("server.pem"), dir.join("server.key"));
        std::fs::write(&chain_at, &chain).unwrap();
        std::fs::write(&key_at, &key).unwrap();

        let server = Server::from_pem_files(&chain_at, &key_at).unwrap();
        let (port, served) = serve(server, b"pong");
        let mut s = dial(&trusting(&ca), port, "localhost").unwrap();
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();

        let missing = dir.join("missing.key");
        let e = Server::from_pem_files(&chain_at, &missing).unwrap_err();
        assert!(e.to_string().contains("missing.key"), "{e}");
        // The certificate where the key should be: no key in it.
        let e = Server::from_pem_files(&chain_at, &chain_at).unwrap_err();
        assert!(e.to_string().contains("private key"), "{e}");
        // A key that is not the certificate's.
        let (_, stranger) = leaf(&ca, &["localhost"]);
        let e = Server::from_pem(chain.as_bytes(), stranger.as_bytes()).unwrap_err();
        assert!(e.to_string().contains("do not serve"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Files an editor saved with a byte order mark read as they read
    /// without it: the mark hid the first `-----BEGIN` line, so of a bundle
    /// the first CA was trusted by no dial, and nothing said so.
    #[test]
    fn a_pem_file_behind_a_byte_order_mark_is_read_whole() {
        let dir = std::env::temp_dir().join(format!("fennec-tls-marked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = (ca("first"), ca("second"));
        let (chain, key) = leaf(&first, &["localhost"]);
        let marked = |name: &str, pem: &str| {
            let at = dir.join(name);
            std::fs::write(&at, format!("\u{feff}{pem}")).unwrap();
            at
        };
        let bundle = marked("ca.pem", &(first.cert.pem() + &second.cert.pem()));
        let (chain_at, key_at) = (marked("s.pem", &chain), marked("s.key", &key));

        let server = Server::from_pem_files(&chain_at, &key_at).unwrap();
        let (port, served) = serve(server, b"pong");
        let client = Client::trusting_pem_file(&bundle).unwrap();
        assert_eq!(client.roots.len(), 2);
        let mut s = dial(&client, port, "localhost").unwrap();
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The wait the PostgreSQL follower makes for its next message: none in
    /// time is `false` with nothing lost, a record is `true`, an end an error.
    #[test]
    fn readable_waits_for_plaintext_and_tells_an_end() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (go, wait) = mpsc::channel::<()>();
        let served = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let mut s = server.accept(sock).unwrap();
            wait.recv().unwrap();
            s.write_all(b"x").unwrap();
            s.flush().unwrap();
            wait.recv().unwrap();
            // Dropped: the socket closes.
        });
        let mut s = dial(&trusting(&ca), port, "localhost").unwrap();
        let before = s.get_ref().read_timeout().unwrap();
        assert!(!s.readable(Duration::from_millis(50)).unwrap());
        assert_eq!(
            s.get_ref().read_timeout().unwrap(),
            before,
            "the socket's timeout is put back"
        );
        go.send(()).unwrap();
        assert!(s.readable(Duration::from_secs(10)).unwrap());
        let mut one = [0u8; 1];
        s.read_exact(&mut one).unwrap();
        assert_eq!(&one, b"x");
        go.send(()).unwrap();
        served.join().unwrap();
        let e = s.readable(Duration::from_secs(10)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
    }

    /// The handle the system knows a socket by, to tell the session's own
    /// from a `dup` of it.
    #[cfg(unix)]
    fn handle(s: &TcpStream) -> u64 {
        use std::os::fd::AsRawFd;
        s.as_raw_fd() as u64
    }

    #[cfg(windows)]
    fn handle(s: &TcpStream) -> u64 {
        use std::os::windows::io::AsRawSocket;
        s.as_raw_socket()
    }

    /// A timeout and a mode set through [`TlsStream::socket`] bound a read
    /// through the session: the session's own handle, where a `dup`'s are
    /// its own on Windows and a read through the session waited with none.
    /// The peer sends nothing, and ends only once told or at 20 s, so a
    /// read the timeout did not bound reads that end, not a timeout. On
    /// Linux and macOS a `dup` shares the socket's file description, and
    /// the timings would pass over one: the handles' numbers, a dial's and
    /// an accept's, tell it on every platform.
    #[cfg(any(unix, windows))]
    #[test]
    fn what_is_set_through_the_socket_bounds_the_session() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (done, wait) = mpsc::channel::<()>();
        let served = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let s = server.accept(sock).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(20));
            assert_eq!(handle(&s.socket()), handle(s.get_ref()), "an accept's");
        });
        let mut s = dial(&trusting(&ca), port, "localhost").unwrap();
        let within = Duration::from_millis(300);
        let sock = s.socket();
        assert_eq!(handle(&sock), handle(s.get_ref()), "a dial's");
        sock.set_read_timeout(Some(within)).unwrap();
        let started = Instant::now();
        let e = s.read(&mut [0u8; 16]).unwrap_err();
        let took = started.elapsed();
        assert!(
            matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            "{e} after {took:?}"
        );
        // A timeout's wait, Windows' clock ticks of 15.6 ms aside: not a
        // non-blocking read's at once.
        assert!(took >= within - Duration::from_millis(50), "{took:?}");
        sock.set_read_timeout(None).unwrap();
        sock.set_nonblocking(true).unwrap();
        let e = s.read(&mut [0u8; 16]).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WouldBlock, "{e}");
        assert_eq!(s.get_ref().read_timeout().unwrap(), None);
        done.send(()).unwrap();
        served.join().unwrap();
    }

    /// A handshake trickled a byte at a time, each well inside the bound,
    /// is cut at the bound as a whole: a timeout a read held a thread for
    /// as long as the client kept sending.
    #[test]
    fn accept_within_bounds_the_whole_handshake() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let trickle = thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            // A record header claiming a ClientHello, then a byte a while.
            let _ = s.write_all(&[0x16, 0x03, 0x01, 0x02, 0x00]);
            for _ in 0..100 {
                thread::sleep(Duration::from_millis(100));
                if s.write_all(&[0x01]).is_err() {
                    return;
                }
            }
        });
        let (sock, _) = listener.accept().unwrap();
        let within = Duration::from_millis(600);
        let started = Instant::now();
        let e = server.accept_within(sock, within).unwrap_err();
        let took = started.elapsed();
        assert!(
            matches!(&e, Error::Io(io) if io.kind() == ErrorKind::TimedOut),
            "{e}"
        );
        assert!(took >= within, "{took:?}");
        // The trickle goes on for ten seconds: cut well before it ends.
        assert!(took < Duration::from_secs(5), "{took:?}");
        trickle.join().unwrap();
    }

    /// A [`proxy`]'s gate: what the client sends passed on at once.
    const AT_ONCE: usize = usize::MAX;
    /// A [`proxy`]'s gate: a byte every 50 ms.
    const TRICKLED: usize = usize::MAX - 1;

    /// Between a client and the listener at `port`, a proxy passing on what
    /// the client sends as `gate` says -- [`AT_ONCE`], [`TRICKLED`], or a
    /// count: that many bytes at once, in one write, then nothing until the
    /// gate changes. Its port. A test leaves the gate [`AT_ONCE`], so the
    /// proxy ends with its client.
    fn proxy(port: u16, gate: Arc<std::sync::atomic::AtomicUsize>) -> u16 {
        use std::sync::atomic::Ordering::SeqCst;
        let front = TcpListener::bind("127.0.0.1:0").unwrap();
        let front_port = front.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut from, _) = front.accept().unwrap();
            let mut to = TcpStream::connect(("127.0.0.1", port)).unwrap();
            to.set_nodelay(true).unwrap();
            let (mut back_from, mut back_to) = (to.try_clone().unwrap(), from.try_clone().unwrap());
            thread::spawn(move || {
                let _ = io::copy(&mut back_from, &mut back_to);
            });
            let mut buf = [0u8; 4096];
            while let Ok(n) = from.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut i = 0;
                while i < n {
                    let passed = match gate.load(SeqCst) {
                        AT_ONCE => to.write_all(&buf[i..n]).map(|()| n - i),
                        TRICKLED => {
                            thread::sleep(Duration::from_millis(50));
                            to.write_all(&buf[i..=i]).map(|()| 1)
                        }
                        0 => {
                            thread::sleep(Duration::from_millis(5));
                            Ok(0)
                        }
                        // Taken from the count only where the test did not
                        // change the gate meanwhile.
                        g => match gate.compare_exchange(g, g - g.min(n - i), SeqCst, SeqCst) {
                            Ok(_) => {
                                let k = g.min(n - i);
                                to.write_all(&buf[i..i + k]).map(|()| k)
                            }
                            Err(_) => Ok(0),
                        },
                    };
                    match passed {
                        Ok(k) => i += k,
                        Err(_) => return,
                    }
                }
            }
        });
        front_port
    }

    /// A session through a [`proxy`] whose gate is `gate`: the server's
    /// end, its socket's read timeout ten seconds, and the client's.
    fn proxied(gate: &Arc<std::sync::atomic::AtomicUsize>) -> (TlsStream, TlsStream) {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let front = proxy(listener.local_addr().unwrap().port(), Arc::clone(gate));
        let client = trusting(&ca);
        let dialed = thread::spawn(move || dial(&client, front, "localhost").unwrap());
        let (sock, _) = listener.accept().unwrap();
        let s = server.accept_within(sock, Duration::from_secs(10)).unwrap();
        let c = dialed.join().unwrap();
        s.get_ref()
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        (s, c)
    }

    /// A record trickled a byte at a time, each well inside the socket's
    /// timeout, is a `read_by` timed out at its bound, where `read` read
    /// on as long as the bytes came; the part that came is kept, and read
    /// whole once the rest comes, the socket's timeout put back. `Within`
    /// is left `At` the bound from the record's first part.
    #[test]
    fn read_by_bounds_a_record_that_comes_in_parts() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let gate = Arc::new(AtomicUsize::new(AT_ONCE));
        let (mut s, mut c) = proxied(&gate);

        // 200 bytes of plaintext, a record of some 220: eleven seconds a
        // byte at a time, each 50 ms inside the socket's ten.
        gate.store(TRICKLED, SeqCst);
        let sent: Vec<u8> = (0..200u8).collect();
        c.write_all(&sent).unwrap();
        c.flush().unwrap();
        let mut buf = [0u8; 256];
        let within = Duration::from_millis(400);
        let started = Instant::now();
        let mut by = By::Within(within);
        let e = s.read_by(&mut buf, &mut by, 0).unwrap_err();
        let took = started.elapsed();
        assert_eq!(e.kind(), ErrorKind::TimedOut, "{e}");
        assert!(took >= within, "{took:?}");
        // The clock was read once the first part came, after `started`.
        match by {
            By::At(at) => assert!(at >= started + within, "{:?}", at - started),
            By::Within(_) => panic!("the bound its first part named was not written back"),
        }
        assert_eq!(
            s.get_ref().read_timeout().unwrap(),
            Some(Duration::from_secs(10)),
            "the socket's timeout is put back"
        );
        // The rest at once: the record is read whole, its first part kept.
        gate.store(AT_ONCE, SeqCst);
        let by = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while got.len() < sent.len() {
            let n = s.read_by(&mut buf, &mut By::At(by), 0).unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, sent);

        // A bound past what the clock can name is none, never a panic at
        // `+`: a record of some 23 bytes in parts, read on under the
        // socket's own timeout, its bytes earning nothing past it.
        gate.store(TRICKLED, SeqCst);
        c.write_all(b"x").unwrap();
        c.flush().unwrap();
        let mut by = By::Within(Duration::MAX);
        let n = s.read_by(&mut buf, &mut by, 1024).unwrap();
        assert_eq!(&buf[..n], b"x");
        assert_eq!(by, By::Within(Duration::MAX));
        gate.store(AT_ONCE, SeqCst);
    }

    /// A record's bytes earn it time as they come, `rate` of them a second:
    /// one whose first 150 bytes came at once, and the rest not, is cut no
    /// sooner than its bound and the 750 ms they earned at 200 a second --
    /// with no rate, at its bound -- and read whole once the rest comes.
    /// Its plaintext counts for nothing until it is whole: a 16 KiB record
    /// held to the bound alone had to come at 1.6 KiB a second.
    #[test]
    fn read_by_earns_a_records_time_by_its_bytes() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let gate = Arc::new(AtomicUsize::new(AT_ONCE));
        let (mut s, mut c) = proxied(&gate);

        // 150 bytes of a record of some 220 passed in one write: the
        // server's first read of the record takes them whole.
        gate.store(150, SeqCst);
        let sent: Vec<u8> = (0..200u8).collect();
        c.write_all(&sent).unwrap();
        c.flush().unwrap();
        let mut buf = [0u8; 256];
        let within = Duration::from_millis(400);
        let started = Instant::now();
        let e = s
            .read_by(&mut buf, &mut By::Within(within), 200)
            .unwrap_err();
        let took = started.elapsed();
        assert_eq!(e.kind(), ErrorKind::TimedOut, "{e}");
        assert!(took >= within + Duration::from_millis(750), "{took:?}");

        gate.store(AT_ONCE, SeqCst);
        let by = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while got.len() < sent.len() {
            let n = s.read_by(&mut buf, &mut By::At(by), 200).unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, sent);
    }

    /// A client that finishes its handshake, writes and closes at once is
    /// read: its kernel answers the session tickets the server sends after
    /// the handshake with a reset, and macOS refuses a timeout on a socket
    /// reset (EINVAL), which failed a handshake already done as the
    /// timeouts were put back. Many times over, for the reset to land in
    /// the gap between the tickets and the timeouts.
    #[test]
    fn a_client_closing_right_after_its_handshake_is_read() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let client = trusting(&ca);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        for _ in 0..300 {
            let c = client.clone();
            let writer = thread::spawn(move || {
                let mut s = dial(&c, port, "localhost").unwrap();
                s.write_all(b"ping").unwrap();
                s.flush().unwrap();
            });
            let (sock, _) = listener.accept().unwrap();
            let mut s = server.accept_within(sock, Duration::from_secs(10)).unwrap();
            writer.join().unwrap();
            // Its end, a reset or not, comes after what it wrote; the
            // timeout bounds the read should it not.
            unless_gone(s.get_ref().set_read_timeout(Some(Duration::from_secs(10)))).unwrap();
            let mut got = Vec::new();
            let _ = s.read_to_end(&mut got);
            assert_eq!(got, b"ping");
        }
    }

    /// A dial bounded as a whole: a server trickling its first record a
    /// byte a while is a timeout at the bound, and one that finishes is
    /// dialed, the socket's timeouts left unset; a certificate refused is
    /// told so, the server told by an alert with nothing of the client's
    /// sent.
    #[test]
    fn dial_within_bounds_the_whole_handshake() {
        let (ca, theirs) = (ca("fennec test CA"), ca("another CA"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let trickle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // A record header claiming a ServerHello, then a byte a while.
            let _ = s.write_all(&[0x16, 0x03, 0x03, 0x02, 0x00]);
            for _ in 0..100 {
                thread::sleep(Duration::from_millis(100));
                if s.write_all(&[0x02]).is_err() {
                    return;
                }
            }
        });
        let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let within = Duration::from_millis(600);
        let started = Instant::now();
        let e = trusting(&ca)
            .dial_within(sock, "localhost", within)
            .unwrap_err();
        let took = started.elapsed();
        assert!(
            matches!(&e, Error::Io(io) if io.kind() == ErrorKind::TimedOut),
            "{e}"
        );
        assert!(took >= within, "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        trickle.join().unwrap();

        let (port, served) = serve(server_for(&ca, &["localhost"]), b"pong");
        let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut s = trusting(&ca)
            .dial_within(sock, "localhost", Duration::from_secs(10))
            .unwrap();
        assert_eq!(s.get_ref().read_timeout().unwrap(), None);
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();

        // Another CA's certificate, and the CA's for another name.
        for (signer, name, why) in [
            (&theirs, "localhost", "UnknownIssuer"),
            (&ca, "other.example", "not valid for name"),
        ] {
            let (port, served) = serve(server_for(signer, &["localhost"]), b"pong");
            let sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let refused = trusting(&ca)
                .dial_within(sock, name, Duration::from_secs(10))
                .unwrap_err();
            assert!(matches!(&refused, Error::Certificate(_)), "{refused}");
            assert!(refused.to_string().contains(why), "{refused}");
            // The server reads the client's alert, never a byte of a
            // request.
            let e = served.recv().unwrap().unwrap_err();
            assert!(e.contains("alert"), "{e}");
        }
    }

    /// [`REFUSAL`], written in place of a handshake, is an alert a client
    /// reports as the server's.
    #[test]
    fn a_refusal_is_an_alert_the_client_reports() {
        let ca = ca("fennec test CA");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let refused = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.write_all(&REFUSAL).unwrap();
            sock.shutdown(std::net::Shutdown::Write).unwrap();
            // What the client sends is read off before the close.
            let _ = sock.read_to_end(&mut Vec::new());
        });
        let e = dial(&trusting(&ca), port, "localhost").unwrap_err();
        assert!(
            matches!(e, Error::Alert(_)) && e.to_string().contains("InternalError"),
            "{e}"
        );
        refused.join().unwrap();
    }

    /// A server's look at a held client: there while it sends nothing, gone
    /// at its `close_notify` or its end, there again while plaintext waits.
    #[test]
    fn peer_gone_tells_a_close_from_a_quiet_client() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = trusting(&ca);
        for how in ["close_notify", "end"] {
            let dialed = {
                let client = client.clone();
                thread::spawn(move || dial(&client, port, "localhost").unwrap())
            };
            let (sock, _) = listener.accept().unwrap();
            let mut s = server.accept(sock).unwrap();
            let mut c = dialed.join().unwrap();
            assert_eq!(s.peer().unwrap(), Peer::Quiet, "{how}: quiet is not gone");
            c.write_all(b"next").unwrap();
            c.flush().unwrap();
            // Plaintext waiting is a client there, however it ends after.
            while !s.readable(Duration::from_millis(10)).unwrap() {}
            match how {
                "close_notify" => c.close().unwrap(),
                _ => c.get_ref().shutdown(std::net::Shutdown::Write).unwrap(),
            }
            thread::sleep(Duration::from_millis(50));
            assert_eq!(s.peer().unwrap(), Peer::Sent, "{how}: plaintext waits");
            let mut got = [0u8; 4];
            s.read_exact(&mut got).unwrap();
            let started = Instant::now();
            while !s.peer_gone().unwrap() {
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "{how}: never gone"
                );
                thread::sleep(Duration::from_millis(5));
            }
            assert!(!s
                .get_ref()
                .read_timeout()
                .unwrap()
                .is_some_and(|d| d.is_zero()));
        }
    }

    /// A write's slices are one plaintext, sent with no read: the reader at
    /// the other end gets them whole, and a write of nothing returns at
    /// once where rustls's `Stream` waited for the peer to send.
    #[test]
    fn a_vectored_write_sends_its_slices_and_never_reads() {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dialed = {
            let client = trusting(&ca);
            thread::spawn(move || dial(&client, port, "localhost").unwrap())
        };
        let (sock, _) = listener.accept().unwrap();
        let mut s = server.accept(sock).unwrap();
        let mut c = dialed.join().unwrap();
        // Would block for good on a read: the client sends nothing.
        s.get_ref()
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let started = Instant::now();
        assert_eq!(s.write(&[]).unwrap(), 0);
        s.flush().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        let parts = [
            io::IoSlice::new(b"HTTP/1.1 200 OK\r\n\r\n"),
            io::IoSlice::new(b"body"),
        ];
        assert_eq!(s.write_vectored(&parts).unwrap(), 23);
        s.flush().unwrap();
        assert!(!s.has_unsent());
        let mut got = [0u8; 23];
        c.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"HTTP/1.1 200 OK\r\n\r\nbody");
    }

    /// A session on a socket of its own: the server's end, then the
    /// client's.
    fn pair() -> (TlsStream, TlsStream) {
        let ca = ca("fennec test CA");
        let server = server_for(&ca, &["localhost"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dialed = {
            let client = trusting(&ca);
            thread::spawn(move || dial(&client, port, "localhost").unwrap())
        };
        let (sock, _) = listener.accept().unwrap();
        let s = server.accept(sock).unwrap();
        (s, dialed.join().unwrap())
    }

    /// A write on a socket that would block takes its plaintext all the
    /// same: `Ok` of what it took, the records the socket had no room for
    /// queued ([`TlsStream::has_unsent`]), and a blocking `flush` sends
    /// them -- the reader gets every byte taken, once and in order, as
    /// fennec-http's `write_or_hold` has it of a node stream whose reader
    /// fell behind. A write that errs took nothing. A send that fails once
    /// the plaintext is taken is the next call's too: the write is `Ok`,
    /// its record kept, and `flush` tells the failure.
    #[test]
    fn a_write_that_would_block_takes_its_plaintext() {
        // Byte `i` of what the client sends is `i % 251`: a byte sent
        // twice, or lost, shows.
        let pattern: Vec<u8> = (0..(1u32 << 20) + 251).map(|i| (i % 251) as u8).collect();
        let from = |at: usize| &pattern[at % 251..][..1 << 20];
        let (s, mut c) = pair();
        c.get_ref().set_nonblocking(true).unwrap();
        // The server reads nothing yet: the sockets' buffers fill, a write
        // taking 64 KiB at most (rustls's queue).
        let mut at = 0;
        while !c.has_unsent() {
            assert!(
                at < 1 << 30,
                "{at} bytes taken, and the socket never filled"
            );
            let n = c.write(from(at)).unwrap();
            assert!(n > 0);
            at += n;
        }
        // What is queued goes first: a write that cannot send it takes
        // nothing, and says so by its error.
        match c.write(from(at)) {
            Ok(n) => at += n,
            Err(e) => assert_eq!(e.kind(), ErrorKind::WouldBlock, "{e}"),
        }
        let reader = thread::spawn(move || {
            let mut s = s;
            s.get_ref()
                .set_read_timeout(Some(Duration::from_secs(60)))
                .unwrap();
            let mut got = Vec::new();
            // The client's end comes with no `close_notify`.
            let end = s.read_to_end(&mut got).unwrap_err();
            (got, end)
        });
        c.get_ref().set_nonblocking(false).unwrap();
        c.flush().unwrap();
        assert!(!c.has_unsent());
        // A record's send that fails: the socket's write side is shut.
        c.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(c.write(b"x").unwrap(), 1, "the plaintext is taken");
        assert!(c.has_unsent(), "its record kept");
        c.flush().unwrap_err();
        c.write(b"y").unwrap_err();
        let (got, end) = reader.join().unwrap();
        assert_eq!(end.kind(), ErrorKind::UnexpectedEof, "{end}");
        assert_eq!(got.len(), at);
        assert!(
            got.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8),
            "every byte taken is sent once, in order"
        );
    }

    /// A socket that takes no byte of a record is `WriteZero`, asked once,
    /// the record kept: the loop that read 0 as progress asked again for
    /// good.
    #[test]
    fn a_socket_taking_nothing_is_write_zero_never_a_spin() {
        /// Takes nothing, then fails whatever it is asked.
        struct Full(usize);
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => Ok(0),
                    _ => Err(io::Error::other("asked again")),
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let client = trusting(&ca("fennec test CA"));
        let name = ServerName::try_from("localhost").unwrap();
        // A client's hello, queued and not sent.
        let mut conn = ClientConnection::new(Arc::clone(&client.config), name).unwrap();
        assert!(conn.wants_write());
        let mut full = Full(0);
        let e = send_queued(&mut conn, &mut full).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::WriteZero, "{e}");
        assert_eq!(full.0, 1);
        assert!(conn.wants_write(), "the record kept");
    }

    /// `plain` sealed into records by `s`'s session and handed back, not
    /// sent: the bytes its socket would have taken.
    fn sealed(s: &mut TlsStream, plain: &[u8]) -> Vec<u8> {
        assert!(!s.has_unsent());
        let mut wire = Vec::new();
        match &mut s.conn {
            Conn::Client(c) => {
                c.writer().write_all(plain).unwrap();
                send_queued(c, &mut wire).unwrap();
            }
            Conn::Server(c) => {
                c.writer().write_all(plain).unwrap();
                send_queued(c, &mut wire).unwrap();
            }
        }
        wire
    }

    /// A server gone in the middle of an answer -- its TCP ended with no
    /// `close_notify`, after a whole record or inside one -- is
    /// `UnexpectedEof` to its client once what came whole is read, never
    /// `InvalidData`: fennec-bucket's `get` asks for the rest of a read cut
    /// off on the first and refuses the answer on the second, so a cut
    /// read as `InvalidData` would fail every read an HTTPS store's
    /// connection cut short. A record changed in flight is `InvalidData`,
    /// the line between the two. rustls's `Reader` says so today; this
    /// holds it across its versions.
    #[test]
    fn a_cut_with_no_close_notify_is_unexpected_eof_never_invalid_data() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nETag: \"e\"\r\n\r\n";
        for cut in ["after a record", "inside a record", "a record changed"] {
            let (mut s, mut c) = pair();
            c.get_ref()
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            // The head and 400 bytes of the body, whole records; the
            // rest, a record of its own, sent as the cut has it.
            s.write_all(head).unwrap();
            s.write_all(&[7; 400]).unwrap();
            s.flush().unwrap();
            let mut rest = sealed(&mut s, &[7; 600]);
            match cut {
                "after a record" => rest.clear(),
                "inside a record" => rest.truncate(rest.len() / 2),
                _ => *rest.last_mut().unwrap() ^= 1,
            }
            let mut sock = s.get_ref();
            sock.write_all(&rest).unwrap();
            sock.shutdown(std::net::Shutdown::Write).unwrap();
            let mut got = Vec::new();
            let e = c.read_to_end(&mut got).unwrap_err();
            if cut == "a record changed" {
                assert_eq!(e.kind(), ErrorKind::InvalidData, "{cut}: {e}");
            } else {
                assert_eq!(e.kind(), ErrorKind::UnexpectedEof, "{cut}: {e}");
                assert_eq!(
                    got.len(),
                    head.len() + 400,
                    "{cut}: what came whole is read"
                );
            }
        }
    }

    /// The certificates the HTTPS listeners' tests serve and trust, in
    /// `crates/fennec-http/tests/certs` -- fennec-server's, fennec-shard's
    /// and the JS client's tests read them there too: the server's chain is
    /// good for `localhost`, `127.0.0.1` and `::1` under `ca.pem`,
    /// `other.key` is a key that is not its, and `renewed.pem` and
    /// `renewed.key` are its renewal -- the same names under the same CA, a
    /// certificate and key of their own -- for the listeners' renewal
    /// tests. `FENNEC_WRITE_CERTS=1 cargo test -p fennec-tls http_certs`
    /// writes them again (valid 2026 to 2126).
    #[test]
    fn http_certs() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fennec-http/tests/certs");
        let names = ["localhost", "127.0.0.1", "::1"];
        if std::env::var_os("FENNEC_WRITE_CERTS").is_some() {
            std::fs::create_dir_all(&dir).unwrap();
            let ca = ca("fennec test CA");
            let (chain, key) = leaf(&ca, &names);
            std::fs::write(dir.join("ca.pem"), ca.cert.pem()).unwrap();
            std::fs::write(dir.join("server.pem"), chain).unwrap();
            std::fs::write(dir.join("server.key"), key).unwrap();
            let other = KeyPair::generate().unwrap();
            std::fs::write(dir.join("other.key"), other.serialize_pem()).unwrap();
            let (chain, key) = leaf(&ca, &names);
            std::fs::write(dir.join("renewed.pem"), chain).unwrap();
            std::fs::write(dir.join("renewed.key"), key).unwrap();
        }
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let ca = Client::trusting(&pem_certs(&read("ca.pem")).unwrap()).unwrap();
        for (pem, key) in [("server.pem", "server.key"), ("renewed.pem", "renewed.key")] {
            let server = Server::from_pem(&read(pem), &read(key)).unwrap();
            for name in ["localhost", "127.0.0.1"] {
                let (port, served) = serve(server.clone(), b"pong");
                let mut s = dial(&ca, port, name).unwrap();
                assert_eq!(ping(&mut s), b"pong");
                served.recv().unwrap().unwrap();
            }
        }
        assert_ne!(read("server.pem"), read("renewed.pem"));
        for (pem, key) in [
            ("server.pem", "other.key"),
            ("server.pem", "renewed.key"),
            ("renewed.pem", "server.key"),
        ] {
            let e = Server::from_pem(&read(pem), &read(key)).unwrap_err();
            assert!(e.to_string().contains("KeyMismatch"), "{pem} {key}: {e}");
        }
    }

    /// A self-signed certificate's DER, signed with `alg`.
    fn signed_with(alg: &'static rcgen::SignatureAlgorithm) -> Vec<u8> {
        let key = KeyPair::generate_for(alg).unwrap();
        let p = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        p.self_signed(&key).unwrap().der().to_vec()
    }

    /// A DER element, its length written short or long as its size asks.
    fn element(tag: u8, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match contents.len() {
            n @ 0..=0x7f => out.push(n as u8),
            n @ 0x80..=0xff => out.extend_from_slice(&[0x81, n as u8]),
            n => out.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]),
        }
        out.extend_from_slice(contents);
        out
    }

    /// A certificate's shape with `alg` its signatureAlgorithm, the parts
    /// the walk passes over empty.
    fn shaped(alg: &[u8]) -> Vec<u8> {
        let mut body = element(SEQUENCE, &[]);
        body.extend_from_slice(&element(SEQUENCE, alg));
        body.extend_from_slice(&element(0x03, &[0]));
        element(SEQUENCE, &body)
    }

    fn oid(bytes: &[u8]) -> Vec<u8> {
        element(OID, bytes)
    }

    /// RFC 5929's rule, as PostgreSQL's server and libpq follow it: the hash
    /// of the signature's algorithm, SHA-256 for MD5 and SHA-1, and none
    /// for a signature with no single hash, Ed25519's. The binding is that
    /// hash of the certificate's whole DER.
    #[test]
    fn a_channel_binding_hashes_by_the_certificates_signature() {
        use ring::digest::{digest, SHA256, SHA384};
        let p256 = signed_with(&rcgen::PKCS_ECDSA_P256_SHA256);
        assert_eq!(
            server_end_point(&p256).unwrap(),
            digest(&SHA256, &p256).as_ref()
        );
        let p384 = signed_with(&rcgen::PKCS_ECDSA_P384_SHA384);
        let bound = server_end_point(&p384).unwrap();
        assert_eq!(bound, digest(&SHA384, &p384).as_ref());
        assert_eq!(bound.len(), 48);
        let e = server_end_point(&signed_with(&rcgen::PKCS_ED25519)).unwrap_err();
        assert!(e.to_string().contains("no single hash"), "{e}");

        let rsa = |last: u8| {
            let mut o = vec![0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, last];
            o = oid(&o);
            o.extend_from_slice(&element(0x05, &[]));
            o
        };
        let len = |alg: &[u8]| end_point_hash(&shaped(alg)).map(|h| h.output_len());
        assert_eq!(len(&rsa(4)), Ok(32), "md5WithRSAEncryption: SHA-256");
        assert_eq!(len(&rsa(5)), Ok(32), "sha1WithRSAEncryption: SHA-256");
        assert_eq!(len(&rsa(0x0b)), Ok(32));
        assert_eq!(len(&rsa(0x0c)), Ok(48));
        assert_eq!(len(&rsa(0x0d)), Ok(64));
        assert!(len(&rsa(0x0e)).unwrap_err().contains("SHA-224"));
        let ecdsa_sha1 = oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x01]);
        assert_eq!(len(&ecdsa_sha1), Ok(32));
        let ecdsa_sha512 = oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04]);
        assert_eq!(len(&ecdsa_sha512), Ok(64));
        // RSASSA-PSS: the hash its parameters name, SHA-1's default (so
        // SHA-256) where they name none.
        let pss = |params: &[u8]| {
            let mut o = oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a]);
            o.extend_from_slice(&element(SEQUENCE, params));
            o
        };
        let named = |last: u8| {
            let hash = oid(&[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, last]);
            element(0xa0, &element(SEQUENCE, &hash))
        };
        assert_eq!(len(&pss(&named(2))), Ok(48));
        assert_eq!(len(&pss(&named(3))), Ok(64));
        assert_eq!(len(&pss(&[])), Ok(32));
        let sha1 = element(
            0xa0,
            &element(SEQUENCE, &oid(&[0x2b, 0x0e, 0x03, 0x02, 0x1a])),
        );
        assert_eq!(len(&pss(&sha1)), Ok(32));
        assert!(len(&pss(&named(4))).unwrap_err().contains("SHA-224"));
        assert!(len(&oid(&[0x2b, 0x65, 0x70]))
            .unwrap_err()
            .contains("no single hash"));
    }

    /// The walk's lengths are the certificate's, which a dial that checked
    /// nothing took from whoever answered: every cut of a certificate and
    /// every byte of it changed is an error or a hash, never a panic nor a
    /// read past its end; a length of more than four bytes, or one past
    /// the bytes, is refused.
    #[test]
    fn a_certificate_cut_or_changed_never_panics_the_binding() {
        for cert in [
            signed_with(&rcgen::PKCS_ECDSA_P256_SHA256),
            signed_with(&rcgen::PKCS_ED25519),
        ] {
            for n in 0..cert.len() {
                assert!(server_end_point(&cert[..n]).is_err(), "cut at {n}");
                for x in [0x00, 0x7f, 0x80, 0x84, 0x85, 0xff] {
                    let mut changed = cert.clone();
                    changed[n] = x;
                    let _ = server_end_point(&changed);
                }
            }
        }
        assert_eq!(der(&[0x30, 0x85, 1, 0, 0, 0, 0]), None);
        assert_eq!(der(&[0x30, 0x80]), None);
        assert_eq!(der(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff, 0]), None);
        assert_eq!(der(&[0x30, 0x02, 0x01]), None);
        assert_eq!(
            der(&[0x30, 0x01, 0x01, 0x02]),
            Some((0x30, &[1u8][..], &[2u8][..]))
        );
    }

    /// The certificates fennec-wire's tests serve and trust, in
    /// `crates/fennec-wire/tests/certs`: made here, so rcgen stays this crate's
    /// dev-dependency alone. `FENNEC_WRITE_CERTS=1 cargo test -p fennec-tls
    /// wire_certs` writes them again (valid 2026 to 2126); otherwise this holds
    /// them to what they are for -- the server's chain is good for `localhost`
    /// under `ca.pem` and unknown under `other-ca.pem`.
    #[test]
    fn wire_certs() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fennec-wire/tests/certs");
        if std::env::var_os("FENNEC_WRITE_CERTS").is_some() {
            std::fs::create_dir_all(&dir).unwrap();
            let (ca, other) = (ca("fennec test CA"), ca("another CA"));
            let (chain, key) = leaf(&ca, &["localhost"]);
            std::fs::write(dir.join("ca.pem"), ca.cert.pem()).unwrap();
            std::fs::write(dir.join("other-ca.pem"), other.cert.pem()).unwrap();
            std::fs::write(dir.join("server.pem"), chain).unwrap();
            std::fs::write(dir.join("server.key"), key).unwrap();
        }
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let server = Server::from_pem(&read("server.pem"), &read("server.key")).unwrap();
        let ca = Client::trusting(&pem_certs(&read("ca.pem")).unwrap()).unwrap();
        let other = Client::trusting(&pem_certs(&read("other-ca.pem")).unwrap()).unwrap();

        let (port, served) = serve(server.clone(), b"pong");
        let mut s = dial(&ca, port, "localhost").unwrap();
        assert_eq!(ping(&mut s), b"pong");
        served.recv().unwrap().unwrap();

        let (port, served) = serve(server, b"pong");
        let e = dial(&other, port, "localhost").unwrap_err();
        assert!(e.to_string().contains("UnknownIssuer"), "{e}");
        served.recv().unwrap().unwrap_err();
    }
}
