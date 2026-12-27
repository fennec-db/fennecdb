//! Regions that keep their own directory (`fennec-shard --region`): their
//! leases, failovers and placements decided inside the region, so a region
//! cut off from the others goes on taking writes and fails a node over in
//! itself.
//!
//! **Who decides what.** The global directory -- the router started
//! without `--region`, and its standbys -- holds every tenant's name and
//! the regions keeping their own directory, with their routers' URLs
//! (`PUT /_shard/regions/<r>`). A region's router keeps its region's nodes
//! and tenants in a directory of its own, the same collections, and is the
//! only router that leases those nodes: a lease, a failover, a repair, a
//! move inside the region, a node added to it, a quota, write that
//! directory alone. The global directory holds a home for each of the
//! region's tenants (`@<region>`), and changes only for what needs every
//! region to agree: a tenant's name taken (a create) or given back (a
//! delete), and a tenant leaving its region (a move across). Those go
//! through the global router, which asks the region's router for its part,
//! and are refused, 503 with `Retry-After`, while it cannot reach it --
//! nothing is placed or moved by half. A region with no directory of its
//! own -- the unnamed one, and every region of a deployment that names
//! none -- is the global directory's, as before.
//!
//! **Forwarding goes through the region's router.** A router asked for a
//! tenant at home in another region relays the request to that region's
//! routers, which forward it to the node: they hold its placement as the
//! region's last failover left it, where a copy of their directory in every
//! other router would lag a failover by a partition's length. It costs a
//! request a hop inside the region the tenant lives in -- one the request
//! for a tenant of the region a client is in never takes. A relayed
//! request is never relayed again: a router whose copy of the global
//! directory is behind answers 503 rather than send it round.
//!
//! **Fencing.** A lease names its holder: the directory and its term
//! ([`fennec_http::lease::Holder`]), which a router's promotion moves on. A
//! region's router lost is replaced by promoting one following its
//! directory -- in the region, or in another -- as a standby router is
//! promoted: the nodes refuse the old one's grants once they hear from the
//! new one, and so do their promotions and follows. The global router's
//! list of a region's routers names them all, the one keeping the
//! directory first, and a relay moves to the next where one cannot be
//! reached: a router following the directory forwards from its copy, and
//! answers a change 409 until it is promoted.

use crate::directory::{Beside, Directory, Landed, Left, Move, State, HOME};
use crate::upstream::{Answer, Tried};
use crate::{body_fields, expect, field, internal, place_field, quote, region_name, Fail, Outcome};
use crate::{read, replica_field, Config, Router};
use fennec_http::http::{Method, Request, Response};
use fennec_http::replication::Replication;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// The header the global router marks what it asks a region's router with:
/// the global part of the change is the global router's, done or about to
/// be, and the request is carried out here and never relayed on.
pub const GLOBAL_HEADER: &str = "fennec-global";

/// The header a tenant's request asks for its home region with, and the
/// answer names it in: `Fennec-Home: <region>`, written by the router that
/// forwards the request to the tenant's node -- the node's region -- and
/// passed through unchanged by a router that relayed it there. The global
/// entry (`integrations/cloudflare/entry`) sends every request to the
/// region it last heard for the tenant, and learns the region from this:
/// a tenant it has not seen, or one moved across regions since, costs the
/// one relay a router makes, and its next request goes home. Asked for,
/// so a client that does not ask is told no home; never named by a
/// relaying router, whose own region is not the tenant's; and named on the
/// placing router's own 502 for a node it cannot reach ([`homed`]).
pub const HOME_HEADER: &str = "fennec-home";

/// The mark on every answer a router writes, its own and those it
/// forwards (`Fennec-Shard: 1`; one it relays carries the relaying
/// router's, the other router's dropped): a proxy in front of the routers
/// -- the global entry -- tells a router's answer from one something
/// between them wrote, a tunnel's connector answering 502 for a router it
/// cannot reach, and sends a request a router never answered to the next.
/// `X-Request-Id` could not tell them apart: a load balancer may write its
/// own on its own 502.
pub const SHARD_HEADER: &str = "Fennec-Shard";

/// The mark on a standby router's 409 refusing a `/_shard/` change
/// (`Fennec-Follows: 1`): it follows another router's directory and ran
/// nothing, so a client of several routers -- one relaying, the global
/// entry -- asks the next, and takes this one for no router that
/// answered. Matched by its body before, and only in the relays: the
/// entry took it for the router's answer, and once the busy primary
/// refused a connection unserved and the standby was asked, every later
/// change from that isolate went to the standby first, refused 409, the
/// primary never asked again.
pub const FOLLOWS_HEADER: &str = "Fennec-Follows";

/// The mark on a router's own 503 for a request it never got whole to the
/// tenant's node or region (`Fennec-Unsent: 1`), its retry spent -- a dial
/// refused or timed out, a write failed before its last byte: the request
/// ran nowhere, and a client sends it again whatever it is, after
/// `Retry-After`. Told 502 before, it read as an answer the node broke,
/// which may have run. Not `fennec_http::accept::UNSERVED_HEADER`: the
/// router took the request, and is the one that answered -- the global
/// entry and a relaying router take the 503 as its answer, where with that
/// mark they asked the next router, which dials the same node, and took
/// this one for no router at all. A router relaying passes it on, the
/// request unrun all the way. Never on a request the node may have run,
/// one sent whole before ([`crate::upstream::unsent`]), nor passed on
/// where a router or a node asked before took it whole
/// ([`Router::relay_send`]), and never a node's: only a router says it
/// sent nothing (`Router::answer_out`).
pub const UNSENT_HEADER: &str = "Fennec-Unsent";

/// What a region's router says of a tenant its directory places, after the
/// tenant's name, in the 409 it answers a create with, and what the global
/// router reads there ([`its_own`]): the tenant is that region's, its name
/// kept. The two are of two releases while one is upgraded, so 1.x keeps
/// these words: said in others, a tenant whose create was made and whose
/// answer was lost had its name given back, and lived on in its region where
/// no router but its own reached it. What a later release would add is a
/// mark beside them.
pub(crate) const EXISTS: &str = "already exists";

/// The router's own answer to a request it never got whole to where it
/// was going (`why`, [`UNSENT_HEADER`]): 503, back in a second.
#[cold]
#[inline(never)]
pub(crate) fn unsent(why: &str) -> Response {
    let why = format!("{why} -- the request was not sent, and ran nowhere: send it again");
    Response::retry_after(503, &why, 1).header(UNSENT_HEADER, "1")
}

/// `resp` naming the tenant's home where it is known: a placing router's
/// own failure -- a node it could not reach -- is the home's answer, which
/// the entry passes on rather than try another region.
pub(crate) fn homed(resp: Response, home: &Option<String>) -> Response {
    match home {
        Some(region) => resp.header("Fennec-Home", region),
        None => resp,
    }
}

/// A whole answer from another router: its status, headers and body.
type Whole = (u16, Vec<(String, String)>, Vec<u8>);

/// Where a tenant this router's own directory does not place is.
pub(crate) enum Target {
    /// On a node the global directory places it on: its name, address,
    /// marks and region.
    Node(String, String, Arc<crate::Marked>, String),
    /// A node of this router's that stands in for a tenant it cannot tell
    /// a caller of ([`Router::stand_in`]): its name, address and marks, the
    /// request sent it naming the tenant past
    /// [`fennec_http::tenants::STAND_IN`] ([`stand_in_target`]).
    StandIn(String, String, Arc<crate::Marked>),
    /// At home in a region keeping its own directory: the region and its
    /// routers.
    Region(String, Vec<String>),
    /// Nowhere this router can send it: the answer.
    Answer(Response),
}

/// `target`, a request's for `tenant`, as a stand-in sends it
/// ([`Router::stand_in`]): [`fennec_http::tenants::STAND_IN`] before its
/// path's second segment, the tenant's as sent, the rest as it came -- a
/// node decodes the path as this router did, and reads the same tenant
/// past the mark and the same rest. Where the encoding moves the segments
/// -- `/t%2Fx/...`, whose second segment as sent is not the tenant -- the
/// path is written again from its segments as this router read them, each
/// encoded: either way the node reads `~` and the tenant, checked here,
/// and never the tenant alone, which would open its file.
pub(crate) fn stand_in_target(target: &str, tenant: &str) -> String {
    use fennec_http::tenants::STAND_IN;
    let (path, query) = target.split_at(target.find('?').unwrap_or(target.len()));
    let b = path.as_bytes();
    let second = (0..b.len())
        .filter(|&i| b[i] != b'/' && (i == 0 || b[i - 1] == b'/'))
        .nth(1);
    if let Some(i) = second {
        let sent = format!("{}{STAND_IN}{}{query}", &path[..i], &path[i..]);
        if stands_in_for(&sent, tenant) {
            return sent;
        }
    }
    let decoded = fennec_http::http::percent_decode(path);
    let mut out = String::with_capacity(target.len() + 8);
    for (k, seg) in decoded.split('/').filter(|s| !s.is_empty()).enumerate() {
        out.push('/');
        if k == 1 {
            out.push_str(STAND_IN);
        }
        for &c in seg.as_bytes() {
            match c {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    out.push(c as char)
                }
                _ => out.push_str(&format!("%{c:02X}")),
            }
        }
    }
    out.push_str(query);
    out
}

/// Whether a node reads `target`'s tenant as `tenant` past the stand-in's
/// mark.
fn stands_in_for(target: &str, tenant: &str) -> bool {
    let path = target.split('?').next().unwrap_or("");
    let decoded = fennec_http::http::percent_decode(path);
    let mut segs = decoded.split('/').filter(|s| !s.is_empty());
    segs.nth(1)
        .and_then(|s| s.strip_prefix(fennec_http::tenants::STAND_IN))
        == Some(tenant)
}

/// What [`Router::elsewhere`] found before it asks who the caller is:
/// where a request goes, or an answer saying the tenant is not here --
/// absent, or at home where no router is recorded -- which a caller it
/// cannot vouch for is not told.
enum Told {
    Target(Target),
    Missing(Response),
}

/// What stands for a region's routers where a node's name goes: a label
/// of a metric or a span, the node of a failure.
pub(crate) fn label(region: &str) -> String {
    format!("{HOME}{region}")
}

/// A router's URL as the pool takes it: `host:port`, or `https://host:port`
/// for one serving HTTPS, which the pool dials over TLS
/// ([`fennec_http::dial::tls_of`]). A router from before keeps `https://`
/// in what it dials too, which resolves to nothing: it relays nothing to
/// such a router, in the clear least of all.
pub(crate) fn host(url: &str) -> &str {
    url.strip_prefix("http://")
        .unwrap_or(url)
        .trim_end_matches('/')
}

impl Router {
    /// A router keeping region `cfg.region`'s own directory, `dir`, with
    /// `global` its copy of the global directory, which a follower keeps up
    /// from `cfg.global`: refused where `dir` is another region's, or the
    /// global directory.
    pub fn regional(
        mut dir: Directory,
        cfg: Config,
        repl: Option<Arc<Replication>>,
        global: Directory,
    ) -> std::result::Result<Arc<Router>, String> {
        let Some(region) = cfg.region.clone() else {
            return Err("a region's router names its region (--region)".into());
        };
        if !fennec_http::tenants::shaped(&region) {
            return Err(format!(
                "--region `{region}`: a region is named [a-z0-9_-], 1 to {} characters",
                fennec_http::tenants::MAX_NAME
            ));
        }
        dir.settle_scope(Some(&region))?;
        Ok(Router::assemble(dir, cfg, repl, Some(RwLock::new(global))))
    }

    /// Where `tenant` is, this router's own directory placing it on none of
    /// its nodes: at home in a region keeping its own directory, which the
    /// global directory says -- this router's own, or its copy of it.
    /// `relayed`: another router sent the request here, and it goes on to
    /// no third.
    ///
    /// Where the answer would tell a caller that no such tenant is here,
    /// or the region it lives in with no router to relay to, a router with
    /// `--token` tells it so only where it can vouch for the caller
    /// ([`Router::vouches_for`]); anyone else's request goes to a node of
    /// this router's in the tenant's place ([`Router::stand_in`]), which
    /// answers it as it answers a tenant it holds -- the token asked first,
    /// a hook's event the one 401 -- so a caller holding nothing learns
    /// which tenants exist no more from the router than from a node.
    pub(crate) fn elsewhere(&self, req: &Request, tenant: &str, relayed: bool) -> Target {
        match self.elsewhere_told(tenant, relayed) {
            Told::Missing(answer) if !self.vouches_for(req) => {
                self.stand_in(tenant).unwrap_or(Target::Answer(answer))
            }
            Told::Missing(answer) => Target::Answer(answer),
            Told::Target(t) => t,
        }
    }

    /// The region to name in an answer's [`HOME_HEADER`]: the placing
    /// node's, where `req` asks and the node is in one -- the unnamed
    /// region is every router's, and there is nothing to learn -- and only
    /// to a caller this router vouches for ([`Self::vouches_for`]), the
    /// global entry among them where it names its client under
    /// `--entry-token`. Named to anyone asking, it told a caller holding
    /// nothing a tenant's region, and which names were tenants -- a 401
    /// carrying it and one not -- where a node asks the token before it
    /// looks a tenant up so as to tell no one that.
    pub(crate) fn home_asked(&self, req: &Request, region: &str) -> Option<String> {
        (!region.is_empty() && req.header(HOME_HEADER).is_some() && self.vouches_for(req))
            .then(|| region.to_string())
    }

    /// Whether this router may tell the caller of `req` that a tenant is not
    /// here, or where it lives: any caller of one without `--token`, whose
    /// `/_shard/` lists every tenant to whoever reaches it; another router
    /// relaying under the `--token` both hold, or the global entry naming
    /// its client under `--entry-token` (`audit::vouched`); or a caller
    /// holding this router's `--token`. Asked only where a tenant is not
    /// placed here or a request asks for its home.
    pub(crate) fn vouches_for(&self, req: &Request) -> bool {
        let Some(token) = self.cfg.token.as_deref() else {
            return true;
        };
        if fennec_http::audit::vouched() {
            return true;
        }
        let given = req
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        fennec_http::crypto::ct_eq(given.as_bytes(), token.as_bytes())
    }

    /// [`Self::elsewhere`], before what a caller may be told is asked.
    fn elsewhere_told(&self, tenant: &str, relayed: bool) -> Told {
        // A tenant of this region moving or being made, or one relayed here
        // by a router that knows it lives here: the region is the asker's
        // already, and it comes back.
        let not_here = |region: &str| {
            Told::Target(Target::Answer(Response::retry_after(
                503,
                &format!(
                    "tenant `{tenant}` lives in region `{region}`, and is not in its directory \
                     as this router has it: it is moving, or being made"
                ),
                1,
            )))
        };
        let to_region = |dir: &Directory, region: &str| match dir.routers(region) {
            Some(routers) if !routers.is_empty() => {
                Told::Target(Target::Region(region.to_string(), routers.to_vec()))
            }
            _ => Told::Missing(Response::retry_after(
                503,
                &format!("no router is recorded for region `{region}`"),
                1,
            )),
        };
        let dir = self.read_dir();
        if let Some(region) = dir.home(tenant) {
            if relayed {
                return not_here(region);
            }
            return to_region(&dir, region);
        }
        let arrived = dir.arrived();
        drop(dir);
        let absent = |arrived: bool| match arrived {
            // A standby whose maps have not come from the primary yet
            // cannot say a tenant does not exist: 404 tells a client to
            // stop asking, this to ask again. Every tenant's answer then, it
            // tells no one which exist.
            false => Told::Target(Target::Answer(Response::retry_after(
                503,
                "the directory has not arrived from the primary yet",
                1,
            ))),
            true => Told::Missing(Response::error(
                404,
                &format!("no tenant `{tenant}` in the directory"),
            )),
        };
        let Some(global) = &self.global else {
            return absent(arrived);
        };
        let g = read(global);
        if let Some(p) = g.placement(tenant) {
            if let Some(n) = g.node(&p.node) {
                let marked = self.marked(n);
                let to = Target::Node(p.node.clone(), n.addr.clone(), marked, n.region.clone());
                return Told::Target(to);
            }
        }
        if let Some(region) = g.home(tenant) {
            if relayed || self.cfg.region.as_deref() == Some(region) {
                return not_here(region);
            }
            return to_region(&g, region);
        }
        absent(arrived && g.arrived())
    }

    /// A node of this router's own directory to send a request for a
    /// tenant it does not place to, in the tenant's place: the node judges
    /// the request's token before it looks the tenant up, and answers a
    /// caller as it answers one of a tenant it holds -- a refusal, the one
    /// 401 of a hook -- or, to a token that reaches the tenant, that it holds
    /// no file of it. Chosen by the tenant's name, so one name asks one
    /// node, and the node's region, no home of the tenant's, is not named.
    /// `None` where the directory holds no node, and so no tenant to keep
    /// from anyone. The request names the tenant past
    /// [`fennec_http::tenants::STAND_IN`], which no file answers: sent the
    /// name, a node opened any file of it it held -- a leftover this router
    /// does not place, a deleted tenant's copy that would not come off --
    /// for a token reaching the name, read and written.
    #[cold]
    pub(crate) fn stand_in(&self, tenant: &str) -> Option<Target> {
        let dir = self.read_dir();
        let nodes = dir.nodes();
        let at = (tenant.bytes()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        });
        let (name, n) = nodes
            .iter()
            .nth((at % nodes.len().max(1) as u64) as usize)?;
        let marked = self.marked(n);
        Some(Target::StandIn(name.clone(), n.addr.clone(), marked))
    }

    /// The index of the router of `region`'s list to ask first: the one
    /// that answered last.
    pub(crate) fn first_router(&self, region: &str, routers: &[String]) -> usize {
        let answered = self.answered.lock().unwrap_or_else(|e| e.into_inner());
        answered
            .get(region)
            .copied()
            .filter(|&i| i < routers.len())
            .unwrap_or(0)
    }

    fn note_answered(&self, region: &str, i: usize) {
        let mut answered = self.answered.lock().unwrap_or_else(|e| e.into_inner());
        if answered.get(region) != Some(&i) {
            answered.insert(region.to_string(), i);
        }
    }

    /// Sends a request to `region`'s routers, from the one that answered
    /// last, moving to the next only where the one asked cannot have run
    /// it ([`Tried`]): its answer's head. A router that refused the
    /// connection as it took it ran nothing either (`Answer::unserved`):
    /// the next is asked, whatever the request, that one not noted as
    /// having answered, and its 503 is the answer only where every router
    /// gave one -- taken for any router's answer, one at its thread limit
    /// kept the relay from its standby. A held request watches `client` as
    /// [`crate::upstream::Pool::send_held`] does: gone, the router asked is
    /// let go of, and lets go of the node in turn. Where no router took the
    /// whole request, its failure says so ([`crate::upstream::unsent`]): it
    /// ran nothing, the relaying router's own 503 -- not where one took it
    /// whole and ended before an answer ([`Tried::Again`]), which may have
    /// run it, nor where a node a failover cut it from had (`taken`,
    /// `after_cut`'s `ran`). Then a router's 503 saying it never sent the
    /// request ([`UNSENT_HEADER`]) is no answer either: told so, a client
    /// takes a request that may have run for one that ran nowhere, and
    /// sends it again under a key of its own. It is the failure of a
    /// request that may have run, a 502.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn relay_send(
        &self,
        region: &str,
        routers: &[String],
        req: &Request,
        headers: &[(&str, &str)],
        held: Duration,
        client: Option<&fennec_http::conn::Conn>,
        taken: bool,
    ) -> std::io::Result<Answer> {
        // A tenant's home is named to a caller this router vouches for
        // alone ([`Self::home_asked`]): asked on another's behalf, the
        // home's router would name it to this one, and this one pass it on.
        let kept;
        let headers = match headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(HOME_HEADER))
            && !self.vouches_for(req)
        {
            true => {
                kept = (headers.iter())
                    .filter(|(k, _)| !k.eq_ignore_ascii_case(HOME_HEADER))
                    .copied()
                    .collect::<Vec<_>>();
                &kept[..]
            }
            false => headers,
        };
        let start = self.first_router(region, routers);
        let mut last = None;
        let mut refused = None;
        let mut whole = taken;
        for k in 0..routers.len() {
            let i = (start + k) % routers.len();
            let sent = self.pool.send_tried(
                host(&routers[i]),
                req.method.name(),
                &req.target,
                headers,
                &req.body,
                held,
                client,
            );
            match sent {
                Ok(a) if a.unserved() => refused = Some(a),
                Ok(a) if whole && a.unsent() => {
                    self.note_answered(region, i);
                    let _ = a.read_body(&self.pool, req.method == Method::Head);
                    return Err(std::io::Error::other(format!(
                        "router {} sent it nowhere, but it went out whole before and may \
                         have run",
                        routers[i]
                    )));
                }
                Ok(a) => {
                    self.note_answered(region, i);
                    return Ok(a);
                }
                Err(Tried::Unrun(e)) => last = Some(e),
                Err(Tried::Again(e)) => (last, whole) = (Some(e), true),
                Err(t @ Tried::MayHaveRun(_)) => return Err(t.into_error()),
            }
        }
        if let Some(a) = refused {
            return Ok(a);
        }
        let last = last.unwrap_or_else(|| std::io::Error::other("no router is recorded"));
        Err(match whole {
            true => last,
            false => crate::upstream::never_sent(last),
        })
    }

    /// One call to `region`'s routers -- `""` the global directory's -- its
    /// whole answer: the status, the headers, the body. A router answering
    /// that it follows another ran nothing, and the next is asked; so did
    /// one that refused the connection as it took it (`Answer::unserved`),
    /// whose 503 is the answer where no router does better.
    pub(crate) fn call_routers(
        &self,
        region: &str,
        routers: &[String],
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> std::result::Result<Whole, String> {
        let call = (method, target, headers, body);
        self.call_routers_by(&self.pool, region, routers, call)
    }

    /// [`Self::call_routers`] through `pool`, bounded by its timeout.
    pub(crate) fn call_routers_by(
        &self,
        pool: &crate::upstream::Pool,
        region: &str,
        routers: &[String],
        (method, target, headers, body): (&str, &str, &[(&str, &str)], &[u8]),
    ) -> std::result::Result<Whole, String> {
        let start = self.first_router(region, routers);
        let mut last = String::from("no router is recorded");
        let mut refused = None;
        for k in 0..routers.len() {
            let i = (start + k) % routers.len();
            let url = &routers[i];
            match pool.send_tried(
                host(url),
                method,
                target,
                headers,
                body,
                Duration::ZERO,
                None,
            ) {
                Ok(a) => {
                    let (status, hs, unserved) = (a.status, a.headers.clone(), a.unserved());
                    let body = a
                        .read_body(pool, false)
                        .map_err(|e| format!("{url} broke off: {e}"))?;
                    // Its mark, or the words a router from before the mark
                    // says it in.
                    let follows = hs
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case(FOLLOWS_HEADER))
                        || contains(&body, b"follows another");
                    if status == 409 && follows {
                        last = format!("{url} follows another router");
                        continue;
                    }
                    if unserved {
                        last = format!("{url} refused the connection unserved");
                        refused = Some((status, hs, body));
                        continue;
                    }
                    self.note_answered(region, i);
                    return Ok((status, hs, body));
                }
                Err(Tried::Unrun(e) | Tried::Again(e)) => last = format!("{url}: {e}"),
                Err(Tried::MayHaveRun(e)) => return Err(format!("{url}: {e}")),
            }
        }
        refused.ok_or(last)
    }

    /// The headers of a call this router makes of another on its own: its
    /// `--token`, which the routers of a deployment share, and the mark of
    /// the global router.
    pub(crate) fn own_headers(&self) -> (Option<String>, [(&'static str, &'static str); 1]) {
        (
            self.cfg.token.as_ref().map(|t| format!("Bearer {t}")),
            [(GLOBAL_HEADER, "1")],
        )
    }

    /// A call this router makes of `region`'s routers on its own, as the
    /// global router: its whole answer, or the failure a client is told.
    pub(crate) fn ask_region(
        &self,
        region: &str,
        method: &str,
        target: &str,
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> Outcome<Whole> {
        self.call_region(region, method, target, extra, body)?
            .map_err(|(why, unrun)| match unrun || method == "GET" {
                true => unreachable_region(region, &why),
                false => unanswered_region(region, &why),
            })
    }

    /// [`Self::ask_region`], a call its routers did not answer given as
    /// why and whether it ran nothing (`Ok(Err)`, [`Self::call_routers_tried`]).
    /// `Err` where nothing was sent, the region keeping no directory.
    fn call_region(
        &self,
        region: &str,
        method: &str,
        target: &str,
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> Outcome<std::result::Result<Whole, (String, bool)>> {
        let routers = self
            .read_dir()
            .routers(region)
            .map(<[String]>::to_vec)
            .ok_or_else(|| {
                Fail(
                    409,
                    format!("{} keeps no directory of its own", region_name(region)),
                )
            })?;
        let (auth, global) = self.own_headers();
        let mut headers: Vec<(&str, &str)> = global.to_vec();
        if let Some(a) = &auth {
            headers.push(("Authorization", a));
        }
        headers.extend_from_slice(extra);
        let call = (method, target, headers.as_slice(), body);
        Ok(self.call_routers_tried(region, &routers, call))
    }

    /// [`Self::call_routers_by`] through the router's pool, a failure
    /// telling whether it ran nothing: every router refusing it unserved,
    /// following another or not reached before it went out whole (`true`),
    /// or one that may have run it -- broken off, timed out, sent whole on
    /// a connection that died (`false`). Kept apart from that one, which
    /// relays a marked read on a request's path and needs no such word: a
    /// move's step does, as a release that ran while its answer was lost
    /// is not undone, and one a region cut off never took is.
    fn call_routers_tried(
        &self,
        region: &str,
        routers: &[String],
        (method, target, headers, body): (&str, &str, &[(&str, &str)], &[u8]),
    ) -> std::result::Result<Whole, (String, bool)> {
        let start = self.first_router(region, routers);
        let (mut last, mut unrun) = (String::from("no router is recorded"), true);
        let mut refused = None;
        for k in 0..routers.len() {
            let i = (start + k) % routers.len();
            let url = &routers[i];
            let sent = (self.pool).send_tried(
                host(url),
                method,
                target,
                headers,
                body,
                Duration::ZERO,
                None,
            );
            match sent {
                Ok(a) => {
                    let (status, hs, unserved) = (a.status, a.headers.clone(), a.unserved());
                    let body = (a.read_body(&self.pool, false))
                        .map_err(|e| (format!("{url} broke off: {e}"), false))?;
                    let follows = hs
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case(FOLLOWS_HEADER))
                        || contains(&body, b"follows another");
                    if status == 409 && follows {
                        last = format!("{url} follows another router");
                        continue;
                    }
                    if unserved {
                        last = format!("{url} refused the connection unserved");
                        refused = Some((status, hs, body));
                        continue;
                    }
                    self.note_answered(region, i);
                    return Ok((status, hs, body));
                }
                Err(Tried::Unrun(e)) => last = format!("{url}: {e}"),
                Err(Tried::Again(e)) => (last, unrun) = (format!("{url}: {e}"), false),
                Err(Tried::MayHaveRun(e)) => return Err((format!("{url}: {e}"), false)),
            }
        }
        refused.ok_or((last, unrun))
    }

    /// A step of a move across regions asked of `region`'s routers:
    /// answered, or why not ([`Unmet`]).
    fn step_in(
        &self,
        region: &str,
        method: &str,
        target: &str,
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> std::result::Result<Whole, Unmet> {
        let called = self.call_region(region, method, target, extra, body);
        match called.map_err(Unmet::Refused)? {
            Ok(answer) => Ok(answer),
            Err((why, true)) => Err(Unmet::Refused(unreachable_region(region, &why))),
            Err((why, false)) => Err(Unmet::MayHaveRun(unanswered_region(region, &why))),
        }
    }

    /// `req` sent on to `region`'s routers -- `""` and `routers` the global
    /// router's -- as the client sent it, its token with it; `global` marks
    /// it the global router's, carried out there and relayed no further.
    fn relay_admin(
        &self,
        region: &str,
        routers: &[String],
        req: &Request,
        global: bool,
    ) -> Response {
        let mut headers: Vec<(&str, &str)> = Vec::new();
        for name in ["authorization", "content-type"] {
            if let Some(v) = req.header(name) {
                headers.push((name, v));
            }
        }
        if global {
            headers.push((GLOBAL_HEADER, "1"));
        }
        let call = (
            req.method.name(),
            req.target.as_str(),
            headers.as_slice(),
            req.body.as_slice(),
        );
        match self.call_routers_tried(region, routers, call) {
            Ok((status, hs, body)) => response_of(status, &hs, body),
            Err((why, unrun)) => {
                let Fail(status, why) = match unrun || req.method == Method::Get {
                    true => unreachable_region(region, &why),
                    false => unanswered_change(req, region, &why),
                };
                Response::retry_after(status, &why, 1)
            }
        }
    }

    /// `req`, a change the global directory takes, sent to the global
    /// router from a region's.
    fn relay_global(&self, req: &Request) -> Response {
        if self.cfg.global.is_empty() {
            return Response::error(
                409,
                "this router keeps its region's directory and knows no global router (--global): \
                 send the change to the global router",
            );
        }
        let routers = self.cfg.global.clone();
        self.relay_admin("", &routers, req, false)
    }

    /// The part of `/_shard/` regions keeping their own directory change:
    /// answered here, or relayed to the router keeping the directory it
    /// touches, or carried out across two of them. `None`: the request is
    /// this router's own directory's, as before regions kept any.
    pub(crate) fn regional_admin(&self, req: &Request) -> Option<Response> {
        let segs = req.segments();
        let rest = &segs[1..];
        let from_global = req.header(GLOBAL_HEADER).is_some();
        let failed = failure;
        match (req.method, rest) {
            (Method::Get, ["region"]) => return Some(self.describe_region()),
            (Method::Get, ["regions"]) => return Some(self.list_regions()),
            (Method::Put | Method::Delete, ["regions", r]) => {
                return Some(match self.cfg.region {
                    Some(_) => self.relay_global(req),
                    None => self.set_region_of(req, r).unwrap_or_else(failed),
                })
            }
            // What the global router asks of a region's to move a tenant
            // across: never a client's to call.
            (Method::Post, ["tenants", t, "export" | "thaw" | "release"])
            | (Method::Put, ["tenants", t, "file"]) => {
                return Some(match from_global {
                    false => Response::error(
                        404,
                        "this is what the global router asks a region's router to move a tenant \
                         across regions: POST /_shard/tenants/<t>/move {\"region\": ..} does it",
                    ),
                    true => self.exchange(req, t, rest).unwrap_or_else(failed),
                })
            }
            _ => {}
        }
        match self.cfg.region.as_deref() {
            Some(_) if from_global => None,
            Some(own) => self.route_in_region(req, rest, own),
            None => self.route_global(req, rest),
        }
    }

    /// On a region's router: a change this region's directory takes stays
    /// here, the rest goes to the global router.
    fn route_in_region(&self, req: &Request, rest: &[&str], own: &str) -> Option<Response> {
        let body = body_fields(req).unwrap_or_default();
        let here = {
            let dir = self.read_dir();
            match (req.method, rest) {
                // A name taken or given back is the global directory's.
                (Method::Put | Method::Delete, ["tenants", _]) => false,
                // A read replica is kept by the directory holding its node:
                // this one's in this region, the global router's -- or
                // another region's, through it -- elsewhere. Their list
                // spans every directory, which the global router gathers.
                (Method::Put | Method::Delete, ["tenants", _, "read-replicas", r]) => *r == own,
                (Method::Get, ["tenants", _, "read-replicas"]) => false,
                // The global directory's, which a create asks by.
                (_, ["tenants", _, "traces", _]) => false,
                (Method::Post, ["tenants", t, "move"]) => {
                    let to = field(&body, "to");
                    let region = place_field(&body, "region").ok().flatten();
                    dir.placement(t).is_some()
                        && region.is_none_or(|r| r == own)
                        && to.is_none_or(|n| dir.node(n).is_some())
                }
                (_, ["tenants", t])
                | (_, ["tenants", t, "quota"])
                | (_, ["tenants", t, "hooks"])
                | (_, ["tenants", t, "hooks", _]) => dir.placement(t).is_some(),
                // A node of this region, unless the global directory holds
                // one of that name: a second would be another node under it.
                (Method::Put, ["nodes", n]) => {
                    let elsewhere = dir.node(n).is_none()
                        && self
                            .global
                            .as_ref()
                            .is_some_and(|g| read(g).node(n).is_some());
                    !elsewhere
                        && place_field(&body, "region")
                            .ok()
                            .flatten()
                            .is_none_or(|r| r == own)
                }
                (_, ["nodes", n, ..]) => dir.node(n).is_some(),
                _ => true,
            }
        };
        match here {
            true => None,
            false => Some(self.relay_global(req)),
        }
    }

    /// On the global router: a change of a region keeping its own directory
    /// goes to its router, one across two directories is carried out here.
    fn route_global(&self, req: &Request, rest: &[&str]) -> Option<Response> {
        // A deployment whose regions keep none: as before regions did.
        if self.read_dir().regions().is_empty() {
            return None;
        }
        enum Do {
            Create(String),
            Delete(String),
            Relay(String),
            Across(String, String, Option<String>),
            Refuse(Fail),
            Gather,
        }
        let body = body_fields(req).unwrap_or_default();
        let todo = {
            let dir = self.read_dir();
            let keeps = |r: &str| dir.routers(r).is_some();
            match (req.method, rest) {
                (Method::Put, ["tenants", _]) => {
                    let node = field(&body, "node");
                    let region = place_field(&body, "region").ok().flatten().or(match node {
                        Some(n) => dir.node(n).map(|n| n.region.as_str()),
                        None => self.cfg.default_region.as_deref(),
                    });
                    region
                        .filter(|r| keeps(r))
                        .map(|r| Do::Create(r.to_string()))
                }
                // A tenant whose move across regions is noted and not
                // finished is the repair's to finish first: deleted or
                // moved meanwhile, the router finishing it would flip or
                // thaw a tenant gone elsewhere. A move across regions takes
                // one that never landed back itself, first (`move_across`).
                (Method::Delete, ["tenants", t]) if dir.move_of(t).is_some() => {
                    Some(Do::Refuse(unfinished(t)))
                }
                (Method::Post, ["tenants", t, "move"])
                    if dir.move_of(t).is_some_and(|m| m.landed.is_some()) =>
                {
                    Some(Do::Refuse(unfinished(t)))
                }
                (Method::Delete, ["tenants", t]) => dir.home(t).map(|r| Do::Delete(r.to_string())),
                (Method::Post, ["tenants", t, "move"]) => {
                    let to = field(&body, "to");
                    let named = place_field(&body, "region").ok().flatten();
                    let (from, homed) = match (dir.placement(t), dir.home(t)) {
                        (Some(p), _) => (dir.region_of(&p.node).to_string(), false),
                        (None, Some(r)) => (r.to_string(), true),
                        (None, None) => return None,
                    };
                    let into = match (named, to) {
                        (Some(r), _) => r.to_string(),
                        (None, Some(n)) if dir.node(n).is_some() => dir.region_of(n).to_string(),
                        // A node this directory does not know: one of the
                        // tenant's own region, which keeps its own.
                        (None, _) => from.clone(),
                    };
                    let does = if from == into {
                        homed.then_some(Do::Relay(from))
                    } else if !homed && !keeps(&into) {
                        // Between two regions this directory keeps: as
                        // before.
                        None
                    } else if named.is_none() {
                        Some(Do::Refuse(Fail(
                            409,
                            format!(
                                "`{t}` is in {}: a move across regions names the region it goes \
                                 to, {{\"region\": \"{into}\"}}",
                                region_name(&from)
                            ),
                        )))
                    } else {
                        Some(Do::Across(from, into, to.map(str::to_string)))
                    };
                    match does {
                        Some(Do::Across(..)) => does,
                        _ if dir.move_of(t).is_some() => Some(Do::Refuse(unfinished(t))),
                        _ => does,
                    }
                }
                (_, ["tenants", t])
                | (_, ["tenants", t, "quota"])
                | (_, ["tenants", t, "hooks"])
                | (_, ["tenants", t, "hooks", _]) => dir.home(t).map(|r| Do::Relay(r.to_string())),
                // A read replica in a region keeping its own directory is
                // that region's router's to place, whatever region its
                // tenant lives in; their list is every directory's.
                (Method::Put | Method::Delete, ["tenants", _, "read-replicas", r]) => {
                    keeps(r).then(|| Do::Relay(r.to_string()))
                }
                (Method::Get, ["tenants", _, "read-replicas"]) => Some(Do::Gather),
                (Method::Put, ["nodes", n]) if dir.node(n).is_none() => {
                    place_field(&body, "region")
                        .ok()
                        .flatten()
                        .filter(|r| keeps(r))
                        .map(|r| Do::Relay(r.to_string()))
                }
                _ => None,
            }
        };
        let tenant = rest.get(1).copied().unwrap_or("");
        Some(match todo? {
            Do::Create(r) => self.create_homed(req, tenant, &r).unwrap_or_else(failure),
            Do::Delete(r) => self.delete_homed(req, tenant, &r).unwrap_or_else(failure),
            Do::Across(from, into, to) => self
                .move_across(tenant, &from, &into, to.as_deref())
                .unwrap_or_else(failure),
            Do::Relay(r) => {
                let routers = self.read_dir().routers(&r).map(<[String]>::to_vec);
                match routers {
                    Some(routers) => self.relay_admin(&r, &routers, req, true),
                    None => Response::error(
                        409,
                        &format!("{} keeps no directory of its own", region_name(&r)),
                    ),
                }
            }
            Do::Refuse(Fail(s, w)) => Response::error(s, &w),
            Do::Gather => self.gather_readers(tenant),
        })
    }

    /// A tenant made in `region`, which keeps its own directory: its name
    /// taken here first -- every create anywhere is checked against it --
    /// then the region's router asked to make it. Refused there, or not
    /// reached, the name is given back; told there that it exists, it is
    /// kept, which takes in one whose create was made there and whose
    /// answer was lost.
    fn create_homed(&self, req: &Request, tenant: &str, region: &str) -> Outcome<Response> {
        fennec_http::tenants::check_name(tenant).map_err(|r| Fail(r.0, r.1))?;
        let _claim = self.claim(tenant)?;
        if self.read_dir().exists(tenant) {
            return Err(Fail(409, format!("tenant `{tenant}` {EXISTS}")));
        }
        self.no_reader_traces(tenant)?;
        self.write_dir()
            .place_home(tenant, region)
            .map_err(internal)?;
        let routers = self
            .read_dir()
            .routers(region)
            .map(<[String]>::to_vec)
            .unwrap_or_default();
        let resp = self.relay_admin(region, &routers, req, true);
        if !its_own(tenant, &resp) {
            if let Err(e) = self.write_dir().remove_tenant(tenant) {
                fennec_http::log!(
                    "tenant `{tenant}`'s name stayed taken in the global directory: {e}"
                );
            }
        }
        Ok(resp)
    }

    /// A tenant of `region`, which keeps its own directory, deleted: by
    /// the region's router first, then its name given back. A region not
    /// reached deletes nothing.
    fn delete_homed(&self, req: &Request, tenant: &str, region: &str) -> Outcome<Response> {
        // Its read replicas on this directory's nodes, which the region's
        // router keeps no record of, held and taken off first, as a
        // tenant of this directory's are ([`Router::delete`]): one that
        // stays refuses the delete, 502, nothing else of it done.
        let _held = self.hold_readers(tenant)?;
        let _claim = self.claim(tenant)?;
        self.take_readers(tenant)?;
        let routers = self
            .read_dir()
            .routers(region)
            .map(<[String]>::to_vec)
            .unwrap_or_default();
        let resp = self.relay_admin(region, &routers, req, true);
        // 404: not there -- a create whose answer was lost, never made.
        if resp.status != 204 && resp.status != 404 {
            return Ok(resp);
        }
        // And whatever this directory's nodes hold of it, from before it
        // moved to that region.
        let left = self.take_back_placed(tenant, &[], Vec::new());
        self.forget_tenant(tenant, &left)?;
        Ok(Response::empty(204))
    }

    /// `GET /_shard/region`: what this router keeps -- a region's directory
    /// or the global one -- whether it follows another, and the term it
    /// leases at.
    fn describe_region(&self) -> Response {
        let dir = self.read_dir();
        let holder = self.holder_of(&dir);
        let region = match &self.cfg.region {
            Some(r) => quote(r),
            None => "null".into(),
        };
        let global: Vec<String> = self.cfg.global.iter().map(|u| quote(u)).collect();
        Response::json(
            200,
            format!(
                "{{\"region\":{region},\"following\":{},\"term\":{},\"history\":\"{:016x}\",\"global\":[{}]}}",
                dir.following(),
                holder.term,
                holder.history,
                global.join(",")
            ),
        )
    }

    /// `GET /_shard/regions`: the regions keeping their own directory, their
    /// routers, and how many tenants live there -- from the global
    /// directory, or a region's router's copy of it.
    fn list_regions(&self) -> Response {
        let render = |dir: &Directory| {
            let homes = dir.homes();
            let items: Vec<String> = dir
                .regions()
                .iter()
                .map(|(r, routers)| {
                    let urls: Vec<String> = routers.iter().map(|u| quote(u)).collect();
                    format!(
                        "{{\"name\":{},\"routers\":[{}],\"tenants\":{}}}",
                        quote(r),
                        urls.join(","),
                        homes.iter().filter(|(_, h)| h == r).count()
                    )
                })
                .collect();
            Response::json(200, format!("[{}]", items.join(",")))
        };
        match &self.global {
            Some(g) => render(&read(g)),
            None => render(&self.read_dir()),
        }
    }

    /// `PUT /_shard/regions/<r> {routers}`: region `r` keeps its own
    /// directory, kept by the first of `routers` and followed by the rest;
    /// `DELETE`: it keeps none any more. The global router's.
    fn set_region_of(&self, req: &Request, region: &str) -> Outcome<Response> {
        if !fennec_http::tenants::shaped(region) {
            return Err(Fail(
                400,
                format!(
                    "invalid region `{region}`: [a-z0-9_-], 1 to {} characters",
                    fennec_http::tenants::MAX_NAME
                ),
            ));
        }
        if req.method == Method::Delete {
            let mut dir = self.write_dir();
            if dir.homes().iter().any(|(_, r)| r == region) {
                return Err(Fail(
                    409,
                    format!(
                        "tenants live in {}: move or delete them first",
                        region_name(region)
                    ),
                ));
            }
            dir.set_region(region, None).map_err(internal)?;
            return Ok(Response::empty(204));
        }
        let body = body_fields(req).map_err(|e| Fail(400, e))?;
        let mut routers = Vec::new();
        for (k, v) in &body {
            if let ("routers", fennec_core::prelude::Value::List(list)) = (k.as_str(), v) {
                for u in list {
                    match u {
                        fennec_core::prelude::Value::Text(u) => routers.push(u.clone()),
                        _ => return Err(Fail(400, "`routers` holds URLs".into())),
                    }
                }
            }
        }
        if routers.is_empty() {
            return Err(Fail(
                400,
                "the body needs {\"routers\": [\"http://host:port\", ..]}: the router keeping \
                 the region's directory first"
                    .into(),
            ));
        }
        for u in &routers {
            fennec_http::replication::Upstream::check_node(u).map_err(|e| Fail(400, e))?;
        }
        if let Some((n, _)) = self
            .read_dir()
            .nodes()
            .iter()
            .find(|(_, n)| n.region == region)
        {
            return Err(Fail(
                409,
                format!(
                    "node `{n}` of {} is in the global directory: a region keeps its own once \
                     its tenants are moved off and its nodes removed here, then added to its \
                     router",
                    region_name(region)
                ),
            ));
        }
        // Each router asked what it keeps: one at least is the region's,
        // and none another region's or the global directory.
        let (auth, _) = self.own_headers();
        let headers: Vec<(&str, &str)> =
            auth.iter().map(|a| ("Authorization", a.as_str())).collect();
        let mut keeping = 0;
        for u in &routers {
            let Ok((200, _, body)) = self.call_routers(
                region,
                std::slice::from_ref(u),
                "GET",
                "/_shard/region",
                &headers,
                b"",
            ) else {
                continue;
            };
            let said = format!("\"region\":{}", quote(region));
            if !contains(&body, said.as_bytes()) {
                return Err(Fail(
                    409,
                    format!(
                        "{u} keeps another directory than {}'s: {}",
                        region_name(region),
                        crate::words(&body)
                    ),
                ));
            }
            keeping += 1;
        }
        if keeping == 0 {
            return Err(Fail(
                502,
                format!("no router of {} answered", region_name(region)),
            ));
        }
        self.write_dir()
            .set_region(region, Some(&routers))
            .map_err(internal)?;
        let urls: Vec<String> = routers.iter().map(|u| quote(u)).collect();
        Ok(Response::json(
            200,
            format!(
                "{{\"region\":{},\"routers\":[{}]}}",
                quote(region),
                urls.join(",")
            ),
        ))
    }

    // ------------------------------------------------- a move across regions

    /// What the global router asks of the router keeping a tenant's
    /// directory, to move it across regions.
    fn exchange(&self, req: &Request, tenant: &str, rest: &[&str]) -> Outcome<Response> {
        let _claim = self.claim(tenant)?;
        match rest {
            [_, _, "export"] => {
                let (image, quota, node, hooks) = self.export_held(tenant)?;
                let mut resp = Response {
                    status: 200,
                    body: image,
                    content_type: "application/octet-stream",
                    extra: Vec::new(),
                    seq: None,
                    history: None,
                    version: None,
                    no_transform: false,
                    vary_encoding: false,
                };
                resp = resp.header("Fennec-Node", &node);
                if let Some(q) = quota {
                    resp = resp.header("Fennec-Quota", &q);
                }
                // Its hook secrets, from router to router in the move's
                // admin exchange alone, in their memory only as they pass.
                if let Some(h) = hooks {
                    resp = resp.header(HOOKS_HEADER, &fennec_http::crypto::b64_encode(&h));
                }
                Ok(resp)
            }
            [_, _, "thaw"] => {
                self.thaw_held(tenant)?;
                Ok(Response::json(
                    200,
                    format!("{{\"thawed\":{}}}", quote(tenant)),
                ))
            }
            [_, _, "release"] => {
                let removed = self.release_held(tenant)?;
                Ok(Response::json(
                    200,
                    format!(
                        "{{\"released\":{},\"source_removed\":{removed}}}",
                        quote(tenant)
                    ),
                ))
            }
            _ => {
                let to = req
                    .query
                    .iter()
                    .find(|(k, _)| k == "to")
                    .map(|(_, v)| v.as_str());
                let quota = req.header("fennec-quota");
                let hooks = hooks_in(req.header(HOOKS_HEADER), 400)?;
                let (node, own) =
                    self.import_held(tenant, to, &req.body, quota, hooks.as_deref())?;
                let region = self.read_dir().region_of(&node).to_string();
                Ok(Response::json(
                    201,
                    format!(
                        "{{\"tenant\":{},\"node\":{}{}{}}}",
                        quote(tenant),
                        quote(&node),
                        crate::region_field(&region),
                        replica_field(&own)
                    ),
                ))
            }
        }
    }

    /// Freezes `tenant` on its node and takes its image, marked moving
    /// here: the image, its quota, its node and its hook secrets, whole,
    /// where it holds any.
    ///
    /// Thawed again where it fails, and where the source does not hear it,
    /// marked with what this router thaws it by once it answers
    /// ([`Router::undo_moves`]): the global router drops its note of a move
    /// whose export was refused, so nothing else asks again. Its image went
    /// nowhere, so no note of this move says it landed; and one that landed
    /// before it, whose source stands frozen until its finish, is refused
    /// here ([`Self::left_region`]), or its failing would thaw that source.
    fn export_held(&self, tenant: &str) -> Outcome<Exported> {
        let from = self
            .read_dir()
            .placement(tenant)
            .map(|p| p.node.clone())
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        if self.left_region(tenant, &from) {
            return Err(unfinished(tenant));
        }
        // A move inside this directory left in its middle is undone first,
        // its mark replaced by this one's.
        self.undo_move(tenant, true)?;
        let src = self.node(&from)?;
        let base = format!("/_admin/tenants/{tenant}");
        self.write_dir()
            .place(tenant, &from, State::Moving)
            .map_err(internal)?;
        // The freeze is this export's, as a move's is its own
        // (`Tenants::freeze_as`): thawed by it, a freeze still on its way
        // to a node cut off lands on nothing.
        let id = fennec_http::replication::fresh_id();
        let thaw = |why: Fail| -> Fail {
            if let Err(Fail(_, w)) = self.thaw_source(tenant, &from, id, None) {
                let marked = self.write_dir().place_moving(tenant, &from, id, None);
                let then = match marked {
                    Ok(()) => format!("thawed once `{from}` answers"),
                    Err(e) => format!("thaw it there by hand, as that was not recorded: {e}"),
                };
                fennec_http::log!(
                    "tenant `{tenant}`'s export is undone but for its source: {w}; {then}"
                );
                self.look_soon();
            }
            why
        };
        let freeze = self.as_holder(&src, "POST", &format!("{base}/freeze"), Some(id), b"");
        let frozen = expect(freeze, 200, &from).map_err(thaw)?;
        // The identity the source carries frozen, where its node names one:
        // what its file is noted by where it will not go once the tenant has
        // left ([`Self::remove_copies`]), as a move's source within a region
        // is. Unsynced, as every identity is: the release reads it before
        // its block drops it.
        if let Some(id) = crate::instances_at(&crate::fields_of(&frozen)).first() {
            if let Err(e) = self.write_dir().note_placed(tenant, &from, Some(*id), None) {
                fennec_http::log!("tenant `{tenant}`'s frozen file went unnoted: {e}");
            }
        }
        let image = expect(
            self.pool
                .call(&src.addr, "GET", &format!("{base}/file"), &src.token, b""),
            200,
            &from,
        )
        .map_err(thaw)?;
        let quota = self.read_dir().quota(tenant).map(str::to_string);
        let hooks = self
            .hook_secrets(tenant, &from)
            .map_err(|w| thaw(Fail(502, format!("tenant `{tenant}`'s hook secrets: {w}"))))?;
        Ok((image, quota, from, hooks))
    }

    /// Whether a move of `tenant` out of the region of `from`, the node it
    /// is placed on, is noted landed -- in the global directory, or in a
    /// region's router's copy of it -- so that its source stands frozen on
    /// that node until the move's finish. One noted into this region, its
    /// note dropped since, stands in a copy cut off from the global router
    /// for as long as the cut: taken for the tenant's leaving, it refused
    /// every move of a tenant at home here and taking writes, as a move not
    /// finished that nothing could finish.
    pub(crate) fn left_region(&self, tenant: &str, from: &str) -> bool {
        let dir = self.read_dir();
        let here = dir.region_of(from);
        let left = |d: &Directory| {
            (d.move_of(tenant)).is_some_and(|m| m.landed.is_some() && m.source == here)
        };
        left(&dir) || self.global.as_ref().is_some_and(|g| left(&read(g)))
    }

    /// Undoes [`Self::export_held`]: the tenant takes writes on its node
    /// again. Never exported, and left in the middle of a move inside this
    /// directory, it takes them once that move is undone, by its own rule
    /// ([`Router::undo_move`]): thawed past it, a source whose move the
    /// router before this one had ended was a second primary, and the
    /// move's image a file nothing named.
    fn thaw_held(&self, tenant: &str) -> Outcome<()> {
        if self.read_dir().own_move(tenant).is_some() {
            return self.undo_move(tenant, true);
        }
        let from = self
            .read_dir()
            .placement(tenant)
            .map(|p| p.node.clone())
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let src = self.node(&from)?;
        let target = format!("/_admin/tenants/{tenant}/thaw");
        expect(
            self.pool.call(&src.addr, "POST", &target, &src.token, b""),
            200,
            &from,
        )?;
        self.write_dir()
            .place(tenant, &from, State::Active)
            .map_err(internal)
    }

    /// Installs `image` as `tenant` on the node `to` and gives it `quota`
    /// and its hook secrets, `hooks`: nothing recorded. Taken back off
    /// where either is refused, noted as left there where its node does not
    /// take the `DELETE` ([`Router::take_back`]). The lineage its image is
    /// of, and the identity its file carries as its node answered.
    fn install(
        &self,
        tenant: &str,
        to: &str,
        image: &[u8],
        quota: Option<&str>,
        hooks: Option<&[u8]>,
    ) -> Outcome<(Option<String>, Vec<u64>)> {
        let dst = self.node(to)?;
        let base = format!("/_admin/tenants/{tenant}");
        let put = |image: &[u8]| {
            self.pool
                .call(&dst.addr, "PUT", &format!("{base}/file"), &dst.token, image)
        };
        // A node that says to come back -- an install of the name under
        // way there -- asked again after its wait, as a move's target is.
        let mut asks = crate::ComeBack::new();
        let install = |asks: &mut crate::ComeBack| loop {
            let installed = put(image);
            if !self.come_back(asks, crate::named_wait(&installed)) {
                break installed;
            }
        };
        let mut installed = install(&mut asks);
        // 409: a file of the tenant there, taken back only where this
        // router left it, the node judging (`clear_target`).
        if matches!(installed, Ok((409, _))) {
            self.clear_target(tenant, to, "a move")?;
            installed = install(&mut asks);
        }
        let answer = expect(installed, 201, to)?;
        // What its file is taken back by, or noted as left there by: the
        // `DELETE`s' answers unread, a file its node kept went unnoted.
        let ids = crate::instances_at(&crate::fields_of(&answer));
        if let Some(w) = quota.and_then(|q| self.put_quota(tenant, to, q)) {
            self.take_back(tenant, to, "an install undone, its quota not taken", &ids);
            return Err(Fail(502, w));
        }
        if let Some(w) = hooks.and_then(|h| self.install_hook_set(tenant, to, Some(h))) {
            let what = "an install undone, its hook secrets not taken";
            self.take_back(tenant, to, what, &ids);
            return Err(Fail(502, format!("its hook secrets: {w}")));
        }
        // The lineage its image is of, which the move keeps.
        Ok((crate::lineage_in(&answer), ids))
    }

    /// Takes `tenant` in from another region: its image installed on the
    /// node `to`, or the one with the fewest bytes here, recorded, leased,
    /// and given its standby's copy and a replica, as a move's target is.
    fn import_held(
        &self,
        tenant: &str,
        to: Option<&str>,
        image: &[u8],
        quota: Option<&str>,
        hooks: Option<&[u8]>,
    ) -> Outcome<(String, Option<std::result::Result<String, String>>)> {
        if self.read_dir().exists(tenant) {
            return Err(Fail(409, format!("tenant `{tenant}` {EXISTS} here")));
        }
        let to = match to {
            Some(n) => n.to_string(),
            None => self.least_loaded(self.cfg.region.as_deref(), None)?,
        };
        // A read replica of it in the region it arrives in goes: its own
        // copies there are nearer still, and it may sit on `to`.
        let into = self.read_dir().region_of(&to).to_string();
        let _arriving = self.readers_arriving(tenant, &into)?;
        if self.read_dir().is_standby(&to) {
            return Err(Fail(
                409,
                format!("`{to}` is a standby: its tenants follow another node's"),
            ));
        }
        let (lineage, ids) = self.install(tenant, &to, image, quota, hooks)?;
        // Recorded in one block, its file's identity, quota, lineage and
        // hook set beside its placement ([`Directory::place_with`]).
        let set = hook_set(hooks);
        let recorded = self.write_dir().place_with(
            tenant,
            &to,
            State::Active,
            Beside {
                instance: Some(ids.first().copied()),
                lineage: Some(lineage.as_deref()),
                quota: Some(quota),
                hooks: Some(set.as_ref()),
                ..Beside::default()
            },
        );
        if let Err(e) = recorded {
            self.take_back(tenant, &to, "an import undone, its record refused", &ids);
            let _ = self.write_dir().remove_tenant(tenant);
            return Err(internal(e));
        }
        self.lease_now(&to);
        self.after_arrival(tenant, &to);
        Ok((to.clone(), self.replicate(tenant, &to)))
    }

    /// A tenant newly on `to`: its copy on `to`'s standby, with its quota
    /// and its hook secrets.
    fn after_arrival(&self, tenant: &str, to: &str) {
        let base = format!("/_admin/tenants/{tenant}");
        if let Some(w) = self
            .on_standby(to, "PUT", &base)
            .or_else(|| self.sidecars_on_standby(tenant, to))
        {
            fennec_http::log!("tenant `{tenant}` has no replica on `{to}` yet: {w}");
        }
    }

    /// Lets go of `tenant`, moved into another region: out of this
    /// directory first, so its node's lease names it no more -- the node is
    /// frozen meanwhile, and one restarted takes no write before a grant
    /// from here -- its frozen source noted as left on its node in the same
    /// block, then its copies deleted, once every standby router of this
    /// directory has been sent the change. Whether the copy on its node
    /// went.
    fn release_held(&self, tenant: &str) -> Outcome<bool> {
        let copies = self
            .copies(tenant)
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let source = Left {
            node: &copies.from,
            why: "a move's source, frozen, released into another region: its node had not \
                  deleted it",
            instances: &copies.source,
        };
        self.write_dir()
            .remove_tenant_with(tenant, &[source])
            .map_err(internal)?;
        self.lease_now(&copies.from);
        Ok(self.remove_copies(tenant, &copies))
    }

    /// `tenant`'s copies on this directory's nodes, and the identities its
    /// files carry as this router placed them (`files`) -- its frozen
    /// source's as the export's freeze answered it -- read before its
    /// records go: `None` where the directory places it nowhere.
    fn copies(&self, tenant: &str) -> Option<Copies> {
        let dir = self.read_dir();
        let from = dir.placement(tenant)?.node.clone();
        let replica = dir.replica(tenant).map(str::to_string);
        Some(Copies {
            source: dir.placed_instance(tenant, &from).into_iter().collect(),
            standby: dir.standby(&from).map(str::to_string),
            replica_ids: (replica.as_deref())
                .and_then(|r| dir.placed_instance(tenant, r))
                .into_iter()
                .collect(),
            replica,
            from,
        })
    }

    /// Deletes what a tenant that left `copies.from` left behind: its
    /// standby's copy, its replica's, and its own, once every standby
    /// router has been sent the change -- one forwarding from a directory
    /// before it would find the node holding the tenant no more. The
    /// source, noted as left there in the block that let it go, is
    /// forgotten once its node deleted it; each that stays is noted as left
    /// there ([`Router::left_on`]) under the identity its file carried, as a
    /// move's source within a region is: logged alone, a source that would
    /// not go stayed frozen on its node for good, which no repair took back
    /// and `files_left` never counted. Whether its own went.
    fn remove_copies(&self, tenant: &str, copies: &Copies) -> bool {
        self.standbys_sent();
        let from = copies.from.as_str();
        let base = format!("/_admin/tenants/{tenant}");
        let left = |node: &str, what: &str, why: &str, ids: &[u64]| {
            fennec_http::log!("tenant `{tenant}`'s {what} on `{node}` stayed: {why}");
            let why =
                format!("{what} of a tenant moved to another region, that would not go: {why}");
            self.left_on(tenant, node, &why, ids);
        };
        // What went is named no more, where this directory keeps its rows
        // ([`Router::forget_placed`]): the global one's, as the tenant goes
        // to a region keeping its own.
        let went = self.on_standby(from, "DELETE", &base);
        if let Some(s) = &copies.standby {
            match went {
                Some(w) => left(s, "standby's copy", &w, &[]),
                None => self.forget_placed(tenant, s),
            }
        }
        if let Some(r) = &copies.replica {
            if let Ok(n) = self.node(r) {
                let gone = self.pool.call(&n.addr, "DELETE", &base, &n.token, b"");
                match gone {
                    Ok((204 | 404, _)) => self.forget_placed(tenant, r),
                    _ => left(r, "replica", &crate::said(r, &gone), &copies.replica_ids),
                }
            }
        }
        // The note the block letting it go wrote, read before the `DELETE`.
        let noted = (self.read_dir().leftover(tenant, from).ok().flatten()).map(|l| l.noted);
        let gone = match self.node(from) {
            Ok(n) => self.pool.call(&n.addr, "DELETE", &base, &n.token, b""),
            Err(Fail(_, w)) => Err(std::io::Error::other(w)),
        };
        let removed = matches!(gone, Ok((204 | 404, _)));
        if !removed {
            let why = crate::said(from, &gone);
            left(from, "frozen source", &why, &copies.source);
            return false;
        }
        self.forget_placed(tenant, from);
        if let Some(n) = noted {
            let forgot = self.write_dir().forget_leftover(tenant, from, Some(n));
            if let Err(e) = forgot {
                fennec_http::log!("tenant `{tenant}`'s source on `{from}` stays noted: {e}");
            }
        }
        true
    }

    /// Moves a tenant from region `from` to region `into` where one of them
    /// keeps its own directory: noted in the global directory as begun,
    /// frozen and taken out of `from`, installed and recorded in `into` --
    /// noted landed then -- let go of in `from` -- its directory no longer
    /// placing it, so no lease there names it -- and only then its home
    /// moved in the global directory, which routes it there, the note
    /// dropped in the same block. Each step before the release undone where
    /// the next fails, so a region that cannot be reached -- cut off --
    /// leaves the tenant where it was, taking writes again: 503, to be
    /// asked again. From the release on nothing is undone -- a release
    /// whose answer was lost too, which may have run -- a flip refused, or
    /// a router stopped at any step, leaving the note, and the router
    /// finishes the move it finds so at its start and at each repair
    /// ([`Self::finish_moves`]).
    fn move_across(
        &self,
        tenant: &str,
        from: &str,
        into: &str,
        to: Option<&str>,
    ) -> Outcome<Response> {
        let _claim = self.claim(tenant)?;
        let started = Instant::now();
        let (keeps_from, keeps_into) = {
            let dir = self.read_dir();
            (dir.routers(from).is_some(), dir.routers(into).is_some())
        };
        // A move noted before it that never landed is taken back first, as
        // a repair would take it back: one a region cut off as its import
        // went out leaves -- its copy there not deletable, which it may
        // hold -- and its client asking again once the region answers
        // finishes. One that landed is a repair's, taken forward.
        let noted = self.read_dir().move_of(tenant);
        if let Some(m) = noted {
            if m.landed.is_some() {
                return Err(unfinished(tenant));
            }
            self.finish_move(&m)?;
            fennec_http::log!(
                "tenant `{tenant}`'s move from {} to {}, which never landed, is undone",
                region_name(&m.source),
                region_name(&m.region)
            );
        }
        // Its node in `into` where this directory keeps that region: picked
        // before anything is frozen, and named in the note.
        let here = match keeps_into {
            true => None,
            false => {
                let to = match to {
                    Some(n) => n.to_string(),
                    None => self.least_loaded(Some(into), None)?,
                };
                let dir = self.read_dir();
                if dir.node(&to).is_some_and(|n| n.region != into) {
                    return Err(Fail(409, format!("`{to}` is not in {}", region_name(into))));
                }
                if dir.is_standby(&to) {
                    return Err(Fail(409, format!("`{to}` is a standby")));
                }
                Some(to)
            }
        };
        // Noted before anything else, one block: a router stopped at any
        // step after finds the move and finishes it. Without it a router
        // stopped between the release and the flip left the tenant in
        // `into` alone, every request answered 503 as one moving, for good,
        // and no alert; and one stopped after the import left it frozen in
        // `from` with a second, leased copy in `into`, every move again
        // refused 409.
        let noted = Move {
            tenant: tenant.into(),
            source: from.into(),
            region: into.into(),
            node: here.clone(),
            landed: None,
        };
        self.write_dir().note_move(&noted).map_err(internal)?;
        // Dropped where nothing was done since, or once everything was
        // undone: a note left is a finish's ([`Self::finish_moves`]).
        let forget = || {
            if let Err(e) = self.write_dir().forget_move(tenant) {
                fennec_http::log!(
                    "tenant `{tenant}`'s move undone stays noted, for a repair to drop: {e}"
                );
            }
        };
        // Thawed in `from`: whether it takes writes again.
        let thaw = || match self.thaw_across(tenant, from, keeps_from) {
            Ok(()) => true,
            Err(Fail(_, w)) => {
                fennec_http::log!(
                    "tenant `{tenant}` stayed frozen in {}: {w}",
                    region_name(from)
                );
                false
            }
        };
        // Its copy in `into` deleted -- by that region's router, or off this
        // directory's node `to`, noted as left there under the identity its
        // install answered where the node does not take the `DELETE`
        // ([`Router::take_back`]): whether nothing of it is left there
        // unnamed. Logged alone, an image its node kept stayed unnoted, and
        // a move onto that node after was refused for a file nobody noted.
        let unland = |to: &str, ids: &[u64]| match keeps_into {
            false => {
                self.take_back(tenant, to, "a move across regions undone", ids);
                true
            }
            true => match self.unland_across(tenant, into, true, to) {
                Ok(()) => true,
                Err(Fail(_, w)) => {
                    fennec_http::log!(
                        "tenant `{tenant}`'s copy in {} stayed after its move was undone: {w}; \
                         its move stays noted, and a repair deletes it",
                        region_name(into)
                    );
                    false
                }
            },
        };
        // Undone before the release, in this order. A note saying the move
        // landed is unlanded first: a finish takes a landed move forward,
        // which would find `into`'s copy gone -- and not unlanded, nothing
        // else is touched, the source left frozen and the copy kept for a
        // finish to take forward. Then the copy `into` may hold (`copy`) is
        // deleted and the source thawed: a source taking writes again is
        // named by no note or by an unlanded one, which a finish only takes
        // back. The note is dropped once both are done, and kept otherwise
        // for a repair to finish undoing the move: dropped with the source
        // left frozen, nothing named it; with a copy left in `into`, a
        // move there after was refused 409 for good.
        let back = |landed: bool, copy: Option<(&str, &[u64])>| {
            if landed {
                // Bound first: an `if let`'s scrutinee lives through its
                // block.
                let unlanded = self.write_dir().move_unlanded(tenant);
                if let Err(e) = unlanded {
                    fennec_http::log!(
                        "tenant `{tenant}` stays frozen in {} and its copy in {} kept: its move \
                         could not be marked undone ({e}), and a repair finishes it",
                        region_name(from),
                        region_name(into)
                    );
                    return;
                }
            }
            let gone = copy.is_none_or(|(to, ids)| unland(to, ids));
            let thawed = thaw();
            if gone && thawed {
                forget();
            }
        };
        self.step("noted")?;
        // Out of `from`: frozen there, its image taken, and its hook
        // secrets, in this router's memory only until `into` took them.
        let exported = match keeps_from {
            false => self.export_held(tenant).map_err(Unmet::Refused),
            true => self.export_from(tenant, from),
        };
        let (image, quota, source, hooks) = match exported {
            Ok(exported) => exported,
            // Thawed where it failed, by the router that froze it
            // ([`Self::export_held`]), heard or not.
            Err(Unmet::Refused(f)) => {
                forget();
                return Err(f);
            }
            // Frozen there, maybe: thawed before its note goes.
            Err(Unmet::MayHaveRun(f)) => {
                back(false, None);
                return Err(f);
            }
        };
        self.step("exported")?;
        let failed = |f: Fail| {
            crate::metrics::moved(false, started.elapsed());
            f
        };
        // Into `into`: installed there, and where `into` keeps its own
        // directory, recorded and leased by its router.
        let landed = match &here {
            Some(to) => (self.install(tenant, to, &image, quota.as_deref(), hooks.as_deref()))
                .map(|(lineage, ids)| (to.clone(), String::new(), lineage, ids))
                .map_err(Unmet::Refused),
            None => self.import_into(tenant, into, to, &image, &quota, &hooks),
        };
        let (to, replica, lineage, ids) = match landed {
            Ok(landed) => landed,
            Err(Unmet::Refused(f)) => {
                back(false, None);
                return Err(failed(f));
            }
            // An import whose answer was lost, which `into`'s router may
            // have recorded and leased: deleted there before the source
            // thaws. Left, every move there after was refused 409.
            Err(Unmet::MayHaveRun(f)) => {
                back(false, Some(("", &[])));
                return Err(failed(f));
            }
        };
        // Noted landed, `into` holding the image -- with what the flip
        // records beside the placement where this directory keeps `into` --
        // which a finish takes forward on alone. Where `into` keeps its own
        // directory, its router answering that it held the tenant was taken
        // for it, which a copy a lost import answer had left there answered
        // too: taken forward, the writes its source took since were lost.
        let arrived = Landed {
            lineage,
            quota,
            hooks: hook_set(hooks.as_deref()),
        };
        // Bound first: an `if let`'s scrutinee lives through its block,
        // where the undoing takes the directory again.
        let landing = self.write_dir().move_landed(tenant, &arrived);
        if let Err(e) = landing {
            back(false, Some((&to, &ids)));
            return Err(failed(internal(e)));
        }
        self.step("landed")?;
        // Let go of in `from`, where it keeps its own directory: before the
        // home moves, so no lease there names it once it takes writes in
        // `into`. Whether the source went is that router's answer.
        let mut removed_there = true;
        if keeps_from {
            match self.release_from(tenant, from) {
                Ok(removed) => removed_there = removed,
                Err(Unmet::Refused(f)) => {
                    back(true, Some((&to, &ids)));
                    return Err(failed(f));
                }
                // The step not undone, its answer lost: it may have let the
                // tenant go and deleted its source. Undone, the copy in
                // `into` went after, and nothing of the tenant was left. Its
                // note stays, landed, for a finish to take forward.
                Err(Unmet::MayHaveRun(Fail(_, w))) => {
                    fennec_http::log!(
                        "tenant `{tenant}`'s release by {} went unanswered: {w}; its move \
                         stays noted, and a repair finishes it",
                        region_name(from)
                    );
                    return Err(failed(Fail(
                        503,
                        format!(
                            "{w}; it may have let tenant `{tenant}` go, so its move to {} is \
                             not undone: it stays noted, and a repair (POST /_shard/replicas) \
                             finishes it",
                            region_name(into)
                        ),
                    )));
                }
            }
        }
        self.step("released")?;
        // What the tenant leaves on this directory's nodes, read before the
        // flip drops its records.
        let copies = (!keeps_from).then(|| self.copies(tenant)).flatten();
        let id = ids.first().copied();
        if let Err(e) = self.flip_across(tenant, into, (&to, id), &arrived, copies.as_ref()) {
            // Nothing points at `into`. A source this directory keeps is
            // there still, frozen: the move is undone as a refused release
            // undoes it. One `from`'s router let go of is not, its copies
            // gone: the tenant is in `into` alone until a router finishes
            // the move it noted -- this one's next repair, or its start.
            crate::metrics::moved(false, started.elapsed());
            if !keeps_from {
                fennec_http::log!(
                    "tenant `{tenant}` stays on `{source}`: the global directory could not \
                     record its move to {}: {e}",
                    region_name(into)
                );
                back(true, Some((&to, &ids)));
                return Err(internal(e));
            }
            fennec_http::log!(
                "tenant `{tenant}` is in {} on `{to}`, but the global directory could not record \
                 it: {e}; its move stays noted, and a repair finishes it",
                region_name(into)
            );
            return Err(Fail(
                500,
                format!(
                    "{}; tenant `{tenant}` left {} and its move stays noted: a repair (POST \
                     /_shard/replicas) finishes it",
                    crate::message(&e),
                    region_name(from)
                ),
            ));
        }
        self.step("flipped")?;
        let (replica_here, removed) = self.after_flip(tenant, keeps_into, &to, copies);
        let removed = removed.unwrap_or(removed_there);
        let replica = match keeps_into {
            true => replica,
            false => replica_here,
        };
        crate::metrics::moved(true, started.elapsed());
        Ok(Response::json(
            200,
            format!(
                "{{\"tenant\":{},\"from\":{},\"to\":{}{},\"bytes\":{},\"ms\":{},\"source_removed\":{removed}{replica}}}",
                quote(tenant),
                quote(&source),
                quote(&to),
                crate::region_field(into),
                image.len(),
                started.elapsed().as_millis(),
            ),
        ))
    }

    /// Out of `from`, a region keeping its own directory: frozen there by
    /// its router, which answers the image, the quota, the node and the
    /// hook secrets. An answer that does not read came after the freeze.
    fn export_from(&self, tenant: &str, from: &str) -> std::result::Result<Exported, Unmet> {
        let target = format!("/_shard/tenants/{tenant}/export");
        let answer = self.step_in(from, "POST", &target, &[], b"")?;
        let (_, hs, image) = answered(answer, 200, from).map_err(Unmet::Refused)?;
        let header = |name: &str| {
            hs.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let hooks = hooks_in(header(HOOKS_HEADER).as_deref(), 502).map_err(Unmet::MayHaveRun)?;
        Ok((
            image,
            header("fennec-quota"),
            header("fennec-node").unwrap_or_default(),
            hooks,
        ))
    }

    /// Into `into`, a region keeping its own directory: installed,
    /// recorded and leased by its router, on its node `to` where one is
    /// named. The node it went on and what its router said of its replica,
    /// as a move's landing is: no lineage, no identity of its file.
    #[allow(clippy::type_complexity)]
    fn import_into(
        &self,
        tenant: &str,
        into: &str,
        to: Option<&str>,
        image: &[u8],
        quota: &Option<String>,
        hooks: &Option<Vec<u8>>,
    ) -> std::result::Result<(String, String, Option<String>, Vec<u64>), Unmet> {
        let mut target = format!("/_shard/tenants/{tenant}/file");
        if let Some(n) = to {
            target.push_str(&format!("?to={n}"));
        }
        let mut extra = vec![("Content-Type", "application/octet-stream")];
        if let Some(q) = quota {
            extra.push(("Fennec-Quota", q.as_str()));
        }
        let sealed = hooks.as_deref().map(fennec_http::crypto::b64_encode);
        if let Some(h) = &sealed {
            extra.push((HOOKS_HEADER, h.as_str()));
        }
        let answer = self.step_in(into, "PUT", &target, &extra, image)?;
        let (_, _, body) = answered(answer, 201, into).map_err(Unmet::Refused)?;
        let text = String::from_utf8_lossy(&body).into_owned();
        let node = fennec_core::json::parse_object(&text)
            .ok()
            .and_then(|f| {
                f.into_iter().find_map(|(k, v)| match (k.as_str(), v) {
                    ("node", fennec_core::prelude::Value::Text(n)) => Some(n),
                    _ => None,
                })
            })
            .unwrap_or_default();
        // What its router said of its replica, passed on.
        let replica = ["replica_on", "unreplicated"]
            .iter()
            .find_map(|k| {
                let key = format!(",\"{k}\":");
                text.find(&key)
                    .map(|at| text[at..text.len() - 1].to_string())
            })
            .unwrap_or_default();
        Ok((node, replica, None, Vec::new()))
    }

    /// The tenant thawed in `from` -- by its router where it keeps its own
    /// directory -- taking writes there again.
    fn thaw_across(&self, tenant: &str, from: &str, keeps_from: bool) -> Outcome<()> {
        match keeps_from {
            false => self.thaw_held(tenant),
            true => {
                let target = format!("/_shard/tenants/{tenant}/thaw");
                self.ask_region(from, "POST", &target, &[], b"")
                    .and_then(|a| answered(a, 200, from))
                    .map(|_| ())
            }
        }
    }

    /// The tenant's copy in `into` deleted: by its router, or off this
    /// directory's node `to`. One not there is gone.
    fn unland_across(&self, tenant: &str, into: &str, keeps_into: bool, to: &str) -> Outcome<()> {
        let gone = match keeps_into {
            false => {
                let n = self.node(to)?;
                let base = format!("/_admin/tenants/{tenant}");
                let gone = self.pool.call(&n.addr, "DELETE", &base, &n.token, b"");
                gone.map_err(|e| Fail(502, format!("`{to}` did not answer: {e}")))?
            }
            true => {
                let (status, _, body) = self.ask_region(
                    into,
                    "DELETE",
                    &format!("/_shard/tenants/{tenant}"),
                    &[],
                    b"",
                )?;
                (status, body)
            }
        };
        match gone {
            (204 | 404, _) => Ok(()),
            (status, body) => Err(Fail(
                502,
                format!(
                    "{} answered {status}: {}",
                    region_name(into),
                    crate::words(&body)
                ),
            )),
        }
    }

    /// Let go of by `from`'s router: whether its source went. A tenant it
    /// places no more -- released by a move a router stopped after -- is
    /// let go of. Any other answer is its refusal, the tenant kept: its
    /// release is one block, after which it answers 200.
    fn release_from(&self, tenant: &str, from: &str) -> std::result::Result<bool, Unmet> {
        let target = format!("/_shard/tenants/{tenant}/release");
        let (status, _, body) = self.step_in(from, "POST", &target, &[], b"")?;
        match status {
            200 => Ok(!crate::fields_of(&body).iter().any(|(k, v)| {
                k == "source_removed" && *v == fennec_core::prelude::Value::Bool(false)
            })),
            404 => Ok(true),
            _ => answered((status, Vec::new(), body), 200, from)
                .map(|_| true)
                .map_err(Unmet::Refused),
        }
    }

    /// The flip, one block of the global directory: the placement on `to`,
    /// or the home in `into`, the move's note dropped beside it, and the
    /// lineage, the quota and the hook set where this directory now places
    /// the tenant -- its region's directory keeps them otherwise, and its
    /// records here, its replica's too, go, its frozen source (`copies`)
    /// noted as left on its node ([`Directory::place_with`]). Written a
    /// statement at a time, a refusal after the placement answered 500 for
    /// a move that had happened, its copies kept and its lineage dropped.
    ///
    /// `id`, the identity its install answered the file on `to` with, none
    /// where a finish knows it no more, is recorded beside the placement as
    /// a move's within a region is. Left out, the row stood of the file the
    /// node held before the tenant went away, and a copy of that one, from
    /// before it did, was taken for one of the file served now.
    fn flip_across(
        &self,
        tenant: &str,
        into: &str,
        (to, id): (&str, Option<u64>),
        landed: &Landed,
        copies: Option<&Copies>,
    ) -> fennec_core::prelude::Result<()> {
        let keeps_into = self.read_dir().routers(into).is_some();
        let source = copies.map(|c| Left {
            node: &c.from,
            why: "a move's source, frozen, left as its tenant went to another region: its node \
                  had not deleted it",
            instances: &c.source,
        });
        match keeps_into {
            false => self.write_dir().place_with(
                tenant,
                to,
                State::Active,
                Beside {
                    instance: Some(id),
                    lineage: Some(landed.lineage.as_deref()),
                    quota: Some(landed.quota.as_deref()),
                    hooks: Some(landed.hooks.as_ref()),
                    left: source,
                    moved: true,
                    ..Beside::default()
                },
            ),
            true => self.write_dir().place_with(
                tenant,
                &format!("{HOME}{into}"),
                State::Active,
                Beside {
                    lineage: Some(None),
                    quota: Some(None),
                    hooks: Some(None),
                    no_replica: true,
                    left: source,
                    moved: true,
                    ..Beside::default()
                },
            ),
        }
    }

    /// What follows a flip: arrived in a region this directory keeps, the
    /// tenant leased on `to`, its quota and copies as a move's; left one,
    /// its source's node leased without it and its copies here gone, each
    /// that stays noted. What its answer says of its replica here, and
    /// whether its source here went.
    fn after_flip(
        &self,
        tenant: &str,
        keeps_into: bool,
        to: &str,
        copies: Option<Copies>,
    ) -> (String, Option<bool>) {
        let replica = match keeps_into {
            true => String::new(),
            false => {
                self.lease_now(to);
                self.after_arrival(tenant, to);
                replica_field(&self.replicate(tenant, to))
            }
        };
        let removed = copies.map(|copies| {
            self.lease_now(&copies.from);
            self.remove_copies(tenant, &copies)
        });
        (replica, removed)
    }

    /// Finishes each move across regions the global directory notes as
    /// begun and not done ([`Move`]): forward where its note says it landed
    /// and the region it goes to holds the tenant -- `from`'s router asked
    /// to let go of it, which it may have, then the flip -- and back
    /// otherwise, its copy there deleted, the tenant thawed in `from` and
    /// the note dropped. Each
    /// under the tenant's claim, by the router leading the global
    /// directory, at its start and at each repair: the tenants whose move
    /// was finished, each whose move was not and why, and whether to try
    /// again in a while. A step a stopped router left -- frozen, imported,
    /// released, flipped -- is one of these two ends; the release is the
    /// one step not undone, a tenant `from` let go of going forward. A move
    /// whose tenant's claim is held is passed over: the move under way is
    /// its own, which ends it.
    pub(crate) fn finish_moves(&self) -> (Vec<String>, Vec<(String, String)>, bool) {
        let (mut done, mut failed, mut again) = (Vec::new(), Vec::new(), false);
        if self.cfg.region.is_some() || self.read_dir().following() || self.stopped() {
            return (done, failed, again);
        }
        let noted = self.read_dir().moves();
        for m in noted {
            let tenant = m.tenant.as_str();
            let Ok(_claim) = self.claim(tenant) else {
                continue;
            };
            // Asked again under it: a move that ended meanwhile is gone.
            let Some(m) = self.read_dir().move_of(tenant) else {
                continue;
            };
            match self.finish_move(&m) {
                Ok(how) => {
                    fennec_http::log!(
                        "tenant `{tenant}`'s move from {} to {}, which a router stopped at, \
                         is {how}",
                        region_name(&m.source),
                        region_name(&m.region)
                    );
                    done.push(tenant.to_string());
                }
                Err(Fail(_, w)) => {
                    again = true;
                    let why = format!(
                        "its move from {} to {} is not finished: {w}",
                        region_name(&m.source),
                        region_name(&m.region)
                    );
                    fennec_http::log!("tenant `{tenant}`: {why}");
                    failed.push((tenant.to_string(), why));
                }
            }
        }
        (done, failed, again)
    }

    /// [`Self::finish_moves`] of one move, under its tenant's claim:
    /// `finished` or `undone`.
    fn finish_move(&self, m: &Move) -> Outcome<&'static str> {
        let tenant = m.tenant.as_str();
        let (keeps_from, keeps_into) = {
            let dir = self.read_dir();
            (
                dir.routers(&m.source).is_some(),
                dir.routers(&m.region).is_some(),
            )
        };
        if !keeps_from && !keeps_into {
            return Err(Fail(
                409,
                "neither region keeps its own directory now, for an operator".into(),
            ));
        }
        // Whether it landed: its note says so -- written once `into` took
        // this move's image, and unlanded before anything of the move is
        // undone -- and, where `into` keeps its own directory, its router
        // still places it. Its router's word alone took a copy a lost
        // import answer left there for this move's, the source it released
        // holding the writes taken since.
        let landed = match (&m.landed, keeps_into) {
            (None, _) => false,
            (Some(_), false) => true,
            (Some(_), true) => {
                let target = format!("/_shard/tenants/{tenant}");
                match self.ask_region(&m.region, "GET", &target, &[], b"")? {
                    (200, _, _) => true,
                    (404, _, _) => false,
                    (status, _, body) => {
                        return Err(Fail(
                            502,
                            format!(
                                "{} answered {status}: {}",
                                region_name(&m.region),
                                crate::words(&body)
                            ),
                        ))
                    }
                }
            }
        };
        let to = m.node.clone().unwrap_or_default();
        if !landed {
            self.unland_across(tenant, &m.region, keeps_into, &to)?;
            self.thaw_across(tenant, &m.source, keeps_from)?;
            self.write_dir().forget_move(tenant).map_err(internal)?;
            return Ok("undone");
        }
        if keeps_from {
            self.release_from(tenant, &m.source)?;
        }
        let copies = (!keeps_from).then(|| self.copies(tenant)).flatten();
        let arrived = m.landed.clone().unwrap_or_default();
        self.flip_across(tenant, &m.region, (&to, None), &arrived, copies.as_ref())
            .map_err(internal)?;
        self.after_flip(tenant, keeps_into, &to, copies);
        Ok("finished")
    }

    /// Counts the tenants the global directory homes in a region keeping
    /// its own directory whose router, asked, does not place them
    /// (`fennec_router_tenants_unhomed`): each a tenant every request for
    /// is answered 503 as one moving, for good -- a move across regions
    /// stopped between its release and
    /// its flip and not finished yet, a region's directory restored from an
    /// older copy. A region not answering leaves its homes uncounted, and
    /// says so. Counted with them, `unfinished`: the tenants whose noted
    /// move a router finishing it could not finish, which a region out of
    /// reach would leave uncounted. At the router's start and at each
    /// repair, by the router
    /// leading the global directory.
    pub(crate) fn look_at_homes(&self, unfinished: &[String]) -> Vec<String> {
        // Each home not listed looked at again under its tenant's claim
        // ([`Self::placed_nowhere`]).
        if self.cfg.region.is_some() || self.read_dir().following() || self.stopped() {
            return Vec::new();
        }
        let homes = self.read_dir().homes();
        let mut regions: Vec<&str> = homes.iter().map(|(_, r)| r.as_str()).collect();
        regions.sort_unstable();
        regions.dedup();
        let mut unhomed = Vec::new();
        for region in regions {
            let target = format!("/_shard/tenants?region={region}");
            let listed = match self.ask_region(region, "GET", &target, &[], b"") {
                Ok((200, _, body)) => placed_in(&body),
                Ok((status, _, body)) => {
                    let w = crate::words(&body);
                    fennec_http::log!("{} answered its tenants {status}: {w}", region_name(region));
                    continue;
                }
                Err(Fail(_, w)) => {
                    fennec_http::log!("{} did not list its tenants: {w}", region_name(region));
                    continue;
                }
            };
            for (t, _) in homes
                .iter()
                .filter(|(t, r)| r == region && !listed.contains(t))
                .filter(|(t, _)| self.placed_nowhere(t, region))
            {
                fennec_http::log!(
                    "tenant `{t}` is at home in {}, whose directory does not place it: every \
                     request for it is answered 503 as one moving",
                    region_name(region)
                );
                unhomed.push(t.clone());
            }
        }
        let mut counted: Vec<&String> = unhomed.iter().chain(unfinished).collect();
        counted.sort_unstable();
        counted.dedup();
        (self.unhomed).store(counted.len(), std::sync::atomic::Ordering::Relaxed);
        unhomed
    }

    /// Whether `tenant`, at home in `region` and missing from its router's
    /// list, is placed there by nothing: asked again under its claim, its
    /// home read again and no move of it noted. A move or a create under
    /// way holds the claim -- a region letting the tenant go before the
    /// flip, one creating it after its home was taken -- and ends as its
    /// own; one that ended since the list moved its home or placed it; a
    /// move noted is a finish's, counted where it was not finished.
    /// Counted from the list alone, a repair beside one of these named a
    /// tenant that was fine, and the gauge kept it, critical in ten
    /// minutes, until the next look.
    fn placed_nowhere(&self, tenant: &str, region: &str) -> bool {
        let Ok(_claim) = self.claim(tenant) else {
            return false;
        };
        {
            let dir = self.read_dir();
            if dir.home(tenant) != Some(region) || dir.move_of(tenant).is_some() {
                return false;
            }
        }
        let target = format!("/_shard/tenants/{tenant}");
        matches!(
            self.ask_region(region, "GET", &target, &[], b""),
            Ok((404, _, _))
        )
    }
}

/// The 409 a change of a tenant whose move across regions is noted and
/// not finished gets: a repair finishes it first.
pub(crate) fn unfinished(tenant: &str) -> Fail {
    Fail(
        409,
        format!(
            "tenant `{tenant}`'s move across regions is not finished: a repair (POST \
             /_shard/replicas) finishes it"
        ),
    )
}

/// The names of the tenants a router's `GET /_shard/tenants` lists.
fn placed_in(body: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(body);
    let Ok(docs) = fennec_core::json::parse_documents(&text) else {
        return Vec::new();
    };
    (docs.into_iter())
        .filter_map(|d| {
            d.into_iter().find_map(|(k, v)| match (k.as_str(), v) {
                ("name", fennec_core::prelude::Value::Text(n)) => Some(n),
                _ => None,
            })
        })
        .collect()
}

/// The header a move across regions carries a tenant's hook secrets in,
/// router to router: the set whole, base64, as `hook-secrets` answers it.
pub(crate) const HOOKS_HEADER: &str = "Fennec-Hook-Secrets";

/// The set of hook secrets [`HOOKS_HEADER`] carries, decoded: one that
/// does not read refused with `status` -- 400 to the router sending it,
/// 502 from the router answering it.
fn hooks_in(header: Option<&str>, status: u16) -> Outcome<Option<Vec<u8>>> {
    let decoded = header.map(|h| {
        fennec_http::crypto::b64_decode(h.trim())
            .ok_or_else(|| Fail(status, format!("{HOOKS_HEADER} holds no set in base64")))
    });
    decoded.transpose()
}

/// What a move's export takes off the source: its image, its quota, its
/// node and its hook secrets.
type Exported = (Vec<u8>, Option<String>, String, Option<Vec<u8>>);

/// A tenant's copies on a directory's nodes as it leaves them for another
/// region ([`Router::copies`]): the node holding it and the identity its
/// file carries, its pair's standby, and its replica and that file's.
struct Copies {
    from: String,
    source: Vec<u64>,
    standby: Option<String>,
    replica: Option<String>,
    replica_ids: Vec<u64>,
}

/// What a directory records of a set of hook secrets a copy took whole:
/// its names and version, no copy behind.
fn hook_set(hooks: Option<&[u8]>) -> Option<crate::directory::HookSet> {
    let (names, version) = crate::names_and_version(hooks?);
    Some(crate::directory::HookSet {
        names,
        version,
        behind: Vec::new(),
    })
}

/// A call's answer, where its status is `want`; its failure otherwise.
fn answered((status, hs, body): Whole, want: u16, region: &str) -> Outcome<Whole> {
    if status == want {
        return Ok((status, hs, body));
    }
    Err(Fail(
        if status >= 500 { 502 } else { status },
        format!("{}'s router: {}", region_name(region), crate::words(&body)),
    ))
}

/// `region`'s router as a client is told of it, `""` the global one.
fn whose(region: &str) -> String {
    match region {
        "" => "the global router".to_string(),
        r => format!("{}'s router", region_name(r)),
    }
}

/// The failure a client is told of a region's routers not reached: 503,
/// asked again once the region is.
fn unreachable_region(region: &str, why: &str) -> Fail {
    let whose = whose(region);
    Fail(
        503,
        format!(
            "{whose} cannot be reached ({why}): a change it takes waits until it can, and \
             nothing was changed"
        ),
    )
}

/// The failure a call this router made of `region`'s routers on its own is
/// told by where they did not answer one that went out -- a step of a move
/// across regions ([`Unmet::MayHaveRun`]) among them: 503, never saying
/// nothing was changed.
fn unanswered_region(region: &str, why: &str) -> Fail {
    let whose = whose(region);
    Fail(
        503,
        format!("{whose} did not answer ({why}): what it was asked may have run there"),
    )
}

/// The failure a client is told of a change `region`'s routers took and did
/// not answer ([`Router::relay_admin`]): 503, that it may have been made,
/// and which read of that router tells. Told as one never sent, a tenant
/// its region had made was one that was not. This router cannot say itself:
/// it gave the name back ([`Router::create_homed`]), and answers 404 for
/// the tenant until its create, sent again, finds it there.
///
/// The read is the one that shows the change: a tenant's own names the node
/// it is on, and answered the same whether its quota, a hook or a read
/// replica was changed or not, as the nodes' does of a failover.
fn unanswered_change(req: &Request, region: &str, why: &str) -> Fail {
    let segs = req.segments();
    let tells = |read: &str| format!(", which GET /_shard/{read} of that router tells");
    let told = match (req.method, &segs[1..]) {
        (Method::Put, ["tenants", t]) => format!(
            "{}; sent again, a create that was made is answered 409, already exists, and its \
             tenant is reached from here",
            tells(&format!("tenants/{t}"))
        ),
        (_, ["tenants", t, kept @ ("quota" | "hooks" | "read-replicas"), ..]) => {
            tells(&format!("tenants/{t}/{kept}"))
        }
        // No read lists a trace.
        (_, ["tenants", _, "traces", _]) => "; sent again, it changes nothing more".into(),
        (_, ["tenants", t, ..]) => tells(&format!("tenants/{t}")),
        (_, ["nodes", _, "failover"]) => tells("tenants"),
        (_, rest) => tells(rest.first().copied().unwrap_or("")),
    };
    let whose = whose(region);
    Fail(
        503,
        format!("{whose} did not answer ({why}): the change may have been made there{told}"),
    )
}

/// A step of a move across regions that another region's router did not
/// do as asked: refused -- its router answered so, or nothing was sent --
/// or not answered, or answered unreadably, after it may have run there.
/// Taken for refused, a release whose answer was lost was undone: the
/// copy the tenant went to deleted after the region it left had let it
/// go and deleted its source, nothing of the tenant left on any node.
enum Unmet {
    Refused(Fail),
    MayHaveRun(Fail),
}

impl From<Unmet> for Fail {
    fn from(unmet: Unmet) -> Fail {
        match unmet {
            Unmet::Refused(f) | Unmet::MayHaveRun(f) => f,
        }
    }
}

/// A failure as a client is told it: a region not reached with when to ask
/// again.
fn failure(Fail(status, why): Fail) -> Response {
    match status {
        503 => Response::retry_after(503, &why, 1),
        s => Response::error(s, &why),
    }
}

/// An answer another router gave, passed on as it came.
fn response_of(status: u16, headers: &[(String, String)], body: Vec<u8>) -> Response {
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    let content_type = match header("content-type") {
        Some(t) if t.contains("octet-stream") => "application/octet-stream",
        Some(t) if t.contains("text/plain") => "text/plain; charset=utf-8",
        _ => "application/json; charset=utf-8",
    };
    let mut resp = Response {
        status,
        body,
        content_type,
        extra: Vec::new(),
        seq: None,
        history: None,
        version: None,
        no_transform: false,
        vary_encoding: false,
    };
    for name in [
        "Retry-After",
        "Fennec-Quota",
        "Fennec-Node",
        "WWW-Authenticate",
    ] {
        if let Some(v) = header(name) {
            resp = resp.header(name, v);
        }
    }
    resp
}

/// Whether `resp`, a region's router's answer to `tenant`'s create, says
/// that the tenant is that region's: made now, or there already, by a
/// create whose answer was lost. Told by the tenant's name and [`EXISTS`]
/// after it, as every release's router says it, never by those two words
/// alone: an engine's refusal begins with them too, ``already exists: an
/// index on `notes` (a, b)`` (`fennec_http::api::words`), and a node's 409
/// to the create's schema is relayed as it is, the tenant taken back.
fn its_own(tenant: &str, resp: &Response) -> bool {
    let exists = format!("tenant `{tenant}` {EXISTS}");
    resp.status == 201 || (resp.status == 409 && contains(&resp.body, exists.as_bytes()))
}

pub(crate) fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_routers_url_is_its_host() {
        assert_eq!(host("http://10.0.0.1:8090"), "10.0.0.1:8090");
        assert_eq!(host("http://h:1/"), "h:1");
        assert_eq!(host("h:1"), "h:1");
        assert_eq!(host("https://h:1/"), "https://h:1");
        assert_eq!(label("us"), "@us");
    }

    /// A create's 409 keeps the tenant's name where the region's router says
    /// that the tenant exists, or passes on a node that does, and gives it
    /// back where the two words are another refusal's: read alone, they
    /// would keep the name of a tenant its region took back, whose create,
    /// mended and sent again, would be told that it exists.
    #[test]
    fn a_tenant_is_its_regions_by_its_own_name() {
        let said = |status, why: &str| Response::error(status, why);
        assert!(its_own("a1", &Response::json(201, "{}")));
        for why in [
            "tenant `a1` already exists",
            "node `us1`: {\"error\":\"tenant `a1` already exists\"}",
        ] {
            assert!(its_own("a1", &said(409, why)), "{why}");
        }
        for why in [
            "already exists: an index on `notes` (a, b)",
            "already exists: collection `notes`",
            "another operation on `a1` is in progress",
        ] {
            assert!(!its_own("a1", &said(409, why)), "{why}");
        }
        assert!(!its_own("a1", &said(400, "tenant `a1` already exists")));
    }

    /// What a change whose answer was lost is told by is a read that shows
    /// it: the tenant's own was named for each of the changes below it, and
    /// says nothing of a quota, a hook or a read replica.
    #[test]
    fn a_change_unanswered_names_the_read_that_shows_it() {
        let told = |method: Method, path: &str| {
            let path = format!("/_shard/{path}");
            let req = Request {
                method,
                target: path.clone(),
                path,
                query: Vec::new(),
                headers: Vec::new(),
                body: Vec::new(),
                keep_alive: true,
            };
            let Fail(status, why) = unanswered_change(&req, "us", "cut");
            assert_eq!(status, 503, "{why}");
            why
        };
        for (method, changed, read) in [
            (Method::Put, "tenants/acme", "tenants/acme"),
            (Method::Delete, "tenants/acme", "tenants/acme"),
            (Method::Post, "tenants/acme/move", "tenants/acme"),
            (Method::Put, "tenants/acme/quota", "tenants/acme/quota"),
            (Method::Put, "tenants/acme/hooks/gh", "tenants/acme/hooks"),
            (
                Method::Delete,
                "tenants/acme/hooks/gh",
                "tenants/acme/hooks",
            ),
            (
                Method::Put,
                "tenants/acme/read-replicas/us",
                "tenants/acme/read-replicas",
            ),
            (Method::Put, "nodes/us1", "nodes"),
            (Method::Post, "nodes/us1/failover", "tenants"),
            (Method::Put, "regions/eu", "regions"),
        ] {
            let why = told(method, changed);
            let want = format!("may have been made there, which GET /_shard/{read} of that router");
            assert!(why.contains(&want), "{changed}: {why}");
        }
        let why = told(Method::Delete, "tenants/acme/traces/us");
        assert!(!why.contains("GET"), "{why}");
        assert!(
            why.ends_with("sent again, it changes nothing more"),
            "{why}"
        );
    }

    /// The names a region's `GET /_shard/tenants?region=<r>` lists, as its
    /// router writes them (`list_tenants`): a placement, one
    /// frozen by a move, a home with no node. Read as none, every home a
    /// repair looks at was asked again one by one.
    #[test]
    fn a_regions_list_is_read_by_name() {
        let listed = br#"[{"name":"acme","node":"us1","state":"active","region":"us","replica":"us2","bytes":4096},{"name":"globex","node":"us2","state":"moving","region":"us"},{"name":"initech","state":"active","region":"us"}]"#;
        assert_eq!(placed_in(listed), ["acme", "globex", "initech"]);
        assert_eq!(placed_in(b"[]"), Vec::<String>::new());
        assert_eq!(placed_in(b"not a list"), Vec::<String>::new());
    }

    /// A stand-in's target names its tenant past the mark, whatever else
    /// the path holds, and its query is the request's: decoded as the node
    /// decodes it, it is the same tenant and the same rest.
    #[test]
    fn a_stand_ins_target_names_its_tenant_past_the_mark() {
        let segs = |target: &str| -> Vec<String> {
            let path = target.split('?').next().unwrap();
            let decoded = fennec_http::http::percent_decode(path);
            decoded
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        };
        for (sent, want) in [
            ("/t/nosuch/notes", "/t/~nosuch/notes"),
            ("/t/nosuch", "/t/~nosuch"),
            (
                "//t//nosuch/_hooks/paid?x=1",
                "//t//~nosuch/_hooks/paid?x=1",
            ),
            ("/t/no%73uch/q?a=/t/b", "/t/~no%73uch/q?a=/t/b"),
            // Its encoding moves the segments: written again from them.
            ("/t%2Fnosuch/q%20r+s?x", "/t/~nosuch/q%20r%20s?x"),
            ("/t/nosuch%2Fq/r", "/t/~nosuch%2Fq/r"),
            ("/%74/x%2F/nosuch", "/%74/~x%2F/nosuch"),
        ] {
            let tenant = segs(sent)[1].clone();
            let got = stand_in_target(sent, &tenant);
            assert_eq!(got, want, "{sent}");
            let (was, now) = (segs(sent), segs(&got));
            assert_eq!(now[1], format!("~{tenant}"), "{sent}");
            assert_eq!(now[2..], was[2..], "{sent}");
            assert_eq!(now[0], was[0], "{sent}");
        }
    }
}
