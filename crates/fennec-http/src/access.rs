//! Scoped access over HTTP: who a request is, and what it may read and
//! write.
//!
//! A server's `--http-token` is all or nothing. With `--jwt-secret` it also
//! takes HS256 JSON Web Tokens -- with `--jwt-keys`, those a JWKS file's
//! keys verify, HS256, RS256 and ES256 (below) -- and a policy file says
//! what each may do,
//! collection by collection, down to the rows -- the way PostgreSQL's row
//! level security lets a browser talk to the database directly:
//!
//! ```text
//! # collection   access         rows                                 role
//! notes          read,write     where owner = $jwt.sub
//! posts          read           where published = true or author = $jwt.sub
//! posts          write          where author = $jwt.sub
//! messages       read,insert    where room in $jwt.rooms
//! journal        read,insert    where owner = $jwt.sub
//! journal        append-only
//! *              read                                                for dashboard
//! ```
//!
//! A rule without `for` applies to every token; one with it, to tokens whose
//! `role` claim -- or the claim `--jwt-role-claim` names -- names that role
//! (a text, or a list holding it); a role of more than one word, or holding
//! a `#`, is quoted: `for "Account Admin"`. Rules on one collection widen
//! each other, as permissive policies do. A collection no rule grants a
//! token anything does not exist as far as that token can tell. A `#`
//! outside quotes starts a comment.
//!
//! **A claim's name** is letters, digits and `_` as they stand
//! (`$jwt.sub`), or any other in double quotes: `$jwt."cognito:groups"`,
//! `$jwt."https://example.com/roles"`. A top-level claim alone: a path into
//! a nested object is refused ([`claim_name`] says why), and so is an
//! unquoted name running on into `-` or `:` (`$jwt.x-hasura-user-id`).
//!
//! **Grants** are `read`, `insert`, `update` and `delete`, and `write` is
//! the three writes. `update(balance, held)` grants an update of those
//! fields alone: a write over a row by a scoped token -- a `set`, REST
//! `PATCH` and `PUT`, a `/batch` -- is judged by the fields it changes,
//! which must all be one granting rule's, a rule admitting the row before
//! and after ([`Scope::overwrites`], through [`Check`]'s
//! `before_overwrite`). A `put` naming an id would be judged the same way,
//! by the fields that differ; a scoped token names none. An `insert` is a put of new documents; `update` is a
//! `set`, and `delete` a `del`, of rows the token may also read. A token
//! may insert into a collection it cannot read -- an event stream, a trail
//! a client appends to -- which is then not listed to it. `expired` grants
//! the rows past their `@ttl` that `expired()` reads, a reaper's: a
//! statement asking it is held to those rules' filters as well, and
//! neither `write` nor `*` grants it.
//!
//! **Fields a read shows.** `read(pickup, run_at)` grants the rows its
//! filter admits with those fields alone, and `id`: a row shows the fields
//! of every read rule admitting it, the rest answering `null` -- a courier
//! sees a ready order's pickup, and the customer's door once the order is
//! theirs. A field no rule grants is not there for the token (`\d`,
//! `/_schema`, `select *`). One a rule withholds must not show through what
//! a statement does with it either, so a `where` term reading it holds only
//! where the row shows it, and `order`, `group`, `facet`, an aggregate,
//! `match`, `near`, a `lookup` key and a `set`'s values may read it only
//! where every row they reach shows it (`fields`).
//!
//! **Transitions.** A rule's filter reads the row as it stands, and
//! `new.<field>` reads it as the write leaves it -- as `new.` names the
//! document in an upsert's `else set`. A rule that names `new.` is a
//! transition: it grants `update` and nothing else, and it is true or not
//! of the two rows together, where any other rule holds the row before and
//! the row after to its filter each:
//!
//! ```text
//! orders  update(status, run_at)  where customer = $jwt.sub and status = "ready" and new.status = "cancelled" and new.run_at is null
//! ```
//!
//! lets a customer cancel a ready order and nothing else -- not put a
//! cancelled one back, not move one up the queue -- where the one filter
//! `status = "ready" or status = "cancelled"` let the row go either way.
//! A write over a row is the token's when one rule granting `update` there
//! names every field it changes (or names none) and admits it: a
//! transition by being true of the pair, another rule by admitting the row
//! before and the row after. Where no rule of the collection names fields
//! or `new.`, rules widen each other as PostgreSQL's permissive policies
//! do, the row before one's and the row after another's ([`Scope::overwrites`]).
//! A transition picks the rows a `set` may write by what it asks of the
//! row before alone, its `new.` terms taken as passing ([`relaxed`]), and
//! judges each pair as it is written. The row after is held to what the
//! rule says of `new.` and nothing more: what must not move, its field
//! list leaves out.
//!
//! **`returning`** answers what a write wrote, so the rows it answers are
//! held to the read rules: a `set`'s as it wrote them, a `del`'s as they
//! were. A `del` and a `set` pass over the rows the read rules leave out by
//! a field the write does not change -- as a `get` passes them over -- and
//! a `set` that would leave a row its token may not read is refused whole
//! (403), nothing written: written and left out of the answer, a claim
//! would hold a job its worker was never told of; picked by the read rules
//! as the row stood, a courier's claim of a ready order -- theirs to read
//! once claimed -- took nothing and said nothing ([`Scope::answerable`]).
//!
//! **`append-only`** is a line of its own, `<collection> append-only`,
//! with no filter and no role: no scoped token updates or deletes there,
//! whatever its rules grant -- `write` and `*` mean `insert` there, and a
//! rule naming `update` or `delete` for it is refused at startup. It binds
//! scoped tokens, not the server's own: a journal's rows are corrected,
//! erased under the law or swept by `@ttl` by whoever holds that token,
//! and an app server that should only append is given a scoped token too.
//!
//! **A list claim** goes on the right of `in`: `room in $jwt.rooms`, the
//! claim a JSON array, matches the rooms it lists -- `in [$jwt.rooms,
//! 'lobby']` those and one more -- and a text claim there is a list of one.
//! A token whose claim lists more than [`MAX_CLAIM_VALUES`] is refused.
//!
//! **A claim names someone or is not there.** A rule naming a claim the
//! token lacks does not apply, and neither does one naming a claim the
//! token holds as `null`, as `""`, as an object, as a list where the rule
//! reads one value, or as a list holding any of those ([`usable`]): bound,
//! `owner = $jwt.sub` given `null` read every row with no owner. A rule
//! only grants, so one that does not apply grants nothing. A claim a rule
//! orders by (`level <= $jwt.clearance`) holds the other side to its kind,
//! under a `not` too, and so does a value the rule writes there (`level <=
//! '3'` holds of no int) ([`kind_held`]); a claim inside a call or a sum,
//! or in order inside a value, is refused at startup ([`claims_held`]), and
//! so is one inside a text, `owner = '$jwt.sub'`. The
//! tenant claim is the one whose absence widens (`--jwt-unbound-tenants`):
//! held as a value naming no tenant, it reaches none. A `sub` of `""` is no
//! subject.
//!
//! **A rule may read another collection** through `in (get ...)`, its
//! claims bound inside the inner `get` as anywhere in the filter:
//!
//! ```text
//! positions  read  where courier in (get orders select courier where customer = $jwt.sub and (status = "assigned" or status = "picked"))  for customer
//! ```
//!
//! lets a customer read the position of the courier carrying their order.
//! The inner `get` reads the rows of `orders` the token's own `get` would,
//! held to its rules there ([`Scope::held`]: none granting `read` is no
//! row, as PostgreSQL's row security lets a policy's subquery see no row
//! of a table no policy grants); the fields it reads are the policy's, not
//! held to the token's field lists, since its list is never shown, only
//! what it admits. It is answered under the lock that runs each statement,
//! before it runs ([`Scope::bound`]) -- a write's `WITH CHECK` tests a
//! document on its own, where no query runs, as a row's mask asks which
//! rules admit it (`fields`) -- and a `/batch` answers it again for each
//! statement, since the one before may have changed what it reads. A rule
//! naming the fields it shows may read another collection as any other.
//! Its list is held to [`MAX_CLAIM_VALUES`], as a
//! list claim is, and refused past it rather than cut, every value its rows
//! hold in it as `in` tells them apart ([`listed`]). Rules that read each
//! other's collections, at any depth and whatever their roles, are refused
//! at startup: none of them could be answered first. So is an inner `get`
//! that ranks its rows ([`ranking`]), whose answer is a page of the best of
//! them rather than every row its filter holds. A scoped subscription
//! whose rules read another collection is bound again when that collection
//! is written, its rows entering and leaving as the answer moves (`sse`).
//!
//! **Reads** get the rule's filter ANDed into every level of the query:
//! the collection's `where`, each `lookup` below it, a subscription's shape.
//! **Writes** get it twice, as PostgreSQL's `USING` and `WITH CHECK`: a
//! `set` or `del` touches only rows the filter matches, and every document
//! written -- put, or rewritten by a `set` -- has to match it afterwards,
//! which the [`Check`] hook tests on the write path itself. A put that
//! leaves out a field the filter pins to a claim (`owner = $jwt.sub`) gets
//! the claim's value. A scoped put names no `id`: it would overwrite a
//! document the token may not see.
//!
//! A scoped subscription is also told only of the rows it was sent: the
//! shape's usual "a changed id that does not match is a deletion" would
//! tell every user the ids everyone else writes (see `sse`).
//!
//! **Keys.** A JWKS file holds the keys, `{"keys": [...]}` as an identity
//! provider publishes it: `oct` keys verify HS256, `RSA` keys RS256 and
//! `EC` keys on P-256 ES256, so a token an identity provider signs is taken
//! with its public keys alone.
//! A key's kind decides the algorithm it verifies, never the token: an
//! RS256 key's modulus is public, and taken for an HS256 secret it would
//! sign anything. A token naming a `kid` is checked against that key alone;
//! one naming none against each key of its algorithm. The file is read
//! again when it changes, looked at once a second at most, which is the
//! rotation: add the new key, sign with it, and take the old one out once
//! the tokens it signed have expired. A file that no longer reads keeps the
//! keys read last.
//!
//! **Whom a token is for.** A provider's keys sign every token it issues,
//! for every app of a tenant, team or pool: a good signature says who
//! issued a token, not that it was issued for this database. Told issuers,
//! audiences or clients ([`Demands`]: `--jwt-issuer`, `--jwt-audience`,
//! `--jwt-client`), the server takes only a token whose `iss` is one of
//! them, whose `aud` (a text or a list) holds one, whose `azp` -- or
//! `client_id`, where it names no `azp` -- is one; told none, it asks
//! nothing of them, as before. A refusal is 401 naming the check, never the
//! token's value.

use crate::crypto::{
    b64url_decode, b64url_encode, ct_eq, wipe, wipe_text, HmacKey, P256Key, RsaKey,
};
use fennec_core::named::Definition;
use fennec_core::prelude::*;
#[cfg(test)]
use fennec_core::query::TOO_DEEP;
use fennec_core::query::{
    eval, too_deep, truthy, CmpOp, EvalCtx, Mark, Pick, RowAccess, MAX_EXPR_DEPTH,
    MAX_SUBQUERY_VALUES,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::SystemTime;

mod fields;
pub(crate) use fields::read_by;
pub use fields::{Mask, Stored};

/// Who a request is.
#[derive(Clone)]
pub enum Who {
    /// The server's own token, or anyone on a server that asks for none.
    Full,
    Scoped(Arc<Scope>),
}

impl Who {
    pub fn scope(&self) -> Option<&Scope> {
        match self {
            Who::Full => None,
            Who::Scoped(s) => Some(s),
        }
    }

    /// Whether a rule of the token reads another collection: its
    /// statements are then held to its rules as they answer under the lock
    /// that runs them ([`Scope::bound`]), and every other token's path is
    /// the one it was.
    pub fn reaches_out(&self) -> bool {
        matches!(self, Who::Scoped(s) if s.reaching)
    }
}

/// The keys tokens are checked against, and the policy.
pub struct Access {
    keys: RwLock<Arc<Vec<Jwk>>>,
    /// The JWKS file the keys are read again from as it changes.
    source: Option<Source>,
    rules: Vec<Rule>,
    /// The line of each collection [`Lines::append_only`] names.
    append_lines: Vec<usize>,
    /// Whether a rule reads another collection: a token's rules are then
    /// bound for a `not` as well ([`hold`]).
    reaching: bool,
    /// The `append-only`, `call` and `wake` lines, which every scope
    /// shares ([`Lines`]).
    lines: Arc<Lines>,
    /// The lines the log has told of each tenant of a node
    /// ([`Access::unsaid`]), by a hash of each.
    said: Mutex<HashMap<Box<str>, Vec<u64>>>,
    /// Tokens already verified, by their text: a client sends the same one
    /// for as long as it lives, and an RS256 verification takes 38 us (166
    /// in 32-bit limbs), an ES256 one 145, an HS256 token's with its parses
    /// 2.9, a token found here 0.5 (`make jwt-bench`).
    /// Emptied when the keys change, since a key taken out must take its
    /// tokens with it; `exp` and `nbf` are asked on every request. A token
    /// kept past its request is wiped as the cache lets it go ([`forget`]).
    verified: [Mutex<HashMap<Box<str>, Claims>>; SHARDS],
    /// [`Demands::role_claim`], shared with each [`Scope`] for `/_whoami`
    /// to read the roles by: a reference count a request, where the name
    /// copied was an allocation.
    role_claim: Arc<str>,
    demands: Demands,
}

/// The tenants whose lines told of the log are remembered: a few megabytes.
const SAID_KEPT: usize = 65_536;

/// What a token must carry beyond a good signature.
#[derive(Clone, Debug)]
pub struct Demands {
    /// A token with no `exp` is refused (`--jwt-require-exp`, on unless
    /// turned off): one minted without it was taken for ever, and a token
    /// that leaked could not be outlived, only every key rotated.
    pub require_exp: bool,
    /// A token whose `exp` lies further ahead than this many seconds is
    /// refused (`--jwt-max-age`): an `exp` ten years out is no `exp`.
    pub max_age: Option<u64>,
    /// The claim naming the tenant a token is for (`--jwt-tenant-claim`,
    /// `tenant` unless told): on a `--dir` node a token reaches `/t/<t>/`
    /// only when the claim names `<t>` -- a text, or a list holding it.
    pub tenant_claim: String,
    /// On a `--dir` node, take a token whose claims name no tenant for
    /// every tenant (`--jwt-unbound-tenants`). Off, such a token is refused
    /// there: a policy's `owner = $jwt.sub` matches the same user in every
    /// tenant's file, so a token for one tenant read every other.
    pub unbound_tenants: bool,
    /// The issuers a token's `iss` must be one of (`--jwt-issuer`); none
    /// asks nothing of it. A provider's keys sign every token it issues:
    /// one key file read by servers of more than one provider's -- an `oct`
    /// key shared, a file of several providers' keys -- takes any of their
    /// tokens. Compared as written, a trailing `/` and all (Auth0's issuer
    /// ends in one).
    pub issuers: Vec<String>,
    /// The audiences a token's `aud` -- a text, or a list -- must hold one
    /// of (`--jwt-audience`); none asks nothing of it. One issuer's keys
    /// sign for every app it serves -- a Cloudflare Access team's every
    /// application, a Cognito pool's every app client, an Auth0 tenant's
    /// every API -- and a token for another is told apart by its `aud`.
    pub audiences: Vec<String>,
    /// The clients a token's `azp`, or its `client_id` where it names no
    /// `azp`, must be one of (`--jwt-client`); none asks nothing of it.
    /// Cognito's access tokens carry the app client's id in `client_id`,
    /// and an `aud` only when bound to a resource server; Auth0's,
    /// Keycloak's and Clerk's name the app in `azp` (Clerk's leave it out
    /// where the request carried no `Origin`).
    pub clients: Vec<String>,
    /// The claim a rule's `for <role>` reads (`--jwt-role-claim`, `role`
    /// unless told): a text, or a list holding the role. A provider names
    /// its own -- Cognito's `cognito:groups`, Auth0's a namespaced URL.
    pub role_claim: String,
}

impl Default for Demands {
    fn default() -> Demands {
        Demands {
            require_exp: true,
            max_age: None,
            tenant_claim: "tenant".into(),
            unbound_tenants: false,
            issuers: Vec::new(),
            audiences: Vec::new(),
            clients: Vec::new(),
            role_claim: "role".into(),
        }
    }
}

/// What a 401 says of a token the demands refuse: the check it failed,
/// never the value the token holds -- which a refused request's own sender
/// knows, and a log or a proxy in between need not.
const NO_ISSUER: &str = "the token names no issuer (iss) this server takes";
const NO_AUDIENCE: &str = "the token names no audience (aud) this server takes";
const NO_CLIENT: &str = "the token names no client (azp, or client_id) this server takes";
/// A token whose header names `crit`, whatever it lists ([`Access::check`]).
const CRIT_WHY: &str = "the token's header names crit: this server understands no extension";

/// What a token past its `exp` is refused with: its words, and beside them
/// the code a client tells it by (`{"error":..,"code":"token_expired"}`),
/// at which an app refreshes the token without a second thought. Every
/// other -- a signature no key makes, an issuer, audience or client not
/// taken, a token not valid yet, none at all -- names no code, since this
/// server cannot tell which of them a fresh token cures (a key rotation, a
/// clock behind) and which it does not; a client asks its issuer at those
/// too. Asked after the signature and whom the token is for
/// (`Access::verify`), so it is told only of a token this server took
/// until its `exp`; a stream ended at the `exp` says the same
/// (`sse::EXPIRED`).
pub const EXPIRED_WHY: &str = "the token has expired";
pub const EXPIRED_CODE: &str = "token_expired";

/// The code a refusal of a token is told by beside its words, where it has
/// one: [`EXPIRED_CODE`] for [`EXPIRED_WHY`], `None` for every other.
pub fn refusal_code(why: &str) -> Option<&'static str> {
    (why == EXPIRED_WHY).then_some(EXPIRED_CODE)
}

impl Demands {
    /// Whether `claims` name an issuer, an audience and a client this
    /// server takes, where it was told any. An empty text names none, as
    /// an empty token is none: a server told `""` takes no token.
    fn whom(&self, claims: &[(String, Value)]) -> std::result::Result<(), &'static str> {
        let claim = |name: &str| claims.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let one_of = |v: Option<&Value>, list: &[String]| match v {
            Some(Value::Text(t)) => !t.is_empty() && list.iter().any(|x| x == t),
            _ => false,
        };
        if !self.issuers.is_empty() && !one_of(claim("iss"), &self.issuers) {
            return Err(NO_ISSUER);
        }
        if !self.audiences.is_empty() {
            // RFC 7519: a list of texts, or a single text.
            let held = match claim("aud") {
                Some(Value::List(l)) => l.iter().any(|a| one_of(Some(a), &self.audiences)),
                a => one_of(a, &self.audiences),
            };
            if !held {
                return Err(NO_AUDIENCE);
            }
        }
        // `azp` where the token names one: a token naming both is judged
        // by the party it was issued to, not by a `client_id` beside it.
        if !self.clients.is_empty()
            && !one_of(claim("azp").or_else(|| claim("client_id")), &self.clients)
        {
            return Err(NO_CLIENT);
        }
        Ok(())
    }
}

/// The seconds since the epoch a token's `exp` and `nbf` are judged at, as
/// a request's token is verified ([`Access::scope`], `authenticate`), and
/// a token is minted from ([`Access::mint`]). A simulation's build (`--cfg
/// fennec_sim`, which no release is built with) reads the wall clock its
/// scheduler handed the thread (`fennec_core::time::now_ms`), so a token
/// minted for an hour of the run's time expires within it; read from the
/// system's, every token of a run starting in 2027 was judged by today's
/// clock and none expired (`crates/fennec-sim`'s sync subject).
pub(crate) fn unix_now() -> u64 {
    #[cfg(fennec_sim)]
    if let Ok(ms) = fennec_core::time::now_ms() {
        return ms.max(0) as u64 / 1000;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// How long a token `mint` signs lives when its claims name no `exp`.
pub const MINTED_FOR: u64 = 3600;

type Claims = Arc<Verified>;

/// A verified token's claims, kept with its text in [`Access::verified`],
/// and the caller it is worked out once ([`Scope::authority`]): a SHA-256
/// a keyed write, 9 700 instructions of a scoped keyed `set`'s 94 000
/// (`make replay-bench MODE=scoped-keyed`), is one a token while it is
/// kept.
#[derive(Debug)]
struct Verified {
    claims: Vec<(String, Value)>,
    authority: OnceLock<[u8; AUTHORITY_LEN]>,
}

/// The bytes of a caller's digest ([`Scope::authority`]): 128 bits of a
/// SHA-256. Two callers name one with a chance of 2^-128 a pair, a server
/// of 2^32 callers 2^-65 that any two of them do, and a token whose claims
/// were ground to name another's needs 2^128 hashes; and the claims are an
/// issuer's to sign, not a caller's to choose.
pub const AUTHORITY_LEN: usize = 16;

impl Verified {
    fn new(claims: Vec<(String, Value)>) -> Verified {
        Verified {
            claims,
            authority: OnceLock::new(),
        }
    }
}

impl std::ops::Deref for Verified {
    type Target = Vec<(String, Value)>;

    fn deref(&self) -> &Vec<(String, Value)> {
        &self.claims
    }
}

const SHARDS: usize = 16;
/// Tokens a shard keeps, emptied when full.
const KEPT: usize = 256;

/// Empties a shard of the verified tokens, each token's text wiped as it
/// is let go: a JWT is good to whoever holds it until its `exp`. Kept as a
/// boxed text and wiped here rather than held as a `Secret`: a map keyed by
/// a type of its own was 956 more bytes of the server's code, a drain in
/// place of `clear` 444.
fn forget(kept: &mut HashMap<Box<str>, Claims>) {
    for (token, _) in kept.drain() {
        wipe(&mut token.into_boxed_bytes());
    }
}

fn shard(token: &str) -> usize {
    // The signature's last characters are as random as it is.
    let b = token.as_bytes();
    (b[b.len().saturating_sub(2)..]
        .iter()
        .fold(0usize, |a, &c| a * 31 + c as usize))
        % SHARDS
}

struct Source {
    path: PathBuf,
    /// The second the file was last looked at.
    looked: AtomicU64,
    /// What the looks at the file found.
    seen: Mutex<Seen>,
}

/// What [`Access::look`] found of a JWKS file.
struct Seen {
    /// When the file read last was modified.
    read: Option<SystemTime>,
    /// Of a file that did not parse, when it was modified and the second
    /// it was read at: read again [`JWKS_FAILED_AGAIN`] later.
    unparsed: Option<Failed>,
    /// Of a file that could not be read, when it was modified: said once,
    /// and read again at the next look.
    unread: Option<Option<SystemTime>>,
}

/// A JWKS file that did not parse: when it was modified, and the second it
/// was read at.
type Failed = (Option<SystemTime>, u64);

/// How long, in seconds, a JWKS file that did not parse is let be before
/// a request reads it again, its modification time unchanged: one changed
/// is read at the next look, and so is one that could not be read at all.
/// Read at every look, a file that did not parse cost a request each
/// second its read -- on a slow mount, a stall each second -- for as long
/// as it failed.
const JWKS_FAILED_AGAIN: u64 = 60;

struct Jwk {
    kid: Option<String>,
    kind: KeyKind,
}

enum KeyKind {
    /// HS256: the secret's padded blocks hashed once, so a token's check is
    /// two compressions and a MAC, where one made from the secret each time
    /// was four; and no copy of the secret is held, the key wiped as it
    /// drops (a JWKS read again lets the old one go).
    Hmac(HmacKey),
    /// RS256.
    Rsa(RsaKey),
    /// ES256.
    Ec(P256Key),
}

const SHORT: &str = "a JWT secret shorter than 32 bytes can be guessed: HS256 needs 256 bits of it";

/// The keys of a JWKS file: `{"keys": [...]}`, or the list alone. A key of
/// another kind (`OKP`), an `EC` key on another curve than P-256, or one for
/// encryption (`"use": "enc"`) is passed over, as a verifier that does not
/// know it would; a file with no key this server can use is refused.
fn read_jwks(text: &str) -> std::result::Result<Vec<Jwk>, String> {
    let t = text.trim();
    let list = if t.starts_with('[') {
        t
    } else {
        // A JWK holds no `[` or `]` inside a string: base64url, a kid, an
        // algorithm's name, a URL -- only `x5c`'s list and `key_ops`'s.
        let at = t
            .find("\"keys\"")
            .ok_or("a JWKS file is {\"keys\": [...]}")?;
        let open = at
            + t[at..]
                .find('[')
                .ok_or("a JWKS file is {\"keys\": [...]}")?;
        let mut depth = 0;
        let close = t[open..]
            .char_indices()
            .find(|&(_, c)| {
                depth += (c == '[') as i32 - (c == ']') as i32;
                depth == 0
            })
            .ok_or("the list of keys is not closed")?
            .0;
        &t[open..=open + close]
    };
    let mut docs =
        fennec_core::json::parse_documents(list).map_err(|e| format!("a JWKS file: {e}"))?;
    let keys = jwks_keys(&docs);
    // Its texts, an HS256 key's `k` among them: wiped before they are
    // freed, whatever the file was found to hold.
    for (_, v) in docs.iter_mut().flatten() {
        if let Value::Text(t) = v {
            wipe_text(t);
        }
    }
    let keys = keys?;
    if keys.is_empty() {
        return Err("no HS256, RS256 or ES256 key in the JWKS file".into());
    }
    Ok(keys)
}

/// The keys `docs`, a JWKS file's, hold.
fn jwks_keys(docs: &[Vec<(String, Value)>]) -> std::result::Result<Vec<Jwk>, String> {
    let mut keys = Vec::new();
    for d in docs {
        let text = |k: &str| match d.iter().find(|(n, _)| n == k) {
            Some((_, Value::Text(t))) => Some(t.as_str()),
            _ => None,
        };
        let bytes = |k: &str| -> std::result::Result<Vec<u8>, String> {
            b64url_decode(text(k).ok_or(format!("a key without `{k}`"))?)
                .ok_or(format!("`{k}` is not base64url"))
        };
        if text("use").is_some_and(|u| u != "sig") {
            continue;
        }
        let kid = text("kid").map(str::to_string);
        let alg = text("alg");
        // An `EC` key on P-384 or P-521 is ES384's or ES512's, passed over.
        let p256 = text("crv") == Some("P-256");
        let kind = match text("kty") {
            Some("oct") if alg.is_none_or(|a| a == "HS256") => {
                let mut k = bytes("k")?;
                let short = k.len() < 32;
                let key = (!short).then(|| HmacKey::new(&k));
                wipe(&mut k);
                KeyKind::Hmac(key.ok_or(SHORT)?)
            }
            Some("RSA") if alg.is_none_or(|a| a == "RS256") => KeyKind::Rsa(
                RsaKey::new(&bytes("n")?, &bytes("e")?)
                    .ok_or("an RSA key of 2048 to 8192 bits and an odd exponent from 3")?,
            ),
            Some("EC") if p256 && alg.is_none_or(|a| a == "ES256") => KeyKind::Ec(
                P256Key::new(&bytes("x")?, &bytes("y")?)
                    .ok_or("an EC key's `x` and `y` must be a point of P-256, 32 bytes each")?,
            ),
            _ => continue,
        };
        keys.push(Jwk { kid, kind });
    }
    Ok(keys)
}

/// What a rule grants, as bits: `read`, `insert`, `update`, `delete`.
const READ: u8 = 1;
const INSERT: u8 = 2;
const UPDATE: u8 = 4;
const DELETE: u8 = 8;
/// `expired`: the rows past their `@ttl`, which `expired()` reads and
/// every other read leaves out -- a reaper's, never granted by `read`,
/// `write` or `*`: a hold that lapsed is not a user's to see again.
const EXPIRED: u8 = 16;
/// `write`.
const WRITES: u8 = INSERT | UPDATE | DELETE;

/// The most values a list claim may hand a rule's `in`. A token is signed
/// by whoever issues them, but the server builds a filter of the list on
/// every request and tests it against every row read and every document
/// written: a token listing a million rooms would cost every request it
/// makes. 1 000 rooms or teams is far past a person's; past it, the
/// membership belongs in the rows (a collection per room, or a tenant).
/// One number with a call's (`fennec_core::named::MAX_CLAIM_VALUES`).
pub const MAX_CLAIM_VALUES: usize = fennec_core::named::MAX_CLAIM_VALUES;

struct Rule {
    /// The line of the policy it stands on.
    line: usize,
    /// `None` for `*`.
    collection: Option<Arc<str>>,
    ops: u8,
    /// The writes named one by one, which an `append-only` line refuses.
    named: u8,
    /// `update(a, b)`: the fields an update by this rule may change; `None`
    /// for every one (`update`, `write`).
    fields: Option<Arc<[String]>>,
    /// `read(a, b)`: the fields a row this rule admits shows; `None` for
    /// every one (`read`).
    read_fields: Option<Arc<[String]>>,
    /// With `$jwt.<claim>` as parameter `k`, the claim `claims[k]`, as the
    /// policy writes it.
    filter: Option<Expr>,
    /// `filter` as a token's claims are bound into it, its own values held to
    /// their kinds ([`hold_written`]): where it stands alone, and under an
    /// odd number of `not`s.
    held: [Option<Arc<Expr>>; 2],
    /// A transition's (a filter naming `new.`): what it asks of the row
    /// before alone ([`relaxed`]), which picks the rows; `None` for every
    /// row, and for a rule that is no transition.
    before: Option<Arc<Expr>>,
    transition: bool,
    /// The filter as the policy writes it, `$jwt.<claim>` and all: what
    /// `/_whoami` shows a token it applies to.
    text: Option<Arc<str>>,
    claims: Vec<String>,
    /// Beside each of `claims`, whether the filter reads it as a list
    /// wherever it reads it -- in an `in`'s list, or as the list `has`
    /// looks in -- so that a token may give a list there ([`usable`]).
    lists: Vec<bool>,
    role: Option<String>,
    /// The collections its inner `get`s read, at any depth: what a ring of
    /// rules reading each other is found by at startup ([`ring`]).
    reads: Vec<String>,
}

/// `transfer, refund call [for teller]`: the statements a line grants
/// calling, to its role or to every token.
#[derive(Clone)]
struct CallLine {
    line: usize,
    names: Vec<String>,
    role: Option<String>,
}

/// The policy's lines a token's scope reads beside its rules, one `Arc`
/// every scope shares: a line's role is asked of the token as its grant is
/// ([`Scope::granted`]), never as a scope is made. A scope is made for
/// every request, and collecting there the names a token's roles are
/// granted -- a `Vec` and a `String` made and freed for one `wake` line --
/// cost every write of a token a line granted 918 instructions, 2.7% of a
/// scoped `set` (`docs/design/named-statements.md`, F2's slice 4).
#[derive(Clone)]
struct Lines {
    /// The collections no scoped token updates or deletes in (`append-only`
    /// lines), `*` for every one.
    append_only: Vec<String>,
    /// The `call` lines: the named statements a role may call.
    calls: Vec<CallLine>,
    /// The `wake` lines: the statements bound to writes a role's writes
    /// may wake.
    wakes: Vec<CallLine>,
    /// The claims that decide what a token may do, sorted, each once
    /// ([`authority_claims`]): what a caller is, for what is kept for one
    /// caller alone ([`Scope::authority`]).
    authority: Vec<String>,
}

/// The claims that decide what a token may do: its issuer and subject, the
/// claim naming its tenants and the one naming its roles, and every claim a
/// rule reads -- sorted, each once. Two tokens holding the same values of
/// these are one caller to the server, whatever else they hold.
fn authority_claims(rules: &[Rule], demands: &Demands) -> Vec<String> {
    let mut names: Vec<String> = ["iss", "sub"]
        .into_iter()
        .map(str::to_string)
        .chain([demands.tenant_claim.clone(), demands.role_claim.clone()])
        .chain(rules.iter().flat_map(|r| r.claims.iter().cloned()))
        .filter(|n| !n.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// A token's rules, its claims bound in.
pub struct Scope {
    subject: Option<String>,
    /// When the token lapses, in milliseconds since the epoch: what a
    /// request held open past it -- a subscription -- is ended at.
    expires: Option<u64>,
    rules: Vec<Bound>,
    /// Whether a rule reads another collection ([`Who::reaches_out`]).
    reaching: bool,
    /// The tenants the token names in its tenant claim; `None` where it
    /// names none.
    tenants: Option<Vec<String>>,
    /// A token naming no tenant reaches every one (`--jwt-unbound-tenants`).
    unbound: bool,
    /// The policy's `append-only` collections, and its `call` and `wake`
    /// lines, a role's grant asked of `roles` as it is ([`Self::granted`]):
    /// none unless a line names one.
    lines: Arc<Lines>,
    /// Whether a read rule of the token names its fields (`read(a, b)`):
    /// a token none of whose do takes the path it took before them.
    fielded: bool,
    /// What the runs of the statements bound to the request's writes are
    /// charged to ([`crate::calls::Runs`]): nothing until the request is
    /// known ([`Self::charge`]).
    runs: crate::calls::Runs,
    /// The token's claims and the claim a rule's `for` reads, for
    /// `/_whoami` to say which roles the server took (the studio shows
    /// them) and a `call` or `wake` line's role to be asked of
    /// ([`Self::granted`]): read there alone, so a request pays two
    /// reference counts.
    roles: (Claims, Arc<str>),
}

/// A rule as one token holds it, made for each of its rules at every
/// request: what the policy says is the policy's own, shared, and what is
/// worked out of the token's claims ([`Held`]) is a pointer until it is.
#[derive(Clone)]
struct Bound {
    collection: Option<Arc<str>>,
    ops: u8,
    fields: Option<Arc<[String]>>,
    read_fields: Option<Arc<[String]>>,
    /// The token's value of each claim the rule names ([`Rule::claims`]),
    /// for its filters to be bound to; none once they are.
    values: Vec<Value>,
    filter: Option<Held>,
    /// [`Rule::before`].
    before: Option<Held>,
    transition: bool,
    text: Option<Arc<str>>,
    /// Its filter holds an inner `get` not answered yet ([`Scope::bound`]).
    reaches: bool,
    /// Its filter reads another collection, answered or not.
    reads_out: bool,
}

/// A bound rule's filter, which [`Bound::filter`] reads.
#[derive(Clone)]
enum Held {
    /// The policy's own, where the rule names no claim: every request shares
    /// it. Copied, it was an allocation a node, made and freed for every such
    /// rule at every request, whatever the request read.
    Policy(Arc<Expr>),
    /// The policy's, the token's claims bound into it by the first that asks,
    /// for a place under an even number of `not`s or an odd one ([`hold`]). A
    /// token is made anew for each request, which reads a collection or two of
    /// those its rules name: bound as it was made, every rule's claims were at
    /// each request, and one whose comparison is held to its claim's kind
    /// ([`kind_held`]) is a dozen allocations, 4 400 instructions of a row
    /// read by id under another rule.
    Claims {
        rule: Arc<Expr>,
        pass: bool,
        bound: OnceLock<Box<Expr>>,
    },
    /// Made for this request: its inner `get`s held or answered.
    Token(Expr),
}

impl Held {
    /// The policy's `filter` for a token holding `values`, those of the claims
    /// it names.
    fn of(filter: &Option<Arc<Expr>>, values: &[Value], pass: bool) -> Option<Held> {
        let rule = Arc::clone(filter.as_ref()?);
        Some(match values.is_empty() {
            true => Held::Policy(rule),
            false => Held::Claims {
                rule,
                pass,
                bound: OnceLock::new(),
            },
        })
    }
}

impl Bound {
    /// The rule's filter, the token's claims in it.
    fn filter(&self) -> Option<&Expr> {
        self.held(&self.filter)
    }

    fn held<'a>(&'a self, f: &'a Option<Held>) -> Option<&'a Expr> {
        Some(match f.as_ref()? {
            Held::Policy(e) => e,
            Held::Claims { rule, pass, bound } => {
                bound.get_or_init(|| Box::new(bind_held(rule, &self.values, *pass)))
            }
            Held::Token(e) => e,
        })
    }

    /// [`Self::filter`], taken out for a request to change.
    fn take_filter(&mut self) -> Option<Expr> {
        Some(match self.filter.take()? {
            Held::Policy(e) => Arc::unwrap_or_clone(e),
            Held::Claims { rule, pass, bound } => match bound.into_inner() {
                Some(e) => *e,
                None => bind_held(&rule, &self.values, pass),
            },
            Held::Token(e) => e,
        })
    }

    /// What the rule asks of a row as it stands: its filter, or a
    /// transition's half of it the row before can answer.
    fn using(&self) -> Option<&Expr> {
        match self.transition {
            true => self.held(&self.before),
            false => self.filter(),
        }
    }

    /// Whether [`Self::using`] asks anything, nothing bound to say so.
    fn picks(&self) -> bool {
        match self.transition {
            true => self.before.is_some(),
            false => self.filter.is_some(),
        }
    }

    /// Whether the rule is one of `collection`'s ([`covers`]).
    #[inline]
    fn covers(&self, collection: &str) -> bool {
        covers(self.collection.as_deref(), collection)
    }
}

impl Rule {
    /// Whether the rule is one of `collection`'s ([`covers`]).
    fn covers(&self, collection: &str) -> bool {
        covers(self.collection.as_deref(), collection)
    }

    /// The collections it names: its own, and those its inner `get`s read.
    fn names(&self) -> impl Iterator<Item = &str> {
        let reads = self.reads.iter().map(String::as_str);
        self.collection.as_deref().into_iter().chain(reads)
    }
}

/// Whether a rule on `rule` -- `None` for `*` -- is one of `collection`'s:
/// its own, or `*` over any collection but the server's own
/// ([`fennec_core::declared::own`], a name starting with `_`). Those hold
/// another subject's `Idempotency-Key`s and kept answers, consumers'
/// cursors, a hook's keys: an unfiltered `* read` read every user's, a `*`
/// granting `delete` took a key so its replay ran twice, and one granting
/// `insert` planted one so a request was answered as done and never ran.
/// No rule names one either ([`Access::with`] refuses it), so a token is
/// granted nothing there, and they do not exist for it. The first byte is
/// asked only of a `*` rule, the one place a rule matched every name.
#[inline]
fn covers(rule: Option<&str>, collection: &str) -> bool {
    match rule {
        Some(c) => c == collection,
        None => !fennec_core::declared::own(collection),
    }
}

/// The collection of the server's own (`_`-named) `stmt` would make,
/// change, compact or write, if any: refused to every token, the server's
/// own among them, which reads them alone ([`crate::scoped`]). A compact
/// of the whole file compacts them with the rest, as the file's own
/// compaction does; one naming one is held to the rule with the others.
/// They are made with their own shape by the code that keeps them --
/// `_idempotency`'s by `idempotent::keep`, under the write lock beside the
/// write it keys -- and written through the engine there, never by a
/// client's statement: a `create collection _idempotency (key int)` of the
/// server's token broke every keyed write after it, and a statement
/// deleting a key made its write run twice. A scoped token never gets here
/// with one: its rules reach none, and the rewrite answered it as a
/// missing collection.
#[inline]
pub fn own_written(stmt: &Statement) -> Option<&str> {
    let name = match stmt {
        Statement::Put { collection, .. }
        | Statement::Update { collection, .. }
        | Statement::Delete { collection, .. }
        | Statement::CreateIndex { collection, .. }
        | Statement::CreateComposite { collection, .. }
        | Statement::DropComposite { collection, .. }
        | Statement::AlterCollection { collection, .. } => collection,
        Statement::CreateCollection { schema, .. } => &schema.name,
        Statement::DropCollection { name, .. } => name,
        Statement::Compact(Some(name)) => name,
        _ => return None,
    };
    fennec_core::declared::own(name).then_some(name.as_str())
}

/// [`own_written`] as the refusal it is (403).
#[inline]
pub fn own_refused(stmt: &Statement) -> Result<()> {
    own_written(stmt).map_or(Ok(()), |name| Err(own_refusal(name)))
}

/// The refusal of a client's change to `name`, a collection of the
/// server's own. Cold, its text made out of the line of every statement
/// the server's token runs (`run_query`).
#[cold]
#[inline(never)]
pub fn own_refusal(name: &str) -> Error {
    denied(format!(
        "`{name}` is the server's own: a collection whose name starts with `_` is made, \
         changed and written by the server alone, and its token reads it"
    ))
}

fn denied(msg: String) -> Error {
    Error::Denied(msg)
}

impl Access {
    /// `policy` is the text of a policy file (module header).
    pub fn new(secret: &[u8], policy: &str) -> std::result::Result<Access, String> {
        if secret.len() < 32 {
            return Err(SHORT.into());
        }
        let key = Jwk {
            kid: None,
            kind: KeyKind::Hmac(HmacKey::new(secret)),
        };
        Access::with(vec![key], None, policy)
    }

    /// The keys of the JWKS file at `path`, read again as it changes.
    pub fn from_jwks(path: &std::path::Path, policy: &str) -> std::result::Result<Access, String> {
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let mut text =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let keys = read_jwks(&text);
        wipe_text(&mut text);
        let keys = keys.map_err(|e| format!("{}: {e}", path.display()))?;
        let source = Source {
            path: path.to_path_buf(),
            looked: AtomicU64::new(0),
            seen: Mutex::new(Seen {
                read: modified,
                unparsed: None,
                unread: None,
            }),
        };
        Access::with(keys, Some(source), policy)
    }

    /// The keys of a JWKS file's text, read as [`Access::from_jwks`] reads
    /// a file's and never again: the `jwt` fuzz target's
    /// (`crates/fennec-fuzz`), which reads arbitrary bytes as one.
    pub fn from_jwks_text(text: &str, policy: &str) -> std::result::Result<Access, String> {
        Access::with(read_jwks(text)?, None, policy)
    }

    fn with(
        keys: Vec<Jwk>,
        source: Option<Source>,
        policy: &str,
    ) -> std::result::Result<Access, String> {
        let mut rules = Vec::new();
        let (mut append_only, mut append_lines) = (Vec::new(), Vec::new());
        let mut calls = Vec::new();
        let mut wakes = Vec::new();
        // Few editors show one, and the first line's collection was taken
        // to begin with it: a grant there reached nothing, and an
        // `append-only` held nothing.
        if policy.starts_with('\u{feff}') {
            return Err(
                "policy line 1: the file begins with a byte order mark: save it as UTF-8 \
                 without one"
                    .into(),
            );
        }
        for (n, line) in policy.lines().enumerate() {
            let line = uncommented(line).trim();
            if line.is_empty() {
                continue;
            }
            let at = |e: String| format!("policy line {}: {e}", n + 1);
            if let Some(c) = call_line(line, n + 1).map_err(at)? {
                calls.push(c);
                continue;
            }
            if let Some(w) = wake_line(line, n + 1).map_err(at)? {
                wakes.push(w);
                continue;
            }
            // The server's own collections are no rule's, `*` reaching none
            // of them ([`covers`]): a rule naming one, or reading one through
            // an inner `get`, would say otherwise.
            let servers = |c: &str| {
                at(format!(
                    "`{c}` is the server's own: no rule names or reads a collection whose name \
                     starts with `_`, and `*` reaches none of them"
                ))
            };
            let mut words = line.split_whitespace();
            if let (Some(c), Some("append-only")) = (words.next(), words.next()) {
                if words.next().is_some() {
                    return Err(at("`append-only` takes no filter and no role: it holds \
                                   every scoped token"
                        .into()));
                }
                one_collection(c).map_err(at)?;
                if fennec_core::declared::own(c) {
                    return Err(servers(c));
                }
                append_only.push(c.to_string());
                append_lines.push(n + 1);
                continue;
            }
            let r = rule(line, n + 1).map_err(at)?;
            if let Some(c) = r.names().find(|c| fennec_core::declared::own(c)) {
                return Err(servers(c));
            }
            rules.push(r);
        }
        // A rule granting what an `append-only` line takes away says two
        // things, and which was meant is not for the server to guess.
        // `write` and `*` stand for more than the one collection, and mean
        // `insert` there.
        for r in &rules {
            let Some(c) = &r.collection else { continue };
            let named = r.named & (UPDATE | DELETE) != 0;
            if named && append_only.iter().any(|a| a == "*" || **a == **c) {
                return Err(format!(
                    "policy line {}: `{c}` is append-only, and the rule grants `update` or \
                     `delete` there",
                    r.line
                ));
            }
        }
        if let Some(why) = ring(&rules) {
            return Err(why);
        }
        let authority = authority_claims(&rules, &Demands::default());
        Ok(Access {
            keys: RwLock::new(Arc::new(keys)),
            source,
            reaching: rules.iter().any(|r| !r.reads.is_empty()),
            rules,
            append_lines,
            lines: Arc::new(Lines {
                append_only,
                calls,
                wakes,
                authority,
            }),
            said: Mutex::default(),
            verified: Default::default(),
            role_claim: Arc::from(Demands::default().role_claim.as_str()),
            demands: Demands::default(),
        })
    }

    /// Each statement a `call` line names, with its line: what the server
    /// logs where a database holds none of that name, as it starts, as a
    /// tenant opens, and as a `drop` takes one away -- a typo grants
    /// nothing, silently, otherwise.
    pub fn call_grants(&self) -> impl Iterator<Item = (usize, &str)> {
        (self.lines.calls.iter()).flat_map(|c| c.names.iter().map(move |n| (c.line, n.as_str())))
    }

    /// Each statement a `wake` line names, with its line: logged where a
    /// database holds none of that name or holds it callable, as
    /// [`Self::call_grants`]' are.
    pub fn wake_grants(&self) -> impl Iterator<Item = (usize, &str)> {
        (self.lines.wakes.iter()).flat_map(|c| c.names.iter().map(move |n| (c.line, n.as_str())))
    }

    /// Each collection an `append-only` line names, with its line: logged
    /// where a database holds none of that name, as [`Self::call_grants`]'
    /// are -- `ledgr append-only` held nothing, and every `set` and `del`
    /// of the ledger's rows ran.
    pub fn append_only(&self) -> impl Iterator<Item = (usize, &str)> {
        let names = self.lines.append_only.iter().map(String::as_str);
        self.append_lines.iter().copied().zip(names)
    }

    /// What the server logs of each comparison a rule makes between a field
    /// `db` declares and a value the rule writes of another kind, with the
    /// rule's line and the rows its condition lets through: `level <= '3'`
    /// over an int none ([`kind_held`]), and `level != '3'` every one, the 3s
    /// it was written to keep out among them.
    pub fn miskinded(&self, db: &Database) -> Vec<(usize, String)> {
        let (mut out, names) = (Vec::new(), db.collection_names());
        for r in &self.rules {
            let Some(f) = &r.filter else { continue };
            for name in names.iter().filter(|c| r.covers(c)) {
                let top = Stands {
                    pass: true,
                    here: true,
                };
                miskinded(f, Some(top), db, name, &mut |why| {
                    // One inner `get`, met from each collection of a `*`.
                    if !out.contains(&(r.line, why.clone())) {
                        out.push((r.line, why));
                    }
                });
            }
        }
        out
    }

    /// Of `lines`, what the log tells of the policy over a `tenant` as it
    /// opens, those it did not tell of it at the open before. A tenant
    /// closed idle is opened again at its next request, and a node of
    /// tenants of several schemas has a line to tell of most: a policy of
    /// one typo filled the node's log with it. Of up to [`SAID_KEPT`]
    /// tenants, then from the start.
    pub(crate) fn unsaid(&self, tenant: &str, mut lines: Vec<String>) -> Vec<String> {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let hash = |l: &String| BuildHasherDefault::<DefaultHasher>::default().hash_one(l);
        let now: Vec<u64> = lines.iter().map(hash).collect();
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if said.len() >= SAID_KEPT && !said.contains_key(tenant) {
            said.clear();
        }
        let before = match now.is_empty() {
            true => said.remove(tenant),
            false => said.insert(tenant.into(), now),
        };
        if let Some(before) = before {
            lines.retain(|l| !before.contains(&hash(l)));
        }
        lines
    }

    /// Nothing is told yet of `tenant`, made now: what was told of its name
    /// was of one deleted since.
    pub(crate) fn unknown(&self, tenant: &str) {
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        said.remove(tenant);
    }

    /// The same keys and policy, holding tokens to `demands`. A token kept
    /// passed the demands it was checked under ([`Access::check`]), so
    /// those kept are let go.
    pub fn demanding(mut self, demands: Demands) -> Access {
        self.role_claim = Arc::from(demands.role_claim.as_str());
        // The claims naming a token's tenants and roles may be others now.
        self.lines = Arc::new(Lines {
            authority: authority_claims(&self.rules, &demands),
            ..Lines::clone(&self.lines)
        });
        self.demands = demands;
        for v in &self.verified {
            forget(&mut v.lock().unwrap_or_else(|e| e.into_inner()));
        }
        self
    }

    /// The keys, the file's read again first where it changed -- looked at
    /// once in a second `now`, at most, by one request: another meeting
    /// its read goes on with the keys as they are, never waiting on it.
    ///
    /// The time the file was modified is kept once a read of it took, and
    /// only then: a file rewritten in place and read half-written fails,
    /// and the whole file is read at a later look even where it was
    /// finished under the same time -- a file system keeping whole
    /// seconds, a write inside one tick. Kept as the read began, the
    /// finished file was never read, and a key the rotation took out went
    /// on verifying tokens. A file that does not parse is read again until
    /// it does: at the next look where its time moved, and
    /// [`JWKS_FAILED_AGAIN`] after where it did not, said once a time it
    /// was modified at. One that could not be read -- an error opening or
    /// reading it, which says nothing of what it holds -- is read again at
    /// the next look whatever its time, said once a time too.
    fn keys(&self, now: u64) -> Arc<Vec<Jwk>> {
        if let Some(src) = &self.source {
            if src.looked.swap(now, Ordering::Relaxed) != now {
                self.look(src, now);
            }
        }
        self.keys.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// [`Self::keys`]' look at the file, at `now`.
    #[cold]
    #[inline(never)]
    fn look(&self, src: &Source, now: u64) {
        let mut seen = match src.seen.try_lock() {
            Ok(seen) => seen,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let modified = std::fs::metadata(&src.path).and_then(|m| m.modified()).ok();
        if modified == seen.read {
            return;
        }
        let unparsed = seen.unparsed.filter(|(m, _)| *m == modified);
        if unparsed.is_some_and(|(_, at)| now < at.saturating_add(JWKS_FAILED_AGAIN)) {
            return;
        }
        // An error reading the file is no word on what it holds -- a
        // process out of descriptors under load, a mount gone stale, a
        // file renamed in before it could be read -- and the next look
        // reads it again. Held back the minute a file that did not parse
        // is, a rotation renamed in under a new time and met by such an
        // error was taken a minute late: its new key's tokens refused, a
        // key it took out verifying, all that minute.
        let mut text = match std::fs::read_to_string(&src.path) {
            Ok(text) => text,
            Err(e) => {
                if seen.unread != Some(modified) {
                    crate::log!(
                        "{}: {e}; the keys read before stay, and the file is read again at \
                         the next request, until it reads",
                        src.path.display()
                    );
                    seen.unread = Some(modified);
                }
                return;
            }
        };
        let read = read_jwks(&text);
        wipe_text(&mut text);
        match read {
            Ok(keys) => {
                *seen = Seen {
                    read: modified,
                    unparsed: None,
                    unread: None,
                };
                *self.keys.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(keys);
                for v in &self.verified {
                    forget(&mut v.lock().unwrap_or_else(|e| e.into_inner()));
                }
            }
            Err(e) => {
                if unparsed.is_none() {
                    crate::log!(
                        "{}: {e}; the keys read before stay, and the file is read again as it \
                         changes, or in a minute, until it parses",
                        src.path.display()
                    )
                }
                seen.unparsed = Some((modified, now));
            }
        }
    }

    /// A token for `claims`, a JSON object -- what `fennec-server --mint-token`
    /// prints.
    /// Signed with the first HS256 key, its `kid` named. Claims naming no
    /// `exp` get one [`MINTED_FOR`] seconds from now -- or `--jwt-max-age`
    /// from now where that is sooner: a server refuses a token without one
    /// ([`Demands::require_exp`]) and one further ahead than its age. On a
    /// server told an issuer, an audience or a client, claims naming none
    /// get the first it was told (`iss`, `aud`, `azp`). Either way, it
    /// mints no token it would refuse.
    pub fn mint(&self, claims: &str) -> std::result::Result<String, String> {
        let parsed = fennec_core::json::parse_object(claims).map_err(|e| e.to_string())?;
        numbered(&parsed)?;
        let mut more = String::new();
        let mut stamp = |name: &str, value: &str| {
            if !parsed.iter().any(|(k, _)| k == name) {
                more.push_str(&format!(",\"{name}\":{value}"));
            }
        };
        let life = self
            .demands
            .max_age
            .map_or(MINTED_FOR, |m| m.min(MINTED_FOR));
        stamp("exp", &(unix_now() + life).to_string());
        let d = &self.demands;
        for (name, told) in [
            ("iss", &d.issuers),
            ("aud", &d.audiences),
            ("azp", &d.clients),
        ] {
            if let Some(first) = told.first() {
                let mut text = String::new();
                fennec_core::json::escape_into(&mut text, first);
                stamp(name, &text);
            }
        }
        let stamped;
        let claims = if more.is_empty() {
            claims
        } else {
            let open = claims.trim().strip_suffix('}').unwrap_or("{").trim_end();
            let more = if open.ends_with('{') {
                &more[1..]
            } else {
                &more
            };
            stamped = format!("{open}{more}}}");
            &stamped
        };
        let keys = self.keys.read().unwrap_or_else(|e| e.into_inner()).clone();
        let (kid, secret) = keys
            .iter()
            .find_map(|k| match &k.kind {
                KeyKind::Hmac(key) => Some((k.kid.as_deref(), key)),
                KeyKind::Rsa(_) | KeyKind::Ec(_) => None,
            })
            .ok_or(
                "no HS256 key to sign with: an RS256 or ES256 key's private half is its owner's",
            )?;
        let mut head = String::from(r#"{"alg":"HS256","typ":"JWT""#);
        if let Some(kid) = kid {
            head.push_str(r#","kid":"#);
            fennec_core::json::escape_into(&mut head, kid);
        }
        head.push('}');
        let head = b64url_encode(head.as_bytes());
        let body = b64url_encode(claims.as_bytes());
        let sig = secret.mac(&[format!("{head}.{body}").as_bytes()]);
        Ok(format!("{head}.{body}.{}", b64url_encode(&sig)))
    }

    /// The scope of a token, checked: HS256, RS256 or ES256, signed with one
    /// of the keys, not expired and already valid, at `now` seconds since
    /// the epoch.
    pub fn scope(&self, token: &str, now: u64) -> std::result::Result<Scope, &'static str> {
        let claims = self.verify(token, now)?;
        let claim = |name: &str| claims.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        // A role is a text, or a list of them, the token holding each, in
        // the claim the server reads roles from (`role` unless told).
        let has_role = |role: &str| match claim(&self.demands.role_claim) {
            Some(Value::Text(r)) => r == role,
            Some(Value::List(l)) => l.iter().any(|v| v.as_text() == Some(role)),
            _ => false,
        };
        // A policy of a line or two is most of them: a `Vec`'s first room is
        // four rules', which is most of what such a token's request allocates.
        let mut rules = Vec::with_capacity(self.rules.len().min(4));
        // Each rule bound for a place under an odd number of `not`s as
        // well, where a rule reads another collection: what a `not ... in`
        // over its collection is held to ([`hold`]).
        let mut negated = Vec::new();
        'rules: for r in &self.rules {
            if r.role.as_deref().is_some_and(|role| !has_role(role)) {
                continue;
            }
            // A rule naming a claim the token lacks does not apply: a filter
            // with a hole in it would match rows it was never meant to. Nor
            // does one naming a claim the token holds as `null`, `""` or a
            // value the rule cannot compare where it reads it ([`usable`]):
            // bound, each was such a hole. A rule grants and never takes
            // away, so one that does not apply grants nothing.
            let mut values = Vec::with_capacity(r.claims.len());
            for (c, &list) in r.claims.iter().zip(&r.lists) {
                match claim(c) {
                    Some(Value::List(l)) if l.len() > MAX_CLAIM_VALUES => {
                        return Err("a list claim the policy reads holds more than 1 000 values")
                    }
                    Some(v) if usable(v, list) => values.push(v.clone()),
                    _ => continue 'rules,
                }
            }
            if self.reaching {
                negated.push(Held::of(&r.held[1], &values, false));
            }
            rules.push(Bound {
                collection: r.collection.clone(),
                ops: r.ops,
                fields: r.fields.clone(),
                read_fields: r.read_fields.clone(),
                filter: Held::of(&r.held[0], &values, true),
                before: Held::of(&r.before, &values, true),
                values,
                transition: r.transition,
                text: r.text.clone(),
                reaches: !r.reads.is_empty(),
                reads_out: !r.reads.is_empty(),
            });
        }
        let reaching = rules.iter().any(|r| r.reaches);
        if reaching {
            Scope::held(&mut rules, negated);
        }
        // Anything but a text or a list of texts names no tenant: a number
        // or an object compared as text could be made to match. Only a
        // token without the claim names none, which `--jwt-unbound-tenants`
        // takes for every tenant: one holding it as `null`, `""`, a number
        // or a list of no tenant's name is held to none, since the issuer
        // meant to bind it -- `"tenant": user.tenant` minted `null` for a
        // user without one, and that token reached every tenant.
        let tenants = match claim(&self.demands.tenant_claim) {
            None => None,
            Some(Value::Text(t)) if !t.is_empty() => Some(vec![t.clone()]),
            Some(Value::List(l)) => Some(
                l.iter()
                    .filter_map(|v| match v {
                        Value::Text(t) if !t.is_empty() => Some(t.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            Some(_) => Some(Vec::new()),
        };
        // An empty claim name is none (`--jwt-tenant-claim ""` is refused
        // at the start): read as the claim no token holds, it left every
        // token unbound, and `--jwt-unbound-tenants` took each for every
        // tenant. A library's `Demands` holding one binds every token to
        // none.
        let tenants = match self.demands.tenant_claim.is_empty() {
            true => Some(Vec::new()),
            false => tenants,
        };
        // Saturated: an `exp` whose milliseconds a `u64` cannot hold is the
        // furthest instant. Multiplied, it wrapped and ended a stream at once
        // -- acceptance is asked of the `f64` (`verify`), so nothing failed
        // open -- and in a debug build panicked the connection's thread.
        let expires = match claim("exp") {
            Some(Value::Int(i)) => Some(((*i).max(0) as u64).saturating_mul(1000)),
            Some(Value::Float(f)) => Some((f.max(0.0) * 1000.0) as u64),
            _ => None,
        };
        let fielded = rules
            .iter()
            .any(|r| r.ops & READ != 0 && r.read_fields.is_some());
        Ok(Scope {
            // `""` is no one: taken for a subject, its Idempotency-Keys were
            // kept under the server token's own, whose answers it was then
            // replayed.
            subject: match claim("sub") {
                Some(Value::Text(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            },
            expires,
            rules,
            reaching,
            tenants,
            unbound: self.demands.unbound_tenants,
            lines: Arc::clone(&self.lines),
            fielded,
            runs: Default::default(),
            roles: (Arc::clone(&claims), Arc::clone(&self.role_claim)),
        })
    }

    fn verify(&self, token: &str, now: u64) -> std::result::Result<Claims, &'static str> {
        let keys = self.keys(now);
        let cached = self.verified[shard(token)]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(token)
            .cloned();
        let claims = match cached {
            Some(c) => c,
            None => self.check(token, &keys)?,
        };
        let seconds = |name: &str| {
            claims
                .iter()
                .find(|(k, _)| k == name)
                .and_then(|(_, v)| match v {
                    Value::Int(i) => Some(*i as f64),
                    Value::Float(f) => Some(*f),
                    _ => None,
                })
        };
        match seconds("exp") {
            Some(exp) if now as f64 >= exp => return Err(EXPIRED_WHY),
            // Summed past a `u64`, an age no token reaches refused every one.
            Some(exp)
                if (self.demands.max_age).is_some_and(|m| exp > now.saturating_add(m) as f64) =>
            {
                return Err("the token's exp is further ahead than this server takes")
            }
            None if self.demands.require_exp => {
                return Err("the token has no exp: one without would be good for ever")
            }
            _ => {}
        }
        if seconds("nbf").is_some_and(|nbf| (now as f64) < nbf) {
            return Err("the token is not valid yet");
        }
        Ok(claims)
    }

    /// The claims of a token one of `keys` signed.
    fn check(
        &self,
        token: &str,
        keys: &Arc<Vec<Jwk>>,
    ) -> std::result::Result<Claims, &'static str> {
        let mut parts = token.split('.');
        let (Some(head), Some(body), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("not a JSON Web Token");
        };
        let object = |part: &str| {
            let bytes = b64url_decode(part).ok_or("not a JSON Web Token")?;
            let text = std::str::from_utf8(&bytes).map_err(|_| "not a JSON Web Token")?;
            // Read as written: a list of numbers read the quick way is a
            // vector of `f32`s, and a team `123456789` in `team in
            // $jwt.teams` would have been 123456792 -- another team's. A
            // member given twice is refused, as a document's is.
            match fennec_core::json::parse_json(text) {
                Ok(Value::Object(members)) => Ok(members),
                _ => Err("not a JSON Web Token"),
            }
        };
        // The algorithm is the server's, never the token's: a token saying
        // `none` -- or anything else -- is refused rather than believed.
        let header = object(head)?;
        let field = |name: &str| match header.iter().find(|(k, _)| k == name) {
            Some((_, Value::Text(a))) => Some(a.as_str()),
            _ => None,
        };
        let alg = match field("alg") {
            Some(a @ ("HS256" | "RS256" | "ES256")) => a,
            _ => return Err("only HS256, RS256 and ES256 tokens are accepted"),
        };
        // RFC 7515 4.1.11: a token whose `crit` names an extension its
        // reader does not understand is refused, and this server
        // understands none -- so any `crit`, an empty list too, which the
        // RFC forbids. Read past, RFC 7797's `"b64": false` has the
        // signature cover another payload than the one this server reads.
        // Before the signature, as `alg` is: the refusal tells nothing of
        // the keys or the demands.
        if header.iter().any(|(k, _)| k == "crit") {
            return Err(CRIT_WHY);
        }
        let kid = field("kid");
        let signed = format!("{head}.{body}");
        let given = b64url_decode(sig).ok_or("not a JSON Web Token")?;
        let mut named = false;
        let good = keys
            .iter()
            .filter(|k| kid.is_none() || k.kid.as_deref() == kid)
            .inspect(|_| named = true)
            .any(|k| match (&k.kind, alg) {
                (KeyKind::Hmac(key), "HS256") => ct_eq(&given, &key.mac(&[signed.as_bytes()])),
                (KeyKind::Rsa(r), "RS256") => r.verify_sha256(signed.as_bytes(), &given),
                (KeyKind::Ec(e), "ES256") => e.verify_sha256(signed.as_bytes(), &given),
                _ => false,
            });
        if !good {
            return Err(if named {
                "the token's signature does not match"
            } else {
                "no key has the token's kid"
            });
        }
        let claims = Arc::new(Verified::new(object(body)?));
        // Asked once, before the token is kept, as its signature is: the
        // demands are fixed with the `Access`, unlike the time `exp` is
        // asked against. After the signature, so a token no key signed is
        // told nothing of what this server takes.
        self.demands.whom(&claims)?;
        numbered(&claims)?;
        #[cfg(test)]
        held::at(token);
        let mut kept = self.verified[shard(token)]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Kept only if `keys` are still the keys. A reload writes the new
        // keys and then empties every shard, so a token checked against
        // the old ones and kept after its shard was emptied outlived the
        // key it was signed with -- until its `exp`, its shard filling or
        // the next change of keys (a review kept 3-5 of a removed key's
        // tokens in 10 trials of 10). Under the shard's lock, keys still
        // current mean a reload has yet to empty this shard, and will.
        // `keys` holds the old list alive, so no new list shares its
        // address. This request is answered under the keys it was checked
        // against; the next one is held to the new keys.
        let current = self.keys.read().unwrap_or_else(|e| e.into_inner());
        if Arc::ptr_eq(keys, &current) {
            drop(current);
            if kept.len() >= KEPT {
                forget(&mut kept);
            }
            kept.insert(token.into(), claims.clone());
        }
        Ok(claims)
    }
}

/// Refuses `claims` whose `exp` or `nbf` is no number, as RFC 7519 has each:
/// as anything else -- a text, a `null` -- it was no such claim at all, and
/// the token was taken before the time its issuer named, or after.
fn numbered(claims: &[(String, Value)]) -> std::result::Result<(), &'static str> {
    for (name, why) in [
        ("exp", "the token's exp is not a number"),
        ("nbf", "the token's nbf is not a number"),
    ] {
        let held = claims.iter().find(|(k, _)| k == name);
        if held.is_some_and(|(_, v)| !matches!(v, Value::Int(_) | Value::Float(_))) {
            return Err(why);
        }
    }
    Ok(())
}

/// One line of a policy: `<collection|*> <grants> [where <filter>] [for
/// <role>]`, the grants `read`, `insert`, `update`, `delete` and `write`
/// joined by commas.
/// A `call` line, `transfer, refund call [for teller]`, line `at` of the
/// policy: its statements' names and its role; `None` for any other line. `call` stands alone --
/// beside another grant or a `where` it is refused, a grant being all or
/// nothing -- and `* call` is refused: a statement defined later would be
/// granted by a line no one reads again.
fn call_line(line: &str, at: usize) -> std::result::Result<Option<CallLine>, String> {
    grant_line(line, at, Grant::Call)
}

/// A `wake` line, `paid_ledger, count_likes wake [for customer]`, line `at`
/// of the policy: the statements bound to writes that a role's writes may
/// wake (`docs/design/named-statements.md`, *A binding's authority*), held
/// as a `call` line is ([`call_line`]): alone on its line, no filter, and
/// `* wake` refused, with or without a role, since a binding defined later
/// would run on a token's behalf by a line no one reads again.
fn wake_line(line: &str, at: usize) -> std::result::Result<Option<CallLine>, String> {
    grant_line(line, at, Grant::Wake)
}

/// What a line naming statements grants of them.
#[derive(Clone, Copy, PartialEq)]
enum Grant {
    Call,
    Wake,
}

/// A `call` or `wake` line, read as [`call_line`] says.
fn grant_line(line: &str, at: usize, word: Grant) -> std::result::Result<Option<CallLine>, String> {
    let (name, alone, filter, every) = match word {
        Grant::Call => (
            "call",
            "`call` stands alone on its line: a statement is called whole, never read or \
             written beside it",
            "`call` takes no filter: a statement's own `check` and `where`s say what it \
             allows; write `<statement>, ... call [for <role>]`",
            "`* call` grants no statement: one defined later would be granted by a line no \
             one reads again; name each",
        ),
        Grant::Wake => (
            "wake",
            "`wake` stands alone on its line: it grants the writes a token may cause, never \
             what it reads or writes itself",
            "`wake` takes no filter: a bound statement's own `where` and guards say what it \
             does; write `<statement>, ... wake [for <role>]`",
            "`* wake` grants no statement: one bound later would run on a token's behalf by \
             a line no one reads again; name each",
        ),
    };
    let mut names = Vec::new();
    let mut rest = line;
    loop {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ',')
            .unwrap_or(rest.len());
        names.push(&rest[..end]);
        rest = rest[end..].trim_start();
        match rest.strip_prefix(',') {
            Some(r) => rest = r.trim_start(),
            None => break,
        }
    }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (grant, rest) = rest.split_at(end);
    if grant != name {
        if grant.split(',').any(|g| g.trim() == name) {
            return Err(alone.into());
        }
        return Ok(None);
    }
    let (rest, role) = role_of(rest)?;
    if !rest.trim().is_empty() {
        return Err(filter.into());
    }
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        if n == "*" {
            return Err(every.into());
        }
        if !fennec_core::named::valid_name(n) {
            return Err(fennec_core::named::name_refused(n));
        }
        out.push(n.to_string());
    }
    Ok(Some(CallLine {
        line: at,
        names: out,
        role,
    }))
}

/// Refuses, in the place of the one collection a line names, anything but a
/// name's letters, digits, `_` and `-`, or `*` alone: a list, a pattern, a
/// table's schema before it, a quoted name. `ledger,docs append-only` and
/// `ledger* append-only` were each a collection of that name, which held
/// nothing, and the ledger was written over. A collection made with another
/// character in quotes is `*`'s alone to reach.
fn one_collection(name: &str) -> std::result::Result<(), String> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if name == "*" || (name.starts_with(word) && name.chars().all(|c| word(c) || c == '-')) {
        return Ok(());
    }
    // What the line may have meant, where it holds one name and what is
    // written around one.
    let bare = name.trim_matches(|c: char| !word(c));
    let meant = match bare.is_empty() || bare.chars().any(|c| !(word(c) || c == '-')) {
        true => String::new(),
        false if name.contains('*') => ", and a line takes no pattern".into(),
        false => format!(": write `{bare}`"),
    };
    Err(format!(
        "one collection a line, or `*` for every one: `{name}` is no collection's name{meant}"
    ))
}

fn rule(line: &str, at: usize) -> std::result::Result<Rule, String> {
    let (collection, rest) = line
        .split_once(char::is_whitespace)
        .ok_or("no access given")?;
    one_collection(collection)?;
    let rest = rest.trim_start();
    // The grants end at the first space outside a field list:
    // `read,update(balance, held)`.
    let mut depth = 0i32;
    let end = rest
        .find(|c: char| {
            depth += (c == '(') as i32 - (c == ')') as i32;
            c.is_whitespace() && depth == 0
        })
        .unwrap_or(rest.len());
    let (grants, mut rest) = rest.split_at(end);
    let (mut ops, mut named) = (0, 0);
    // `update(a, b)`: the fields an update may change, `None` for every one;
    // `read(a, b)` the fields a read shows.
    let mut fields: Option<Vec<String>> = None;
    let mut read_fields: Option<Vec<String>> = None;
    // The grant of each that names no field, and the one that names some.
    let (mut every_read, mut some_read) = (None, None);
    let (mut every_field, mut some_field) = (None, None);
    for g in split_grants(grants)? {
        match g {
            "read" => {
                ops |= READ;
                every_read = Some(g);
            }
            "write" => {
                ops |= WRITES;
                every_field = Some(g);
            }
            "insert" => named |= INSERT,
            "update" => {
                named |= UPDATE;
                every_field = Some(g);
            }
            "delete" => named |= DELETE,
            "expired" => ops |= EXPIRED,
            g if g.starts_with("update(") && g.ends_with(')') => {
                named |= UPDATE;
                some_field = Some(g);
                let list = fields.get_or_insert_with(Vec::new);
                field_list(g, "update(".len(), list)?;
                if list.iter().any(|f| f == "id") {
                    return Err("`update(id)`: no write changes a document's id".into());
                }
            }
            // `id` may be named, and is shown whether or not it is: a row
            // is told apart by it, and every write and deletion names it.
            g if g.starts_with("read(") && g.ends_with(')') => {
                ops |= READ;
                some_read = Some(g);
                field_list(g, "read(".len(), read_fields.get_or_insert_with(Vec::new))?;
            }
            other => {
                return Err(format!(
                    "`{other}` is none of read, read(<fields>), insert, update, \
                     update(<fields>), delete, write and expired"
                ))
            }
        }
    }
    ops |= named;
    // The list was let go of, and the field it withheld shown or changed:
    // which was meant is not for the server to guess. Two rules, a line
    // each, widen each other as any two do.
    for (every, some, does) in [
        (every_read, some_read, "shows"),
        (every_field, some_field, "changes"),
    ] {
        if let (Some(every), Some(some)) = (every, some) {
            return Err(format!(
                "`{every}` {does} every field and `{some}` some: write one of them"
            ));
        }
    }
    let role;
    (rest, role) = role_of(rest)?;
    let rest = rest.trim();
    let mut claims = Vec::new();
    let mut reads = Vec::new();
    let text = rest.strip_prefix("where").map(|t| Arc::from(t.trim()));
    let filter = if rest.is_empty() {
        None
    } else {
        let text = rest
            .strip_prefix("where")
            .ok_or_else(|| format!("expected `where <filter>`, got `{rest}`"))?;
        // A parameter the policy writes itself stands for whichever claim
        // the rewrite below numbers so: `d = $3` after three claims was
        // taken as the third, and after fewer bound nothing, panicking every
        // request under the rule. Refused wherever it stands, a string's
        // text among them, rather than told apart from one by a second
        // reading of the lexer's.
        if let Some(at) = text
            .as_bytes()
            .windows(2)
            .position(|w| w[0] == b'$' && w[1].is_ascii_digit())
        {
            let n: String = text[at + 1..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            return Err(format!(
                "`${n}`: a policy names its parameters by claim, `$jwt.<claim>`, and \
                 numbers none of its own"
            ));
        }
        // A claim in quotes is a text and no claim: `owner = '$jwt.sub'`, a
        // template's habit, compared every caller's rows with the text the
        // rewrite below left there, one owner they all shared.
        let quoted = |at: usize| !unquoted(text).any(|(i, _)| i == at);
        if let Some((at, _)) = text.match_indices("$jwt.").find(|(at, _)| quoted(*at)) {
            let name: String = text[at + 5..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            return Err(format!(
                "`$jwt.{name}` stands inside a text: write the claim bare, as in \
                 `owner = $jwt.sub`"
            ));
        }
        // `$jwt.sub` becomes parameter $1, the next claim $2, ...
        let mut out = String::new();
        let mut s = text;
        while let Some(at) = s.find("$jwt.") {
            out.push_str(&s[..at]);
            let (name, len) = claim_name(&s[at + 5..])?;
            let k = match claims.iter().position(|c| *c == name) {
                Some(k) => k,
                None => {
                    claims.push(name.clone());
                    claims.len() - 1
                }
            };
            // `in $jwt.rooms` is `in [$jwt.rooms]`, whose list claim
            // [`bind_held`] spreads: FennecQL's `in` takes a list, and a
            // parameter binds one value.
            let is_in = out.trim_end().strip_suffix("in").is_some_and(|b| {
                b.is_empty() || b.ends_with(|c: char| c.is_whitespace() || c == '(')
            });
            if is_in {
                out.push_str(&format!("[${}]", k + 1));
            } else {
                out.push_str(&format!("${}", k + 1));
            }
            s = &s[at + 5 + len..];
        }
        out.push_str(s);
        // A refusal names the claim as the policy wrote it, in its quotes
        // where a name bare is none, not the parameter the rewrite made of
        // it; the last first, `$12` before `$1`.
        let refused = |e: Error| {
            let mut why = format!("the filter: {e}");
            for (k, name) in claims.iter().enumerate().rev() {
                let bare = name.chars().all(|c| c.is_alphanumeric() || c == '_');
                let claim = match bare {
                    true => format!("$jwt.{name}"),
                    false => format!("$jwt.\"{name}\""),
                };
                why = why.replace(&format!("${}", k + 1), &claim);
            }
            why
        };
        // Its lists of numbers as written, as a statement over a point, a
        // list or a json field has them (`fennec_ql::parse_for`): read into
        // a vector's `f32`s, `distance(loc, [13, 38]) <= 1000` started, and
        // every request held to it was refused. Its parameters are claims,
        // `$jwt.role = "admin"` a text's in an inner `select` too.
        let text = format!("get _ where {out}");
        let stmt = fennec_ql::parse_claims(&text).map_err(refused)?;
        let Some(Statement::Select(mut sel)) = stmt.into_iter().next() else {
            unreachable!("a get parses as a select")
        };
        // A rule is its `where`. A clause after it -- `limit`, `order`,
        // `match`, a list, `group ... having` -- parsed and was dropped, so
        // `posts read where a = 1 match body "x"` granted every row of `a =
        // 1`, and an inner `get` in a `having` there read a collection no
        // check here saw, `_users` among them.
        let filter = sel.filter.take();
        if sel
            != (Select {
                collection: "_".into(),
                ..Select::default()
            })
        {
            return Err(
                "a rule's filter is its `where` alone: nothing follows it but \
                        `for <role>`"
                    .into(),
            );
        }
        sel.filter = filter;
        if let Some(f) = &mut sel.filter {
            any_as_in(f);
            claims_held(f, true, &claims)?;
        }
        // An inner `get` reads another collection, as the token's own `get`
        // would, and is answered before each statement under its lock
        // ([`Scope::bound`]): a document being written is tested on its
        // own (`admits`), where no query runs.
        if let Some(f) = &sel.filter {
            inner_gets(f, true, &mut reads)?;
        }
        // Tested against a document on its own as well, where nothing
        // answers it; what a token may reap is the `expired` grant's.
        if sel.filter.as_ref().is_some_and(Expr::asks_expired) {
            return Err("a rule's filter takes no `expired()`: grant `expired`".into());
        }
        sel.filter
    };
    // A transition says what an update may make of a row; a read, an
    // insert or a delete has no row after, or none before, for its `new.`
    // to read. Granting one beside it would hold that grant to a filter
    // it cannot answer.
    let transition = filter.as_ref().is_some_and(names_new);
    if transition && ops != UPDATE {
        let why = "a rule naming `new.` judges an update -- the row before it and the row \
                   it leaves -- and grants `update` alone";
        return Err(why.into());
    }
    let before = match (transition, &filter) {
        (true, Some(f)) => relaxed(f.clone(), &|name| name.starts_with(NEW)),
        _ => None,
    };
    let held = |f: Expr, pass: bool| Arc::new(hold_written(f, pass));
    let before = before.map(|f| held(f, true));
    let held = [true, false].map(|pass| filter.clone().map(|f| held(f, pass)));
    let mut alone = vec![false; claims.len()];
    if let Some(f) = &filter {
        read_alone(f, &mut alone);
    }
    Ok(Rule {
        line: at,
        collection: (collection != "*").then(|| collection.into()),
        ops,
        named,
        fields: fields.map(Into::into),
        read_fields: read_fields.map(Into::into),
        filter,
        held,
        before,
        transition,
        text,
        claims,
        lists: alone.iter().map(|a| !a).collect(),
        role,
        reads,
    })
}

/// Refuses what a claim's kind cannot be held through ([`kind_held`]): a
/// claim inside a call or an arithmetic -- `lower($jwt.c)`, `coalesce($jwt.c,
/// 0)`, `least(level, $jwt.c)`, `$jwt.c + 1` -- whose result has a kind the
/// rule cannot know until it runs, and which given a claim of another kind
/// admitted every row (`least(level, "top")` is the level, every number
/// ranking below every text), and an ordered comparison with a claim used
/// as a value (`(level <= $jwt.c) = false`, a `case`'s condition), whose
/// guard holds only where it is a condition, standing under `and`, `or` and
/// `not` alone. `cond`: `e` is a condition. `claims` names them.
fn claims_held(e: &Expr, cond: bool, claims: &[String]) -> std::result::Result<(), String> {
    // The claim named by the last parameter `e` reads, for the refusal's words.
    let named = |e: &Expr| {
        let k = e.max_param().wrapping_sub(1);
        claims.get(k).map_or("<claim>", String::as_str).to_string()
    };
    let operand = |x: &Expr| match x {
        Expr::Param(_) => Ok(()),
        x => claims_held(x, false, claims),
    };
    match e {
        Expr::Param(_) | Expr::Field(_) | Expr::Lit(_) => Ok(()),
        Expr::And(a, b) | Expr::Or(a, b) => {
            claims_held(a, cond, claims)?;
            claims_held(b, cond, claims)
        }
        Expr::Not(a) => claims_held(a, cond, claims),
        Expr::Cmp(op, a, b) => {
            let ordered = !matches!(op, CmpOp::Eq | CmpOp::Ne);
            let claim = matches!(**a, Expr::Param(_)) || matches!(**b, Expr::Param(_));
            if ordered && claim && !cond {
                return Err(format!(
                    "`$jwt.{}` is compared in order inside a value: an ordered comparison \
                     with a claim is held to the claim's kind as a condition -- standing \
                     under `and`, `or` and `not` -- not as a value another expression reads",
                    named(e)
                ));
            }
            operand(a)?;
            operand(b)
        }
        // SQL's `like` and `ilike` (and `not like`, a `not` over one) are
        // calls in the tree, but a claim as the pattern or the escape is
        // compared in no order: a text matches it or not, and a claim of
        // another kind is a type error, which refuses the read. Refused, a
        // policy matching a home directory (`path like $jwt.home`) no
        // longer started, naming a call it never wrote.
        Expr::Call(name, args)
            if matches!(name.as_str(), "like" | "ilike")
                && args.len() > 1
                && args[0].max_param() == 0 =>
        {
            claims_held(&args[0], false, claims)?;
            args[1..].iter().try_for_each(operand)
        }
        Expr::Call(name, args) if args.iter().any(|a| a.max_param() > 0) => {
            let a = args
                .iter()
                .find(|a| a.max_param() > 0)
                .expect("one holds a claim");
            Err(format!(
                "`$jwt.{}` inside `{name}(...)`: a claim is compared as the token holds it, \
                 and a call over it could hand the rule a value of any kind -- mint the claim \
                 as the rule compares it",
                named(a)
            ))
        }
        Expr::Arith(_, a, b) if e.max_param() > 0 => {
            let a = if a.max_param() > 0 { a } else { b };
            Err(format!(
                "`$jwt.{}` in arithmetic: a claim is compared as the token holds it, and a \
                 sum over it could hand the rule a value of any kind -- mint the claim as the \
                 rule compares it",
                named(a)
            ))
        }
        Expr::Call(_, args) => args.iter().try_for_each(|a| claims_held(a, false, claims)),
        Expr::Arith(_, a, b) | Expr::Like(a, b) | Expr::Has(a, b) => {
            operand(a)?;
            operand(b)
        }
        // None in a rule, which holds what a parser made: the engine says
        // how texts compare over a copy, as it runs one ([`over`]).
        Expr::By(a, _) => claims_held(a, cond, claims),
        Expr::IsNull(a) => operand(a),
        Expr::In(x, items) => {
            operand(x)?;
            items.iter().try_for_each(operand)
        }
        // None here: [`rule`] reads `= any($jwt.c)` as the `in [$k]` that
        // `in $jwt.c` is ([`any_as_in`]). Refused should one come, its list
        // unchecked else.
        Expr::InParam(..) => Err("a rule's list claim goes after `in`: `x in $jwt.c`".into()),
        Expr::InSelect(x, sel) => {
            operand(x)?;
            match &sel.filter {
                Some(f) => claims_held(f, true, claims),
                None => Ok(()),
            }
        }
    }
}

/// SQL's `x = any($jwt.c)`, which the parser reads as `x in $k`
/// ([`Expr::InParam`]), made the `in [$k]` that `in $jwt.c` is written as
/// ([`rule`]), and `x <> all($jwt.c)` the `not` of it: one rule however it
/// is spelled, its claim a list spread into the `in`'s
/// ([`bind_held`]) and held by every check `in $jwt.c` is -- `claims_held`,
/// `kind_held`, `usable`, [`MAX_CLAIM_VALUES`] -- where the parser's own
/// node had none of them. An inner `get`'s filter is a rule's too.
fn any_as_in(e: &mut Expr) {
    if let Expr::InParam(x, k) = e {
        let k = *k;
        let x = std::mem::replace(x, Box::new(Expr::Lit(Value::Null)));
        *e = Expr::In(x, vec![Expr::Param(k)]);
    }
    if let Expr::InSelect(_, sel) = e {
        if let Some(f) = &mut sel.filter {
            any_as_in(f);
        }
    }
    e.each_child_mut(&mut any_as_in);
}

/// Marks in `alone` each claim `e` reads as one value somewhere: anywhere
/// but an `in`'s list, which [`bind_held`] spreads a list claim into, and the
/// list `has` looks in -- inner `get`s' filters, where a rule's claims
/// also go, among them.
fn read_alone(e: &Expr, alone: &mut [bool]) {
    match e {
        Expr::Param(k) => alone[*k] = true,
        Expr::In(x, items) => {
            read_alone(x, alone);
            for i in items.iter().filter(|i| !matches!(i, Expr::Param(_))) {
                read_alone(i, alone);
            }
        }
        Expr::Has(x, y) => {
            if !matches!(**x, Expr::Param(_)) {
                read_alone(x, alone);
            }
            read_alone(y, alone);
        }
        Expr::InSelect(x, sel) => {
            read_alone(x, alone);
            if let Some(f) = &sel.filter {
                read_alone(f, alone);
            }
        }
        e => e.each_child(&mut |c| read_alone(c, alone)),
    }
}

/// Whether a claim's value is one a rule can be held to where it reads it
/// (`list`: only ever as a list, [`Rule::lists`]): a text that is not
/// empty, a finite number or a bool, or there a list of those. Anything
/// else is taken for a claim the token lacks, and the rule naming it does
/// not apply. Bound as it came, `"sub": null` made `owner = $jwt.sub` the
/// filter `owner = null`, which every row whose owner is null or missing
/// matches -- every row written before `alter collection notes add field
/// owner text` -- and an app minting `null` for an anonymous user handed
/// each of them those rows, to read, `set` and `del`; `""` read the rows an
/// app stored with no owner as `""`, and a `null` in a list claim the rows
/// `room in [...]` found with no room. An object compares with nothing a
/// filter holds a field to, nor a list where one value is read: neither
/// names anyone, so neither is let stand for someone.
fn usable(v: &Value, list: bool) -> bool {
    match v {
        Value::Text(t) => !t.is_empty(),
        Value::Int(_) | Value::Bool(_) => true,
        Value::Float(f) => f.is_finite(),
        Value::List(items) => list && items.iter().all(|i| usable(i, false)),
        _ => false,
    }
}

/// The claim `$jwt.` names at the start of `rest`, and the bytes it takes
/// there: letters, digits and `_` as they stand (`$jwt.sub`), or any other
/// name in double quotes -- `$jwt."cognito:groups"`, `$jwt."https://example.com/roles"`
/// -- where a `.`, a `:` or a `/` is part of the name, never a path.
///
/// A top-level claim alone. A path into a nested object
/// (`$jwt.app_metadata.role`) is refused rather than read: providers keep
/// what a user may edit of themselves in such objects (Supabase's and
/// Auth0's `user_metadata`) beside what only the app may (`app_metadata`),
/// a word apart in a rule, and one reading the wrong object lets a user
/// grant themselves its rows. A claim at the top is one the provider was told to
/// sign there.
fn claim_name(rest: &str) -> std::result::Result<(String, usize), String> {
    let (name, len) = match rest.strip_prefix('"') {
        Some(quoted) => {
            let close = quoted
                .find('"')
                .ok_or("`$jwt.\"` is not closed: a quoted claim is `$jwt.\"<name>\"`")?;
            let name = &quoted[..close];
            // A token's member names are read unescaped; one holding `"`
            // or `\` is no provider's, and a policy that could write one
            // would be read two ways.
            if name.contains('\\') {
                return Err(format!(
                    "`$jwt.\"{name}\"`: a quoted claim name is taken as written, with no `\\`"
                ));
            }
            (name.to_string(), close + 2)
        }
        None => {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let len = name.len();
            // `$jwt.x-hasura-user-id` read as the claim `x` minus the field
            // `hasura`... and parsed: the rule held a subtraction no one
            // wrote. A provider's names hold `-` and `:`; quoted, they are
            // the name.
            if rest[len..].starts_with(['-', ':']) {
                let written: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':'))
                    .collect();
                return Err(format!(
                    "`$jwt.{written}`: a claim named with `-` or `:` is read whole only quoted -- \
                     quote it: `$jwt.\"{written}\"` (an operator after a claim is spaced: \
                     `$jwt.{name} - 1`)"
                ));
            }
            (name, len)
        }
    };
    if name.is_empty() {
        let why = "`$jwt.` names no claim: `$jwt.sub`, or `$jwt.\"cognito:groups\"` for a name \
                   of other characters";
        return Err(why.into());
    }
    let path = rest[len..]
        .strip_prefix('.')
        .is_some_and(|p| p.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '"'));
    if path {
        let written: String = rest
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, ')' | ',' | ']'))
            .collect();
        return Err(format!(
            "`$jwt.{written}`: a policy reads a token's top-level claims alone -- a nested \
             object is where a provider keeps what a user may edit of themselves, and a path \
             into it would let one grant themselves rows; have the provider sign the claim at \
             the top of the token"
        ));
    }
    Ok((name, len))
}

/// A policy line up to its comment: the first `#` outside double or single
/// quotes. Cut at the first `#` anywhere, `$jwt."https://example.com/#user"` lost
/// the rest of its line and its rule failed to parse, as did a filter's
/// `'#general'`; a quoted role (`for "Team #1"`) is read whole too. A `#>`
/// or a `#-` past a line's first word is PostgreSQL's operator
/// (`lexer::json_operator`), left for the filter's parser to refuse: cut
/// there, `notes read where meta #>> '{owner}' = $jwt.sub` granted every row
/// with a `meta`. So is a `#` that is its XOR in a filter
/// (`lexer::xor_operator`), where `where flags # 4 = 0` granted every row with
/// a flag; past the rule's `for <role>` nothing is the filter's.
fn uncommented(line: &str) -> &str {
    use fennec_ql::lexer::{json_operator, xor_operator};
    let begins = |at: usize| {
        let (before, rest) = line.split_at(at);
        let filter = || {
            before.split_whitespace().any(|w| w == "where")
                && matches!(role_of(before), Ok((_, None)))
        };
        let operator = json_operator(rest) || xor_operator(line, at) && filter();
        !operator || before.trim().is_empty()
    };
    match unquoted(line).find(|(at, c)| *c == '#' && begins(*at)) {
        Some((at, _)) => &line[..at],
        None => line,
    }
}

/// The characters of `text` outside double and single quotes, each with its
/// place.
fn unquoted(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut quote = None;
    let mut escaped = false;
    text.char_indices().filter(move |(_, c)| {
        match quote {
            // FennecQL's texts escape with `\`; a quoted claim name or role
            // holds none, and is refused where it does.
            Some(_) if std::mem::take(&mut escaped) => {}
            Some(_) if *c == '\\' => escaped = true,
            Some(q) if *c == q => quote = None,
            Some(_) => {}
            None if *c == '"' || *c == '\'' => quote = Some(*c),
            None => return true,
        }
        false
    })
}

/// A rule's `for <role>` and the rule before it: the last word `for`
/// standing alone, then the role -- a word, or any name in double quotes
/// (`for "Account Admin"`), which a provider's group names need. Found by
/// words, never by letters: cut at the last `for` in the line,
/// `for platform-admins` lost its role's own letters and
/// `for information-security` was refused at startup.
fn role_of(rest: &str) -> std::result::Result<(&str, Option<String>), String> {
    let t = rest.trim_end();
    // A filter may end in a quoted text as well: the quotes are a role only
    // where the word before them is `for`.
    let quoted = t
        .strip_suffix('"')
        .and_then(|s| s.rfind('"').map(|open| (&s[..open], &s[open + 1..], true)));
    let Some((before, role, quoted)) = quoted.or_else(|| {
        t.rsplit_once(char::is_whitespace)
            .map(|(b, r)| (b, r, false))
    }) else {
        return Ok((rest, None));
    };
    let Some(head) = before.trim_end().strip_suffix("for") else {
        return Ok((rest, None));
    };
    if !(head.is_empty() || head.ends_with(char::is_whitespace)) {
        return Ok((rest, None));
    }
    if quoted && (role.is_empty() || role.contains('\\')) {
        return Err(format!(
            "`for \"{role}\"` names no role: a quoted role is a name, taken as written"
        ));
    }
    // `for admin,editor` was the one role of that name, which no token
    // holds: the line granted nobody anything, and said nothing.
    if !quoted && (role == "*" || role.contains([',', ';', '|', '\'', '"', '`'])) {
        return Err(format!(
            "one role a line: `for {role}` -- write a line for each, a name holding such a \
             character in double quotes, or no `for` for every token"
        ));
    }
    Ok((head, Some(role.to_string())))
}

/// The collections the inner `get`s of a rule's filter read, at any depth,
/// each held to what an inner `get` is held to (`check_subquery`). A claim
/// goes in an inner `get`'s `where` alone, which [`bind_held`] binds: in a
/// `limit` or a `near` it would make every token's list another statement.
/// `new.` there would read the inner collection's own field of that name,
/// not the row a write leaves, and `expired()` its rows past their time,
/// which are the `expired` grant's: both refused. So is a ranking
/// ([`ranking`]): a page of the best rows, never the set the filter holds.
/// An inner `get` stands as a condition -- under `and`, `or` and `not`
/// alone from the top of its filter (`cond`) -- and inside another in its
/// `where` alone ([`holds_get`]), the one place a list is answered from.
fn inner_gets(e: &Expr, cond: bool, out: &mut Vec<String>) -> std::result::Result<(), String> {
    if let Expr::InSelect(_, sel) = e {
        // [`bind_held`] and [`hold`] bind an inner `get`'s rules -- the read
        // rules of what it reads, an ordered comparison with a claim among
        // them -- for the `not`s it stands under, and a list under none as
        // an allow list's: under `bans read where sev >= $jwt.min`, a ban
        // of `"high"` is held out of an allow list and kept in a deny list.
        // Spelled `(room in (get bans ...)) = false`, a deny list stood
        // under no `not`, its list held that ban out, and the token read
        // the room's messages, which `not (room in (get bans ...))` holds
        // out. Inside a value -- `= false`, `!= true`, `case`, `coalesce`,
        // a comparison with a field -- there is no `not` to count, so one
        // is refused where the policy is read.
        if !cond {
            return Err(format!(
                "a rule's `in (get {} ...)` stands inside a value: an inner `get` stands under \
                 `and`, `or` and `not` alone, whose `not`s say how the rules of what it reads \
                 are bound -- write a deny list `not (... in (get ...))`",
                sel.collection
            ));
        }
        sel.check_subquery()
            .map_err(|e| format!("the filter: {e}"))?;
        // With no `limit`, a ranking answers its best `MAX_MATCH_ROWS` or
        // `MAX_NEAR_ROWS`, and a list cut there holds out less than its
        // filter names: under `not (room in (get bans select room where user
        // = $jwt.sub match reason "spam"))`, 10 001 bans were the top
        // 10 000, and the token read the room of the one ranked last.
        // Refused where the policy is read, a server holding such a rule
        // stops at its start, not at the 10 001st row.
        if let Some(clause) = ranking(sel) {
            return Err(format!(
                "a rule's `in (get {} ...)` ranks its rows by {clause}: a ranking is a page of \
                 its best rows, not every row its filter holds, and a list cut there holds out \
                 less than it names where the rule negates it -- `match` beside an `order` or \
                 an aggregate is a filter, every row it scores above zero",
                sel.collection
            ));
        }
        let mut rest = (**sel).clone();
        let filter = rest.filter.take();
        if rest.max_param() > 0 {
            return Err("a rule's inner `get` takes `$jwt.<claim>` in its `where` alone".into());
        }
        if holds_get(&rest) {
            return Err(format!(
                "a rule's `in (get {} ...)` holds an inner `get` outside its `where`: a list is \
                 answered from a `where` alone, before the statement runs",
                sel.collection
            ));
        }
        if let Some(f) = &filter {
            if f.asks_expired() {
                return Err("a rule's filter takes no `expired()`: grant `expired`".into());
            }
            if names_new(f) {
                return Err(format!(
                    "a rule's inner `get` reads `{}` as it stands: `new.` is the row a write \
                     leaves, outside it",
                    sel.collection
                ));
            }
            inner_gets(f, true, out)?;
        }
        if !out.contains(&sel.collection) {
            out.push(sel.collection.clone());
        }
    }
    // An `and`, an `or` and a `not` stand where they are; anything else --
    // a comparison, an `in`'s list or left side, `is null`, arithmetic, a
    // call, `case` -- reads its operands as values.
    let cond = cond && matches!(e, Expr::And(..) | Expr::Or(..) | Expr::Not(_));
    let mut r = Ok(());
    e.each_child(&mut |c| {
        if r.is_ok() {
            r = inner_gets(c, cond, out);
        }
    });
    r
}

/// Whether an `in (get ...)` stands in `sel` outside its `where` -- an
/// item of its list, a group key, `having`, an `order` key, a ranking's
/// text or vector, a mark's argument. The engine answers one in a `where`
/// alone, before the query runs, and refuses one it meets row by row
/// (`eval`); a rule's list is answered ([`answer`]) and held to the
/// token's rules ([`hold`]) from its `where` alone too. Let through, a
/// list whose `having` read another collection failed every statement of
/// its token (400), and what it read was out of the checks at startup, the
/// ring's and the server's own collections'.
///
/// Taken apart as fennec-core's `Select::each_tree` takes it, with no
/// `..`: a field the select gains does not compile here until it is asked
/// or named `_`, and an inner `get` in it is not let through unread.
fn holds_get(sel: &Select) -> bool {
    let Select {
        aggregate,
        computed,
        group,
        having,
        order,
        near,
        matcher,
        rerank,
        marks,
        // The one place a list is answered from, taken out by the caller
        // and read by [`inner_gets`].
        filter: _,
        // A disjunctive facet's filter is terms of the `where`.
        facets: _,
        // Refused before this is asked (`check_subquery`).
        lookup: _,
        // Names, counts and flags: no expression.
        collection: _,
        project: _,
        limit: _,
        offset: _,
        count: _,
        fuse: _,
        require: _,
        flat: _,
        pairs: _,
    } = sel;
    let items = (aggregate.iter().chain(computed)).map(|Column { expr, name: _ }| expr);
    let sorts = order.iter().filter_map(
        |Sort {
             expr,
             field: _,
             asc: _,
             collate: _,
         }| expr.as_ref(),
    );
    let ranks = near.iter().map(
        |Near {
             vector,
             field: _,
             ef: _,
             exact: _,
             metric: _,
         }| vector,
    );
    let ranks = ranks.chain(matcher.iter().map(
        |Match {
             query,
             field: _,
             within: _,
             fuzzy: _,
             prefix: _,
         }| query,
    ));
    let ranks = ranks.chain(rerank.iter().map(
        |Rerank {
             vector,
             field: _,
             candidates: _,
         }| vector,
    ));
    let marks = marks.iter().flat_map(
        |Mark {
             args,
             field: _,
             snippet: _,
         }| args,
    );
    (items.chain(group).chain(having))
        .chain(sorts)
        .chain(ranks)
        .chain(marks)
        .any(Expr::has_subquery)
}

/// The clause by which `sel` ranks its rows -- its answer a page of the
/// best of them, at most a ranking's ceiling, rather than every row its
/// filter holds -- or `None`: `fuse`, `rerank`, `near`, and `match` but
/// beside `order` or an aggregate (`Select::match_ranks`), loose or not.
fn ranking(sel: &Select) -> Option<&'static str> {
    if sel.fuse.is_some() {
        Some("`fuse`")
    } else if sel.rerank.is_some() {
        Some("`rerank`")
    } else if sel.near.is_some() {
        Some("`near`")
    } else if sel.match_ranks() {
        Some("`match`")
    } else {
        None
    }
}

/// The first ring of rules reading each other's collections through their
/// inner `get`s -- `positions` reading `orders`, whose rules read
/// `positions` -- at any depth and whatever their roles: a rule's inner
/// `get` is held to the token's rules on the collection it reads, which are
/// answered first, and around a ring none of them can be. A rule on `*`
/// that reads a collection is one by itself, being a rule of that
/// collection too.
fn ring(rules: &[Rule]) -> Option<String> {
    // The collections the rules of `c` read, each with its rule's line:
    // `c`'s own rules' and `*`'s.
    let reads = |c: &str| -> Vec<(&str, usize)> {
        rules
            .iter()
            .filter(|r| r.covers(c))
            .flat_map(|r| r.reads.iter().map(move |d| (d.as_str(), r.line)))
            .collect()
    };
    // Depth first from each collection, the path kept: one met again on it
    // closes a ring.
    fn walk<'a>(
        reads: &dyn Fn(&str) -> Vec<(&'a str, usize)>,
        path: &mut Vec<(&'a str, usize)>,
        done: &mut Vec<&'a str>,
    ) -> Option<Vec<(&'a str, usize)>> {
        let at = path.last()?.0;
        for (next, n) in reads(at) {
            if let Some(k) = path.iter().position(|(c, _)| *c == next) {
                let mut ring = path[k..].to_vec();
                ring.push((next, n));
                return Some(ring);
            }
            if done.contains(&next) {
                continue;
            }
            path.push((next, n));
            if let Some(ring) = walk(reads, path, done) {
                return Some(ring);
            }
            path.pop();
            done.push(next);
        }
        None
    }
    let mut done = Vec::new();
    let starts = rules.iter().flat_map(Rule::names);
    for start in starts {
        let Some(ring) = walk(&reads, &mut vec![(start, 0)], &mut done) else {
            continue;
        };
        let mut used: Vec<usize> = ring[1..].iter().map(|(_, n)| *n).collect();
        used.sort_unstable();
        used.dedup();
        let used: Vec<String> = used.iter().map(usize::to_string).collect();
        let names: Vec<String> = ring.iter().map(|(c, _)| format!("`{c}`")).collect();
        return Some(format!(
            "policy line{} {}: these rules read each other's collections, {}: a rule's inner \
             `get` is held to the token's rules on what it reads, answered first, and around a \
             ring none can be",
            if used.len() > 1 { "s" } else { "" },
            used.join(", "),
            names.join(" -> ")
        ));
    }
    None
}

/// What a rule's filter names the row as a write leaves it by: `new.`, as
/// an upsert's `else set` names the document put.
const NEW: &str = "new.";

/// Whether `e` reads the row after (`new.<field>`).
fn names_new(e: &Expr) -> bool {
    reads(e, &|name| name.starts_with(NEW))
}

/// Whether `e` reads a field `which` names, outside an inner `get` (a
/// rule holds none). A walk of its own rather than `referenced_fields`,
/// which copies every name it meets: it is asked of the read rules of
/// every `set ... returning` a token sends.
fn reads(e: &Expr, which: &dyn Fn(&str) -> bool) -> bool {
    if let Expr::Field(f) = e {
        return which(f);
    }
    let mut any = false;
    e.each_child(&mut |c| any = any || reads(c, which));
    any
}

/// `e` as a row that cannot answer every term of it answers it: each term
/// reading a field `unseen` names -- a transition's `new.status`, a field a
/// `set` is about to write -- taken as whatever lets the row through where
/// the term stands, true under an even number of `not`s and false under an
/// odd one, and the `and`s and `or`s it decides worked out. What is left
/// admits every row `e` admits, whatever those terms come to, so it picks
/// rows without leaving one out; the terms are asked once they can be, of
/// each row as it is written. `None` where nothing is left to ask. Taken
/// by value: a filter reading none of them is handed back as it came.
fn relaxed(e: Expr, unseen: &dyn Fn(&str) -> bool) -> Option<Expr> {
    if !reads(&e, unseen) {
        return Some(e);
    }
    match loosened(e, true, unseen) {
        Expr::Lit(Value::Bool(true)) => None,
        e => Some(e),
    }
}

fn loosened(e: Expr, pass: bool, unseen: &dyn Fn(&str) -> bool) -> Expr {
    let known = |e: &Expr| match e {
        Expr::Lit(Value::Bool(b)) => Some(*b),
        _ => None,
    };
    let is = |b: bool| Expr::Lit(Value::Bool(b));
    match e {
        Expr::And(a, b) => {
            let (a, b) = (loosened(*a, pass, unseen), loosened(*b, pass, unseen));
            match (known(&a), known(&b)) {
                (Some(false), _) | (_, Some(false)) => is(false),
                (Some(true), _) => b,
                (_, Some(true)) => a,
                _ => Expr::And(Box::new(a), Box::new(b)),
            }
        }
        Expr::Or(a, b) => {
            let (a, b) = (loosened(*a, pass, unseen), loosened(*b, pass, unseen));
            match (known(&a), known(&b)) {
                (Some(true), _) | (_, Some(true)) => is(true),
                (Some(false), _) => b,
                (_, Some(false)) => a,
                _ => Expr::Or(Box::new(a), Box::new(b)),
            }
        }
        Expr::Not(a) => {
            let a = loosened(*a, !pass, unseen);
            match known(&a) {
                Some(b) => is(!b),
                None => Expr::Not(Box::new(a)),
            }
        }
        e if reads(&e, unseen) => is(pass),
        e => e,
    }
}

/// The fields of a grant's list, `update(a, b)` or `read(a, b)`, its
/// parenthesis at `open`, pushed onto `list`.
fn field_list(g: &str, open: usize, list: &mut Vec<String>) -> std::result::Result<(), String> {
    for f in g[open..g.len() - 1].split(',') {
        let f = f.trim();
        let ok = !f.is_empty()
            && f.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !f.starts_with(|c: char| c.is_ascii_digit());
        if !ok {
            let verb = &g[..open - 1];
            return Err(format!("`{g}`: a field list names fields, `{verb}(a, b)`"));
        }
        list.push(f.to_string());
    }
    Ok(())
}

/// The grants of a rule, split at the commas outside a field list.
fn split_grants(grants: &str) -> std::result::Result<Vec<&str>, String> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0i32, 0);
    for (i, c) in grants.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(grants[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
        if !(0..=1).contains(&depth) {
            return Err(format!(
                "`{grants}`: a field list is one pair of parentheses"
            ));
        }
    }
    if depth != 0 {
        return Err(format!("`{grants}`: a field list is not closed"));
    }
    out.push(grants[from..].trim());
    Ok(out)
}

/// `e` with each parameter replaced by the claim it stands for, `e` standing
/// under an even number of `not`s (`pass`) or an odd one: a comparison with a
/// claim that would let a value of another kind through where it stands is
/// held to the claim's kind ([`kind_held`]), as `cmp and held` under the first
/// and as `cmp or <of another kind>` under the second, which the `not` above
/// turns into `not cmp and not <of another kind>` -- so a value of another
/// kind passes neither the comparison nor its negation, and a row with no
/// value what the rule written out says of it. ANDed in under a `not` alone,
/// the guard became an `or` there, and `not (score > $jwt.max)` admitted every
/// text and list; negated whole, it held out the rows with no `level` that
/// `not (level > $jwt.c)` admitted on main, and the server token's
/// `not (level > 5)` admits.
/// An inner `get`'s filter stands where its `in` does: under `not ... in`,
/// a row of another kind is in its list and so held out. The `not`s are
/// all that negate it: a rule's inner `get` stands under `and`, `or` and
/// `not` alone ([`inner_gets`]), where `(... in (get ...)) = false` was a
/// deny list bound as an allow list.
fn bind_held(e: &Expr, values: &[Value], pass: bool) -> Expr {
    let b = |x: &Expr| Box::new(bind_held(x, values, pass));
    let claims = |e: &Expr| matches!(e, Expr::Param(_));
    match e {
        Expr::Param(i) => Expr::Lit(values[*i].clone()),
        Expr::Field(_) | Expr::Lit(_) => e.clone(),
        Expr::And(x, y) => Expr::And(b(x), b(y)),
        Expr::Or(x, y) => Expr::Or(b(x), b(y)),
        Expr::Not(x) => Expr::Not(Box::new(bind_held(x, values, !pass))),
        Expr::IsNull(x) => Expr::IsNull(b(x)),
        // None in a rule, as in [`claims_held`].
        Expr::By(x, by) => Expr::By(b(x), *by),
        Expr::Cmp(op, x, y) => {
            let (left, right) = (b(x), b(y));
            let held = match (&**x, &**y) {
                (_, Expr::Param(k)) => kind_held(*op, &left, &values[*k], true, pass),
                (Expr::Param(k), _) => kind_held(*op, &right, &values[*k], false, pass),
                _ => None,
            };
            with_held(Expr::Cmp(*op, left, right), held, pass)
        }
        Expr::Like(x, y) => Expr::Like(b(x), b(y)),
        Expr::Has(x, y) => {
            let has = Expr::Has(b(x), b(y));
            let held = match claims(x) || claims(y) {
                true => listed_held(&has, pass),
                false => None,
            };
            with_held(has, held, pass)
        }
        Expr::Arith(op, x, y) => Expr::Arith(*op, b(x), b(y)),
        // A list claim in an `in` list is its values: `room in [$1]`, the
        // claim `["r1", "r2"]`, is `room in ["r1", "r2"]`.
        Expr::In(x, items) => {
            let mut out = Vec::with_capacity(items.len());
            for i in items {
                match i {
                    Expr::Param(k) => match &values[*k] {
                        Value::List(l) => out.extend(l.iter().cloned().map(Expr::Lit)),
                        v => out.push(Expr::Lit(v.clone())),
                    },
                    i => out.push(bind_held(i, values, pass)),
                }
            }
            let listed = Expr::In(b(x), out);
            let held = match claims(x) || items.iter().any(claims) {
                true => listed_held(&listed, pass),
                false => None,
            };
            with_held(listed, held, pass)
        }
        // An inner `get` holds its claims in its `where` alone ([`rule`]).
        Expr::InSelect(x, sel) => {
            let mut sel = (**sel).clone();
            sel.filter = sel.filter.as_ref().map(|f| bind_held(f, values, pass));
            Expr::InSelect(b(x), Box::new(sel))
        }
        // None here, [`any_as_in`] making a rule's the `in [$k]` above, whose
        // list is spread the same.
        Expr::InParam(x, k) => Expr::In(
            b(x),
            match &values[*k] {
                Value::List(l) => l.iter().cloned().map(Expr::Lit).collect(),
                v => vec![Expr::Lit(v.clone())],
            },
        ),
        Expr::Call(f, args) => Expr::Call(
            f.clone(),
            args.iter().map(|a| bind_held(a, values, pass)).collect(),
        ),
    }
}

/// `e`, a rule's filter as it is written, with each order it puts beside a
/// value of its own held to that value's kind, as [`bind_held`] holds one
/// beside a claim to the claim's: `level <= '3'`, a number quoted by habit,
/// read every int, and `at < '2021'`, a year alone, every time. Once, as the
/// policy is read, for every request that asks the rule ([`Held::Policy`]).
///
/// `level != '3'`, which denies nothing, is left as it is written, where a
/// claim's is held: its kind is the policy's own, which the start tells
/// beside the field's declared one ([`miskinded`]), and a hold is a dozen
/// allocations more a request over every rule that says `status !=
/// 'draft'`. A claim's kind comes with each token, and nothing tells of it.
///
/// Inside a value -- `(level <= '3') = false`, a `case`'s condition -- no
/// `not` says which way a comparison lets a row through, and a guard could
/// let in the rows it keeps out: no claim is ordered there ([`claims_held`]),
/// and the rule's own order stands as it is written, as one with a claim is
/// left to the claim's kind.
fn hold_written(e: Expr, pass: bool) -> Expr {
    let under = |x: Box<Expr>, pass: bool| Box::new(hold_written(*x, pass));
    match e {
        Expr::And(x, y) => Expr::And(under(x, pass), under(y, pass)),
        Expr::Or(x, y) => Expr::Or(under(x, pass), under(y, pass)),
        Expr::Not(x) => Expr::Not(under(x, !pass)),
        Expr::InSelect(x, mut sel) => {
            sel.filter = sel.filter.take().map(|f| hold_written(f, pass));
            Expr::InSelect(x, sel)
        }
        cmp => {
            let held = match &cmp {
                Expr::Cmp(CmpOp::Eq | CmpOp::Ne, ..) => None,
                Expr::Cmp(_, x, y) if ![x, y].iter().any(|x| matches!(***x, Expr::Param(_))) => {
                    held_beside(&cmp, pass)
                }
                _ => None,
            };
            with_held(cmp, held, pass)
        }
    }
}

/// What holds `e`, bound, where it is a comparison with a value
/// ([`kind_held`]) or a list of them ([`listed_held`]). `None` for any
/// other, and for two values, whose comparison is no row's.
fn held_beside(e: &Expr, pass: bool) -> Option<Expr> {
    match e {
        Expr::Cmp(op, x, y) => match (&**x, &**y) {
            (Expr::Lit(_), Expr::Lit(_)) => None,
            (o, Expr::Lit(v)) => kind_held(*op, o, v, true, pass),
            (Expr::Lit(v), o) => kind_held(*op, o, v, false, pass),
            _ => None,
        },
        e => listed_held(e, pass),
    }
}

/// `e`, a bound rule's filter, as the policy writes it: each comparison
/// without what holds it to its value's kind, which a statement's `where`
/// holding the rule's filter does not write ([`fields::hold`]).
fn as_written(e: &Expr, pass: bool) -> Expr {
    let under = |x: &Expr, pass: bool| Box::new(as_written(x, pass));
    match e {
        Expr::And(x, h) if pass && held_beside(x, true).as_ref() == Some(&**h) => (**x).clone(),
        Expr::Or(x, h) if !pass && held_beside(x, false).as_ref() == Some(&**h) => (**x).clone(),
        Expr::And(x, y) => Expr::And(under(x, pass), under(y, pass)),
        Expr::Or(x, y) => Expr::Or(under(x, pass), under(y, pass)),
        Expr::Not(x) => Expr::Not(under(x, !pass)),
        e => e.clone(),
    }
}

/// `cmp`, a comparison, and what [`kind_held`] holds it with, where it
/// stands: `and` it under an even number of `not`s, `or` it under an odd one.
fn with_held(cmp: Expr, held: Option<Expr>, pass: bool) -> Expr {
    match held {
        Some(held) if pass => Expr::And(Box::new(cmp), Box::new(held)),
        Some(other) => Expr::Or(Box::new(cmp), Box::new(other)),
        None => cmp,
    }
}

/// The lower edge of a text that reads as a time for a time, itself a time
/// `time::parse` reads -- the first day of year 0 -- so that a time field
/// orders against such a claim (`at <= $jwt.until`,
/// `"2026-07-01T00:00:00Z"`) by time.
const EARLIEST: &str = "0000-01-01";

/// A kind of value a rule compares with. Values of two kinds order by kind
/// (`cmp_value`) -- every bool below every number, every number below every
/// text -- and are never equal, so each kind has its edges, past which the
/// others rank: `true` and `""` for a number; `""` and the byte `0xFF` for a
/// text, above every text, whose UTF-8 never holds that byte, and below
/// every kind ranked above texts, bytes ranking with them (a vector literal,
/// the next kind, is refused beside a json field); `true` alone for a bool,
/// below which only `null` ranks. A list of numbers from 0 to 255 is bytes
/// beside that byte, and passes for a text.
///
/// `Time` is a text that reads as one, which a time compares with as the
/// time it names (`cmp_read`) and a text as the text it is. A time and an
/// int order alike against every value but such a text, so no one edge says
/// both: `""` alone let no time past `at <= "2026-01-01"`, and [`EARLIEST`]
/// alone held a text field's `""`, `"-1"` and `"0.9"` out of `day <=
/// "2026-01-01"`. The engine reads the one the field's declared type does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bool,
    Number,
    Text,
    Time,
}

impl Kind {
    /// `None` for what no edge tells from the others: a `null`, a list, an
    /// object.
    fn of(v: &Value) -> Option<Kind> {
        // A time begins with its year: a text that does not -- most ids --
        // is told so without the refusal `parse` writes, a claim's list
        // holding a thousand.
        let year = |t: &str| {
            let month = t.trim_start_matches(|c: char| c.is_ascii_digit() || c == '+');
            month.len() < t.len() && month.starts_with('-')
        };
        Some(match v {
            Value::Bool(_) => Kind::Bool,
            Value::Int(_) | Value::Float(_) => Kind::Number,
            Value::Text(t) if year(t.trim_start()) && fennec_core::time::parse(t).is_ok() => {
                Kind::Time
            }
            Value::Text(_) => Kind::Text,
            _ => return None,
        })
    }

    /// Whether values of the two compare by what they are.
    fn beside(self, other: Kind) -> bool {
        let text = |k| matches!(k, Kind::Text | Kind::Time);
        self == other || (text(self) && text(other))
    }

    /// The kind's lower edge, for a comparison that asks `x` to be below a
    /// value of it: no value of a kind below it. `None` where a `null` alone
    /// ranks there, which no order lets through.
    fn floor(self, x: &Expr) -> Option<Expr> {
        let blank = || edge(x, CmpOp::Ge, Value::Text(String::new()));
        Some(match self {
            Kind::Bool => return None,
            Kind::Number => edge(x, CmpOp::Gt, Value::Bool(true)),
            Kind::Text => blank(),
            Kind::Time => Expr::Or(
                Box::new(blank()),
                Box::new(edge(x, CmpOp::Ge, Value::Text(EARLIEST.into()))),
            ),
        })
    }

    /// The kind's upper edge, for one that asks `x` to be above.
    fn ceiling(self, x: &Expr) -> Expr {
        match self {
            Kind::Bool => edge(x, CmpOp::Le, Value::Bool(true)),
            Kind::Number => edge(x, CmpOp::Lt, Value::Text(String::new())),
            Kind::Text | Kind::Time => edge(x, CmpOp::Lt, Value::Bytes(vec![0xFF])),
        }
    }

    /// Whether `x` is of a kind below this one, which a `null` is not.
    fn under(self, x: &Expr) -> Option<Expr> {
        let blank = || edge(x, CmpOp::Lt, Value::Text(String::new()));
        Some(match self {
            Kind::Bool => return None,
            Kind::Number => edge(x, CmpOp::Le, Value::Bool(true)),
            Kind::Text => blank(),
            Kind::Time => Expr::And(
                Box::new(blank()),
                Box::new(edge(x, CmpOp::Lt, Value::Text(EARLIEST.into()))),
            ),
        })
    }

    /// Whether `x` is of a kind above this one.
    fn over(self, x: &Expr) -> Expr {
        match self {
            Kind::Bool => edge(x, CmpOp::Gt, Value::Bool(true)),
            Kind::Number => edge(x, CmpOp::Ge, Value::Text(String::new())),
            Kind::Text | Kind::Time => edge(x, CmpOp::Ge, Value::Bytes(vec![0xFF])),
        }
    }
}

/// `x` against an edge of a kind.
fn edge(x: &Expr, op: CmpOp, v: Value) -> Expr {
    Expr::Cmp(op, Box::new(x.clone()), Box::new(Expr::Lit(v)))
}

/// What holds `other`, on the `left` of `op` or on its right, to the kind of
/// `v` on its other side, a claim's value or one the rule writes: `None`
/// where a value of another kind is not let through where the comparison
/// stands, under an even number of `not`s (`pass`) or an odd one.
///
/// `level <= $jwt.clearance` given the text `"top"` admitted every row of an
/// `int` field, `name >= $jwt.from` given `5` every row of a `text` one, and
/// `level != $jwt.no` given `"3"` every row there is, the 3s among them. A
/// value of another kind is neither below the value nor above it here, nor
/// another one than it: a rule denying by a claim of the wrong kind denied
/// nothing.
///
/// An order lets the kinds on one side through, and is held on that side
/// alone: ANDed under an even number of `not`s with an edge an ordered index
/// says as a key, and under an odd one ORed with what ranks past it
/// ([`with_held`]). A `!=`, and under a `not` an `=`, lets both sides
/// through and is held on both. A `null` is of no kind, and passes each as
/// it passes the rule written out. `!=` is held over a field or a path
/// alone: over a call -- `lower(state) != $jwt.no` -- the call would be
/// worked out three times a row. A call that is a number whatever the row
/// holds is held to none ([`measured`]).
///
/// A typed field's edges are true of every row or of none, and are not asked
/// of one: the engine reads them away where it binds and plans a filter
/// (`fennec_core`'s `engine::edges`). A json field's are asked of each.
fn kind_held(op: CmpOp, other: &Expr, v: &Value, left: bool, pass: bool) -> Option<Expr> {
    let kind = Kind::of(v).filter(|_| !measured(other, v))?;
    // A claim beside a value the rule writes: told now, of no row.
    if let Expr::Lit(o) = other {
        return Kind::of(o)
            .is_some_and(|k| !k.beside(kind))
            .then_some(Expr::Lit(Value::Bool(!pass)));
    }
    // `other op v`, or `v op other` turned around: `below` where the other
    // side is asked to be below the value.
    let below = match op {
        CmpOp::Lt | CmpOp::Le => left,
        CmpOp::Gt | CmpOp::Ge => !left,
        CmpOp::Eq | CmpOp::Ne => {
            let through = (op == CmpOp::Ne) == pass && matches!(other, Expr::Field(_));
            return through.then(|| match pass {
                true => Expr::Not(Box::new(of_another(&[kind], other))),
                false => of_another(&[kind], other),
            });
        }
    };
    match (pass, below) {
        (true, true) => kind.floor(other),
        (true, false) => Some(kind.ceiling(other)),
        (false, true) => Some(kind.over(other)),
        (false, false) => kind.under(other),
    }
}

/// What holds `e`, a field's or a claim's `in` a list -- or the list's `has`
/// it -- to the kinds of the values in it ([`kind_held`]), under a `not`:
/// `level not in $jwt.no` given `["3", "4"]` is `level != "3" and level !=
/// "4"`, each held to its own value's.
fn listed_held(e: &Expr, pass: bool) -> Option<Expr> {
    if pass {
        return None;
    }
    let (x, values) = in_list(e)?;
    let mut kinds: Vec<Kind> = Vec::new();
    for v in values {
        kinds.extend(Kind::of(v).filter(|k| !kinds.contains(k)));
    }
    match x {
        _ if kinds.is_empty() => None,
        Expr::Field(_) => Some(of_another(&kinds, x)),
        Expr::Lit(v) => Kind::of(v)
            .is_some_and(|k| !kinds.iter().all(|of| k.beside(*of)))
            .then_some(Expr::Lit(Value::Bool(true))),
        _ => None,
    }
}

/// The side of `e` a list written out is asked for, and the values it
/// writes: of `x in ('a', 'b')`, and of `['a', 'b'] has x`.
fn in_list(e: &Expr) -> Option<(&Expr, Vec<&Value>)> {
    match e {
        Expr::In(x, items) => {
            let values = items.iter().filter_map(|i| match i {
                Expr::Lit(v) => Some(v),
                _ => None,
            });
            Some((x, values.collect()))
        }
        Expr::Has(l, x) => match &**l {
            Expr::Lit(Value::List(l)) => Some((x, l.iter().collect())),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `x` is of another kind than one of `kinds`, which a `null` is
/// not.
fn of_another(kinds: &[Kind], x: &Expr) -> Expr {
    let past = kinds.iter().flat_map(|k| [k.under(x), Some(k.over(x))]);
    let any = past
        .flatten()
        .reduce(|a, b| Expr::Or(Box::new(a), Box::new(b)));
    any.expect("another kind ranks above each")
}

/// Whether `e` is a number whatever a row holds, `v` another: `distance(loc,
/// $jwt.at) < 500` has no other kind to hold out, and an index over the
/// point answers it alone, where a second distance would be worked out.
fn measured(e: &Expr, v: &Value) -> bool {
    let measures = ["distance", "cosine", "l2", "dot", "len"];
    matches!(e, Expr::Call(f, _) if measures.contains(&f.as_str()))
        && matches!(v, Value::Int(_) | Value::Float(_))
}

/// Whether the values of a field declared `ty` compare with `v`, one a rule
/// writes, by what they are rather than by their kinds: where they do not,
/// [`kind_held`] lets none of them through. A json field's are of every
/// kind, told apart row by row.
fn alike(ty: &DataType, v: &Value) -> bool {
    use DataType::{Bool, Bytes, Float, Int, Json, Text, Timestamp};
    match v {
        Value::Int(_) | Value::Float(_) => matches!(ty, Int | Float | Timestamp | Json),
        Value::Bool(_) => matches!(ty, Bool | Json),
        Value::Text(t) if *ty == Timestamp => fennec_core::time::parse(t).is_ok(),
        Value::Text(_) => matches!(ty, Text | Bytes | Json),
        _ => true,
    }
}

/// Where a comparison of a rule stands: in the rule's filter or an inner
/// `get`'s, under so many `not`s.
#[derive(Clone, Copy)]
struct Stands {
    /// Under an even number of `not`s from the top of the rule, which its
    /// value is held by ([`bind_held`]).
    pass: bool,
    /// And from the top of the filter it is in.
    here: bool,
}

/// Says of each comparison `e`, a filter over `collection`, makes between a
/// field declared there and a value it writes of another kind which rows the
/// condition it is lets through where it `stands`. `None`: inside a value,
/// where nothing holds it ([`hold_written`]).
fn miskinded(
    e: &Expr,
    stands: Option<Stands>,
    db: &Database,
    collection: &str,
    say: &mut dyn FnMut(String),
) {
    let mut under = |x: &Expr, stands| miskinded(x, stands, db, collection, say);
    match e {
        Expr::And(a, b) | Expr::Or(a, b) => {
            under(a, stands);
            return under(b, stands);
        }
        Expr::Not(a) => {
            let turned = stands.map(|s| Stands {
                pass: !s.pass,
                here: !s.here,
            });
            return under(a, turned);
        }
        Expr::InSelect(x, sel) => {
            under(x, None);
            if let Some(f) = &sel.filter {
                let inner = stands.map(|s| Stands { here: true, ..s });
                miskinded(f, inner, db, &sel.collection, say);
            }
            return;
        }
        _ => {}
    }
    // The field, the values beside it, and what the two are compared by: a
    // list's `in`, a list's or a pattern's `has` and `like` find what is
    // equal, and nothing by a value of another kind.
    let (field, values, op) = match (e, in_list(e)) {
        (_, Some((Expr::Field(f), values))) => (f, values, CmpOp::Eq),
        (Expr::Cmp(op, x, y), _) => match (&**x, &**y) {
            (Expr::Field(f), Expr::Lit(v)) | (Expr::Lit(v), Expr::Field(f)) => (f, vec![v], *op),
            _ => return e.each_child(&mut |x| under(x, None)),
        },
        (Expr::Has(x, y) | Expr::Like(x, y), _) => match (&**x, &**y) {
            (Expr::Field(f), Expr::Lit(v)) => (f, vec![v], CmpOp::Eq),
            _ => return e.each_child(&mut |x| under(x, None)),
        },
        _ => return e.each_child(&mut |x| under(x, None)),
    };
    let name = field.strip_prefix(NEW).unwrap_or(field);
    let declared = db.collection(collection).ok().and_then(|c| match name {
        "id" => Some(DataType::Int),
        name => c.schema.field(name).map(|f| f.ty.clone()),
    });
    let Some(ty) = declared else { return };
    // What a value is beside: an element of the list for `has`.
    let beside = match (e, &ty) {
        (Expr::Has(x, _), DataType::List(of)) if matches!(**x, Expr::Field(_)) => &**of,
        (Expr::Has(x, _), _) if matches!(**x, Expr::Field(_)) => return,
        _ => &ty,
    };
    let apart = |v: &&Value| !v.is_null() && !alike(beside, v);
    let Some(v) = values.iter().copied().find(|v| apart(v)) else {
        return;
    };
    let mut written = String::new();
    fennec_core::json::value_into(&mut written, v);
    let a = |kind: &str| match kind {
        "int" => "an int".to_string(),
        kind => format!("a {kind}"),
    };
    let is = match (beside, v) {
        (DataType::Timestamp, Value::Text(_)) => "a text no time is written as".into(),
        _ => a(v.type_name()),
    };
    let gives = match stands {
        // Beside values of the field's own kind in a list, which find theirs.
        _ if !values.iter().all(apart) => match stands.is_none_or(|s| s.here) {
            true => "no row is found by it".to_string(),
            false => "no row is kept out by it".into(),
        },
        None => format!("the comparison says the same of every row that has `{name}`"),
        Some(s) => {
            // Whether the condition lets a row without the field through,
            // for which the comparison is what is written out, and a row
            // with it: the same but for an order, `!pass` of every value of
            // another kind ([`kind_held`]). The `not`s of the filter it is
            // in turn both.
            let without = (op == CmpOp::Ne) == s.here;
            let with = match op {
                CmpOp::Eq | CmpOp::Ne => without,
                _ => s.pass != s.here,
            };
            match (with, without && name != "id") {
                (false, false) => "the condition lets no row through".into(),
                (false, true) => {
                    format!("the condition lets through only the rows without `{name}`")
                }
                (true, false) if name != "id" => {
                    format!("the condition lets through every row that has `{name}`")
                }
                _ => "the condition lets every row through".into(),
            }
        }
    };
    say(format!(
        "`{name}` of `{collection}` is {} and {written} is {is}: {gives}",
        a(&ty.name()),
    ));
}

/// A list of texts as JSON, `null` for none.
fn texts_into(out: &mut String, list: Option<&[String]>) {
    let Some(list) = list else {
        out.push_str("null");
        return;
    };
    out.push('[');
    for (i, t) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        fennec_core::json::escape_into(out, t);
    }
    out.push(']');
}

/// `first and then`, `first` asked of a row before `then`: the engine binds
/// an `and` as written and stops at its first false (`Test::And`, `eval`
/// alike), so a rule passed as `first` keeps every term of `then` from a
/// row it hides. A caller's term that fails -- a division by zero, an int
/// past 64 bits -- fails the statement, and run over a row before the rule
/// it told the caller what that row held: `id = $1 and 1 / (case when body
/// >= $2 then 0 else 1 end) = 1` answered 400 or `[]` by another user's
/// note, a binary search away from any of its fields. So the rules go
/// first wherever a caller's terms meet them, as `fields::hold` puts
/// `showing_f` before a term reading a withheld field.
fn and(first: Option<Expr>, then: Option<Expr>) -> Option<Expr> {
    match (first, then) {
        (Some(a), Some(b)) => Some(Expr::And(Box::new(a), Box::new(b))),
        (a, b) => a.or(b),
    }
}

/// [`and`] where a caller's terms meet the rules, the tree they make held
/// to [`MAX_EXPR_DEPTH`] as a text's is: a filter of 512 levels under a
/// rule's `and` is 513, and a rule bound to a token's claims is deeper
/// than it was written. Measured only where rules were ANDed in -- a token
/// whose rules filter no rows walks nothing -- and refused in the limit's
/// words past it.
fn and_held(first: Option<Expr>, then: Option<Expr>) -> Result<Option<Expr>> {
    let ruled = first.is_some();
    let out = and(first, then);
    match &out {
        Some(e) if ruled && e.depth() > MAX_EXPR_DEPTH => Err(too_deep()),
        _ => Ok(out),
    }
}

/// `None`: no access. `Some(None)`: every row. `Some(Some(f))`: the rows
/// `f` matches -- the filters of the `rules` granting `op` on `collection`,
/// any of them, a transition's by what the row before can answer of it.
fn granted(rules: &[Bound], collection: &str, op: u8) -> Option<Option<Expr>> {
    let mut any = false;
    let mut every = false;
    let mut either: Option<Expr> = None;
    for r in rules {
        let here = r.covers(collection);
        if !here || r.ops & op == 0 {
            continue;
        }
        any = true;
        match r.using() {
            None => every = true,
            Some(f) => {
                either = Some(match either {
                    None => f.clone(),
                    Some(o) => Expr::Or(Box::new(o), Box::new(f.clone())),
                })
            }
        }
    }
    match (any, every) {
        (false, _) => None,
        (true, true) => Some(None),
        (true, false) => Some(either),
    }
}

/// Each inner `get` in `e` held to the read rules of `pos` on the
/// collection it reads, and the inner `get`s those bring held in turn
/// ([`Scope::held`]) -- or of `neg`, the same rules bound for a place under
/// an odd number of `not`s ([`bind_held`]), where the `get` stands so
/// (`pass` false): a `not ... in`'s list. Its rules' ordered comparisons
/// with a claim hold a row of another kind out of the list as a condition
/// standing alone, and the list held out fewer rows: `author not in (get
/// bans select author)` under `bans read where severity >= $jwt.min` read
/// a post by an author banned with a `"high"` severity, which main held
/// out. Bound for the `not`, the list keeps such a row. Counting the `not`s
/// is enough because a rule's inner `get` stands under `and`, `or` and
/// `not` alone ([`inner_gets`]): inside a value, `(author in (get bans
/// ...)) = false`, the same list was held as an allow list's.
fn hold(pos: &[Bound], neg: &[Bound], e: &mut Expr, pass: bool) {
    match e {
        Expr::Not(x) => hold(pos, neg, x, !pass),
        Expr::InSelect(_, sel) => {
            let rules = if pass { pos } else { neg };
            sel.filter = match granted(rules, &sel.collection, READ) {
                None => Some(Expr::Lit(Value::Bool(false))),
                Some(read) => and(read, sel.filter.take()),
            };
            if let Some(f) = &mut sel.filter {
                hold(pos, neg, f, pass);
            }
        }
        e => e.each_child_mut(&mut |c| hold(pos, neg, c, pass)),
    }
}

/// Each inner `get` in `e` answered against `db` as the `in` list it is,
/// the innermost first: one column's distinct values, nulls left out, as
/// the engine answers a statement's own -- but held to
/// [`MAX_CLAIM_VALUES`], a list claim's bound, since a rule's list is made
/// before every statement its token sends, and refused past it rather than
/// cut, which would hide rows the rule grants. `rule` is the rule whose
/// filter `e` is, which a refusal names.
fn answer(db: &Database, e: &mut Expr, rule: &Bound) -> Result<()> {
    e.each_subquery_mut(&mut |x| {
        let Expr::InSelect(mut lhs, sel) = std::mem::replace(x, Expr::Lit(Value::Null)) else {
            unreachable!("each_subquery_mut hands an `in (get ...)`")
        };
        let mut sel = *sel;
        if let Some(f) = &mut sel.filter {
            answer(db, f, rule)?;
        }
        // A claim's text beside the list compares as the list's field does,
        // as in a statement: `not ($jwt.email in (get bans select email))`
        // let in who was banned in other letters.
        lhs.beside_list(&sel, &db.collection(&sel.collection)?.schema);
        *x = Expr::In(lhs, listed(db, sel, rule)?);
        Ok(())
    })
}

/// The values an inner `get` with no inner `get` left lists, at most
/// [`MAX_CLAIM_VALUES`] of them, each counted once however many rows hold
/// it. One that groups is read once, as far as the engine reads a
/// statement's own inner `get` that groups, [`MAX_SUBQUERY_VALUES`]
/// groups, and refused past them. Any other is read up to the rows that
/// could still be under the bound, and read again only where the bound,
/// not its own `limit`, stopped that read: a plain one -- one field, no
/// page -- grouped by its field where a group is one value as `in` tells
/// values apart ([`grouped_whole`]), its rows then its distinct values (a
/// customer's few orders are a bucket's read, where grouping every list
/// took a `set` under such a rule 4.5 -> 5.1 us, `make policy-bench`),
/// every row of its filter folded; any other -- one that pages or computes
/// its column, or a plain `nocase` or json field -- as far as the engine
/// reads a statement's own inner `get` that pages or computes its column,
/// [`MAX_SUBQUERY_VALUES`] rows, and refused past them. Its first rows
/// alone were its list: 1 003 memberships of one room, then one of another,
/// were a list of the first under `limit 5000`, and a token was shown none
/// of the rows the rule granted it in the second. A ranking, a page rather
/// than a set, is refused where the policy is read ([`inner_gets`]).
fn listed(db: &Database, sel: Select, rule: &Bound) -> Result<Vec<Expr>> {
    // Two past the bound tell that the list is past it: one may be a null.
    let past = MAX_CLAIM_VALUES + 2;
    debug_assert!(ranking(&sel).is_none(), "a rule's inner `get` ranks");
    let mut stmt = Statement::Select(sel);
    let Statement::Select(sel) = &mut stmt else {
        unreachable!("made a select")
    };
    // A `match` here stands beside `order` or an aggregate: a filter, read
    // as a `where` is (`Select::match_ranks`).
    let plain = sel.aggregate.is_empty()
        && sel.group.is_empty()
        && sel.computed.is_empty()
        && sel.limit.is_none()
        && sel.offset.at(&[]) == 0;
    let column = match &sel.project {
        Some(p) if plain && p.len() == 1 => Some(p[0].clone()),
        _ => None,
    };
    let groups = !sel.group.is_empty();
    // The rows the `get` asks for, `None` for every one: a rule's names no
    // parameter there (`inner_gets`). An aggregate without `group` answers
    // one row.
    let asked = sel.limit.map(|l| l.at(&[]));
    let paged = sel.aggregate.is_empty() || groups;
    // A grouped read folds every row of its filter and works out every
    // group before its page is cut (`aggregate`), so a first read to 1 002
    // groups cost nearly what one to 100 001 does: read again past it,
    // 100 000 groups of a row each took 1.14 G instructions, where read
    // once they take 0.60 G. It is read once, to where a statement's own
    // would stop.
    let first = match groups {
        true => MAX_SUBQUERY_VALUES + 1,
        false => past,
    };
    if paged {
        sel.limit = Some(Count::N(asked.map_or(first, |l| l.min(first))));
    }
    let rows = rows_of(db, &stmt)?;
    let read = rows.len();
    // The bound stopped the read, not the `get`: the rows after may hold
    // values these do not.
    let stopped = !groups && paged && read >= past && asked.is_none_or(|l| l > past);
    let items = if groups {
        // Its values asked first: a list past both bounds is told it holds
        // too many values, which selecting its field alone -- what the
        // groups' refusal advises -- would leave as many.
        match distinct(rows) {
            Some(_) if read > MAX_SUBQUERY_VALUES => {
                let why = format!(
                    "makes more than {MAX_SUBQUERY_VALUES} groups, where a statement's own inner \
                     `get` that groups stops too, and is refused rather than cut -- narrow it, \
                     or select its field alone, whose values count once however many rows hold \
                     them"
                );
                return Err(past_bound(rule, &stmt, &why));
            }
            items => items,
        }
    } else if !stopped {
        distinct(rows)
    } else {
        let Statement::Select(sel) = &mut stmt else {
            unreachable!("made a select")
        };
        let field = column.is_some();
        match column.filter(|c| grouped_whole(db, &sel.collection, c)) {
            Some(column) => {
                sel.aggregate = vec![
                    Column {
                        expr: Expr::Field(column.clone()),
                        name: column.clone(),
                    },
                    Column {
                        expr: Expr::Call("count".into(), Vec::new()),
                        name: "n".into(),
                    },
                ];
                sel.project = None;
                sel.group = vec![Expr::Field(column)];
                // An `in` list has no order.
                sel.order.clear();
                distinct(rows_of(db, &stmt)?)
            }
            // Past the bound among the rows read, it is refused without
            // reading on; else read again, as far as a statement's would be.
            None => match distinct(rows) {
                None => None,
                Some(_) => {
                    let bound = MAX_SUBQUERY_VALUES + 1;
                    sel.limit = Some(Count::N(asked.map_or(bound, |l| l.min(bound))));
                    let rows = rows_of(db, &stmt)?;
                    if rows.len() > MAX_SUBQUERY_VALUES {
                        let why = match field {
                            true => format!(
                                "reads more than {MAX_SUBQUERY_VALUES} rows: its field is \
                                 `nocase` or json, whose groups would join values `in` tells \
                                 apart, so its rows are read one by one, as far as a statement's \
                                 own inner `get` that pages or computes its column is, and it is \
                                 refused rather than cut -- narrow it"
                            ),
                            false => format!(
                                "reads more than {MAX_SUBQUERY_VALUES} rows, where a statement's \
                                 own inner `get` that pages or computes its column stops too, and \
                                 is refused rather than cut -- narrow it, or select its field \
                                 alone, whose values count once however many rows hold them"
                            ),
                        };
                        return Err(past_bound(rule, &stmt, &why));
                    }
                    distinct(rows)
                }
            },
        }
    };
    items.ok_or_else(|| {
        past_bound(
            rule,
            &stmt,
            &format!(
                "lists more than {MAX_CLAIM_VALUES} values, a policy's bound as a list claim's, \
                 and is refused rather than cut -- narrow the inner `get`, or keep the membership \
                 in the rows themselves"
            ),
        )
    })
}

/// Whether a group by `column` of `collection` is one value as `in` tells
/// values apart, so that the groups are the list ([`listed`]). A group is
/// the values its key finds equal, and a `nocase` field's key is its case
/// fold -- `R2` and `r2` one group, which keeps the first row's spelling --
/// where `in` compares by the collation of the field on its left: a deny
/// list over a `nocase` `room` held out the case-sensitive rows of `R2` and
/// not those of `r2`, which the token had banned too, and read them. A json
/// field's key, or a path's into one, takes a number as the number it is,
/// `[1.0]` and `[1]` one group, where `in` reads a list of ints from 0 to
/// 255 beside bytes as the bytes it writes and a list of floats as none.
/// Every other field holds one kind, whose group is the values `=` finds
/// equal, and a collation alone folds nothing, its equality the bytes'.
/// Asked only where a list is read again, never of one its first read
/// answers.
fn grouped_whole(db: &Database, collection: &str, column: &str) -> bool {
    column == "id"
        || db.collection(collection).is_ok_and(|c| {
            c.schema
                .field(column)
                .is_some_and(|f| !f.nocase && !matches!(f.ty, DataType::Json))
        })
}

/// The refusal of `rule`'s list from `stmt`, its inner `get`, past a
/// bound, `why` the rest of it: it names the rule by its collection and
/// its filter as the policy writes it, which `/_whoami` shows its token
/// too, and the inner `get`.
fn past_bound(rule: &Bound, stmt: &Statement, why: &str) -> Error {
    let Statement::Select(sel) = stmt else {
        unreachable!("made a select")
    };
    Error::Query(format!(
        "the rule on `{}` where {}: its `in (get {} ...)` {why}",
        rule.collection.as_deref().unwrap_or("*"),
        rule.text.as_deref().unwrap_or_default(),
        sel.collection
    ))
}

fn rows_of(db: &Database, stmt: &Statement) -> Result<Vec<Row>> {
    Ok(match db.query(stmt, &[])? {
        Response::Rows(rs) => rs.rows,
        _ => Vec::new(),
    })
}

/// The first column's distinct values of `rows`, nulls left out; `None`
/// past [`MAX_CLAIM_VALUES`], told as soon as one passes it: the rows of a
/// `get` read again run to [`MAX_SUBQUERY_VALUES`], and kept in order
/// every value of those was another shift of the ones before.
fn distinct(rows: Vec<Row>) -> Option<Vec<Expr>> {
    let room = rows.len().min(MAX_CLAIM_VALUES + 1);
    let mut items: Vec<Expr> = Vec::with_capacity(room);
    let mut keys: Vec<Vec<u8>> = Vec::with_capacity(room);
    let mut key = Vec::new();
    for row in rows {
        let Some(v) = row.values.into_iter().next().filter(|v| !v.is_null()) else {
            continue;
        };
        key.clear();
        fennec_core::codec::encode_value(&mut key, &v);
        // Told apart by their encodings, as the engine's `in` lists are,
        // kept in order: a handful a list, a thousand at the most.
        match keys.binary_search(&key) {
            Ok(_) => continue,
            Err(at) => keys.insert(at, key.clone()),
        }
        items.push(Expr::Lit(v));
        if items.len() > MAX_CLAIM_VALUES {
            return None;
        }
    }
    Some(items)
}

/// The collections `stmt` reads or writes, each `lookup` level's and each
/// inner `get`'s among them: whose rules [`Scope::bound`] answers, and
/// whose writes move a poll's tag (`unchanged`).
pub(crate) fn statement_reads<'a>(stmt: &'a Statement, out: &mut Vec<&'a str>) {
    match stmt {
        Statement::Select(s) | Statement::Explain(s) => select_reads(s, out),
        Statement::Put { collection, .. } => out.push(collection),
        Statement::Update {
            collection, filter, ..
        }
        | Statement::Delete {
            collection, filter, ..
        } => {
            out.push(collection);
            if let Some(f) = filter {
                expr_reads(f, out);
            }
        }
        _ => {}
    }
}

fn select_reads<'a>(s: &'a Select, out: &mut Vec<&'a str>) {
    out.push(&s.collection);
    if let Some(f) = &s.filter {
        expr_reads(f, out);
    }
    for l in s.lookup.iter().flat_map(|l| l.chain()) {
        out.push(&l.collection);
        if let Some(f) = &l.filter {
            expr_reads(f, out);
        }
    }
}

fn expr_reads<'a>(e: &'a Expr, out: &mut Vec<&'a str>) {
    if let Expr::InSelect(_, sel) = e {
        select_reads(sel, out);
    }
    e.each_child(&mut |c| expr_reads(c, out));
}

/// The collections the inner `get`s of a stream's filter read, at any
/// depth -- the subscriber's own and those the token's rules ANDed in --
/// and whether one of them reads the time: what the stream answers them
/// again on, a write to one of those collections or every look
/// (`sse::Reach`).
pub(crate) fn inner_reads(e: &Expr) -> (Vec<String>, bool) {
    let (mut reads, mut clock) = (Vec::new(), false);
    reached(e, &mut reads, &mut clock);
    (reads, clock)
}

/// The collections the inner `get`s of `e` read, at any depth, and
/// whether one of them reads the time ([`inner_reads`]).
fn reached(e: &Expr, reads: &mut Vec<String>, clock: &mut bool) {
    if let Expr::InSelect(_, sel) = e {
        if !reads.contains(&sel.collection) {
            reads.push(sel.collection.clone());
        }
        *clock = *clock || reads_time(sel);
        if let Some(f) = &sel.filter {
            reached(f, reads, clock);
        }
    }
    e.each_child(&mut |c| reached(c, reads, clock));
}

/// Whether an inner `get` reads the time anywhere its list is made: its
/// filter, an `order` key, an item of its list, a group key, `having`, or
/// a ranking's vector or text. Each moves the list with no write --
/// `order now() - at limit 5` the rows it keeps, `select bucket(now(),
/// 1d)` the values, a `near` or a `match` worked out from the time the
/// rows it ranks first -- where the filter's `now()` alone was asked, and
/// then none of a ranking's. Taken apart as fennec-core's
/// `Select::each_tree` takes it, with no `..`: a field the select gains
/// does not compile here until it is asked or named `_`, nor a ranking's.
fn reads_time(sel: &Select) -> bool {
    let Select {
        order,
        computed,
        aggregate,
        group,
        having,
        near,
        matcher,
        rerank,
        // Its filters, a facet's and each `lookup` level's: asked by
        // `Select::calls_now`.
        filter: _,
        facets: _,
        lookup: _,
        // A highlight's tags, which move no row of the list.
        marks: _,
        // The ranking `near`'s and `match`'s ranks make: its `k` and its
        // candidates, numbers.
        fuse: _,
        // Names, counts and flags: no expression.
        collection: _,
        project: _,
        limit: _,
        offset: _,
        count: _,
        require: _,
        flat: _,
        pairs: _,
    } = sel;
    let now = |e: &Expr| e.calls_now();
    let item = |Column { expr, name: _ }: &Column| now(expr);
    let mut keys = order.iter().filter_map(
        |Sort {
             expr,
             field: _,
             asc: _,
             collate: _,
         }| expr.as_ref(),
    );
    let ranks = near.iter().map(
        |Near {
             vector,
             field: _,
             ef: _,
             exact: _,
             metric: _,
         }| vector,
    );
    let mut ranks = ranks
        .chain(matcher.iter().map(
            |Match {
                 query,
                 field: _,
                 within: _,
                 fuzzy: _,
                 prefix: _,
             }| query,
        ))
        .chain(rerank.iter().map(
            |Rerank {
                 vector,
                 field: _,
                 candidates: _,
             }| vector,
        ));
    sel.calls_now()
        || keys.any(now)
        || (computed.iter().chain(aggregate)).any(item)
        || group.iter().any(now)
        || having.as_ref().is_some_and(now)
        || ranks.any(now)
}

/// The fields a filter pins to one value, the `field = value` terms of its
/// top-level `and` chain: what a document that leaves them out is given.
fn pinned(e: &Expr, out: &mut Vec<(String, Value)>) {
    match e {
        Expr::And(a, b) => {
            pinned(a, out);
            pinned(b, out);
        }
        Expr::Cmp(CmpOp::Eq, a, b) => match (a.as_ref(), b.as_ref()) {
            (Expr::Field(f), Expr::Lit(v)) | (Expr::Lit(v), Expr::Field(f)) if f != "id" => {
                out.push((f.clone(), v.clone()))
            }
            _ => {}
        },
        _ => {}
    }
}

/// Whether `doc` says what `field` holds: by its name, or, a path's, in the
/// object it gives the field the path leads into. Asked by its name alone, a
/// `meta: {owner: "bob"}` under `meta.owner = $jwt.sub` was stored as
/// alice's, where `owner: "bob"` under `owner = $jwt.sub` is refused. A
/// `null` is none; what a call makes is not known here, and takes the path.
fn gives(doc: &[(String, Expr)], field: &str, params: &[Value]) -> bool {
    doc.iter().any(|(k, e)| {
        let into = field.strip_prefix(k.as_str());
        let given = match e {
            Expr::Lit(v) => Some(v),
            Expr::Param(i) => params.get(*i),
            _ => None,
        };
        match (into, into.and_then(|keys| keys.strip_prefix('.')), given) {
            (Some(""), ..) => true,
            (_, Some(keys), Some(v)) => !v.at_path(keys).is_null(),
            _ => false,
        }
    })
}

impl Scope {
    /// Who a request and a call are counted for against `--request-rate`
    /// and `--call-rate` (`rate::keyed`): the issuer and the subject, since
    /// a `sub` is unique only within its issuer's; `""` for either the
    /// token lacks.
    pub fn caller(&self) -> (&str, &str) {
        let iss = self.roles.0.iter().find(|(k, _)| k == "iss");
        let iss = iss.and_then(|(_, v)| v.as_text()).unwrap_or("");
        (iss, self.subject.as_deref().unwrap_or(""))
    }

    /// The request this scope was made for, its database and
    /// `--call-rate`: what the runs of the statements bound to its writes
    /// are charged to (`calls::charge_runs`).
    pub(crate) fn charge(&mut self, runs: crate::calls::Runs) {
        self.runs = runs;
    }

    /// What the runs of the statements bound to the request's writes are
    /// charged to, and were charged so far.
    pub(crate) fn runs(&self) -> &crate::calls::Runs {
        &self.runs
    }

    /// The `sub` claim, when the token has one.
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }

    /// The token's `iss` where it is a text: with [`Self::subject`], the
    /// user a caller is -- two issuers may each have a `vera`.
    pub fn issuer(&self) -> Option<&str> {
        match self.roles.0.iter().find(|(k, _)| k == "iss") {
            Some((_, Value::Text(t))) => Some(t),
            _ => None,
        }
    }

    /// The caller the token is, as what it may do is decided: the first 16
    /// bytes ([`AUTHORITY_LEN`]) of a SHA-256 over the values of the claims
    /// that decide it -- its issuer, its subject, its tenants', its roles'
    /// and every claim a rule reads ([`authority_claims`]), each named, an
    /// absent one told from a `null` -- so two tokens of one caller name
    /// one, and a token of another issuer, or of the same subject with
    /// other rights, another. What is kept for a caller alone is kept under
    /// it: an `Idempotency-Key`'s answer, whose `returning` rows are those
    /// its first caller could read. Made where it is asked, a keyed
    /// write's, never as a scope is made: no request without a key pays
    /// for it; and once a token, kept with its claims while the token is
    /// ([`Verified`]). Bytes, not text: a key's caller in the 32 hex
    /// digits of these made the `_idempotency` row of a keyed write past
    /// the 64 bytes its record is begun in ([`crate::idempotent`]).
    pub fn authority(&self) -> &[u8; AUTHORITY_LEN] {
        let verified = &self.roles.0;
        verified
            .authority
            .get_or_init(|| self.authority_of(verified))
    }

    /// [`Self::authority`] of `claims`, worked out.
    #[cold]
    fn authority_of(&self, claims: &[(String, Value)]) -> [u8; AUTHORITY_LEN] {
        let mut text = String::new();
        for name in &self.lines.authority {
            fennec_core::json::escape_into(&mut text, name);
            match claims.iter().find(|(k, _)| k == name) {
                Some((_, v)) => {
                    text.push('=');
                    fennec_core::json::value_into(&mut text, v);
                }
                None => text.push('!'),
            }
            text.push('\n');
        }
        let digest = crate::crypto::sha256(text.as_bytes());
        let mut out = [0u8; AUTHORITY_LEN];
        out.copy_from_slice(&digest[..AUTHORITY_LEN]);
        out
    }

    /// Whether the token holds a `sub` that is no text -- a number, a bool,
    /// a list or an object -- which names no subject ([`Self::subject`]):
    /// RFC 7519 makes `sub` a StringOrURI. A refusal needing a subject says
    /// so, since "no subject" sent a token holding `"sub": 42` looking for
    /// a claim it had. The token is taken as before, its rules reading the
    /// claim as it holds it.
    pub fn sub_not_text(&self) -> bool {
        let sub = self.roles.0.iter().find(|(k, _)| k == "sub");
        sub.is_some_and(|(_, v)| !matches!(v, Value::Text(_) | Value::Null))
    }

    /// Whether a `call` line grants the token's roles the statement `name`:
    /// the statements MCP lists for it as `call_<name>` tools.
    pub fn may_call(&self, name: &str) -> bool {
        self.grants(&self.lines.calls, name)
    }

    /// Whether a `wake` line grants the token's roles waking the statement
    /// bound to writes named `name`: what [`Check::waking`] asks of each
    /// binding a write of the token's wakes, and [`judge_call`] of each a
    /// call's body may.
    pub fn may_wake(&self, name: &str) -> bool {
        self.grants(&self.lines.wakes, name)
    }

    /// Whether `line` -- one of the policy's `call` or `wake` lines --
    /// grants the token: a line with no role grants every token, one with
    /// a role a token holding it in the claim the server reads roles from,
    /// as a rule's `for` is asked ([`Access::scope`]). Asked as a grant
    /// is, never as the scope is made ([`Lines`]).
    fn granted(&self, line: &CallLine) -> bool {
        let Some(role) = line.role.as_deref() else {
            return true;
        };
        let (claims, claim) = &self.roles;
        match (claims.iter().find(|(k, _)| k == claim.as_ref())).map(|(_, v)| v) {
            Some(Value::Text(r)) => r == role,
            Some(Value::List(l)) => l.iter().any(|v| v.as_text() == Some(role)),
            _ => false,
        }
    }

    /// Whether one of `lines` names `name` and grants the token
    /// ([`Self::granted`]).
    fn grants(&self, lines: &[CallLine], name: &str) -> bool {
        (lines.iter()).any(|c| c.names.iter().any(|n| n == name) && self.granted(c))
    }

    /// The statements `lines` grant the token, in the policy's order, as a
    /// JSON list, each one `held` keeps: `/_whoami`'s `calls` and `wakes`.
    /// One body for both lists, `held` behind a pointer: a generic's two
    /// copies were 0.3 KB more of `fennec-server`.
    fn granted_into(&self, out: &mut String, lines: &[CallLine], held: &dyn Fn(&str) -> bool) {
        out.push('[');
        let mut first = true;
        for name in lines
            .iter()
            .filter(|c| self.granted(c))
            .flat_map(|c| &c.names)
            .filter(|n| held(n))
        {
            if !std::mem::take(&mut first) {
                out.push(',');
            }
            fennec_core::json::escape_into(out, name);
        }
        out.push(']');
    }

    /// The first collection `body` updates or deletes in that an
    /// `append-only` line holds: what no scoped token does, through a
    /// call, a statement bound to its writes or otherwise.
    fn reshapes<'b>(&self, body: &'b [Statement]) -> Option<&'b str> {
        body.iter().find_map(|st| {
            let (Statement::Update { collection, .. } | Statement::Delete { collection, .. }) = st
            else {
                return None;
            };
            let held = (self.lines.append_only.iter()).any(|a| a == "*" || a == collection);
            held.then_some(collection.as_str())
        })
    }

    /// Whether the token's writes may wake the statement bound to writes
    /// `name`, whose statements are `body`: a `wake` line grants it to the
    /// token's roles, and its body updates or deletes in no `append-only`
    /// collection, since `append-only` binds every scoped token. Refused
    /// (403) naming no binding -- an ungranted statement is no name to a
    /// token -- and the audit's line names it ([`crate::audit::unwoken`]),
    /// for the operator writing the grant.
    fn held_from(&self, name: &str, body: &[Statement]) -> Result<()> {
        if !self.may_wake(name) {
            crate::audit::unwoken(name, "no `wake` line grants it to the token");
            return Err(denied(
                "the write would wake a statement bound to it that no `wake` line grants this \
                 token: nothing was written"
                    .into(),
            ));
        }
        if self.reshapes(body).is_some() {
            crate::audit::unwoken(name, "it updates or deletes in an append-only collection");
            return Err(denied(
                "the write would wake a statement bound to it that updates or deletes in an \
                 append-only collection, which no scoped token's write does: nothing was written"
                    .into(),
            ));
        }
        Ok(())
    }

    /// The token's claims, as a call it makes is bound with them: MCP holds
    /// a statement's tool to the claims it declares before listing it.
    pub fn claims(&self) -> &[(String, Value)] {
        &self.roles.0
    }

    /// When the token's `exp` passes, in milliseconds since the epoch;
    /// `None` for a token that names none (`--jwt-require-exp off`). A
    /// request is checked as it comes, so one held open -- a subscription
    /// -- is ended here, or it outlived its token: a stream opened two
    /// seconds before `exp` still delivered a change written four after,
    /// while the token's own `get` was 401.
    pub fn expires_ms(&self) -> Option<u64> {
        self.expires
    }

    /// Whether the token may reach tenant `name` on a `--dir` node: its
    /// tenant claim names it, or it names none and the node takes unbound
    /// tokens. The tenant comes from the path and each tenant is a file of
    /// its own, but the policy is the node's: without this a token minted
    /// for one tenant read every other whose rows its filter matched.
    pub fn reaches(&self, name: &str) -> std::result::Result<(), &'static str> {
        match &self.tenants {
            Some(names) if names.iter().any(|n| n == name) => Ok(()),
            Some(names) if names.is_empty() => Err("this token's tenant claim names no tenant"),
            Some(_) => Err("this token is for another tenant"),
            None if self.unbound => Ok(()),
            None => Err("this token names no tenant, and this node serves tenants"),
        }
    }

    /// What the token may do, as `/_whoami` answers it: its `sub`, the
    /// roles its role claim holds, the tenants its claim names, and each
    /// rule that applies to it -- the
    /// collection, the grants, the fields an update may change, the fields
    /// a read shows and the rows, the filter as the policy writes it. A
    /// token is shown its own rules and no other's: a rule for a role it
    /// does not hold, or naming a claim it lacks, never became one of its
    /// own. `calls` are those it can call in `db`: a statement there that a
    /// caller calls, since a grant naming one it lacks -- or one bound to
    /// writes, scheduled or a hook's, which run by themselves -- is a
    /// missing statement's 404 to it ([`judged`]). Where no database is
    /// asked, a tenant node's root, they are the lines' grants.
    pub fn summary_into(&self, out: &mut String, db: Option<&Database>) {
        use fennec_core::json::escape_into;
        out.push_str("\"sub\":");
        match &self.subject {
            Some(s) => escape_into(out, s),
            None => out.push_str("null"),
        }
        // The roles a rule's `for` was asked of, from the claim the server
        // reads them from: the studio showed the token's own `role`, which
        // under `--jwt-role-claim` is a claim like any other.
        out.push_str(",\"roles\":[");
        let (claims, name) = &self.roles;
        let held = claims
            .iter()
            .find(|(k, _)| k == name.as_ref())
            .map(|(_, v)| v);
        let roles: &[Value] = match held {
            Some(Value::List(l)) => l,
            Some(v @ Value::Text(_)) => std::slice::from_ref(v),
            _ => &[],
        };
        let mut first = true;
        for role in roles
            .iter()
            .filter_map(Value::as_text)
            .filter(|r| !r.is_empty())
        {
            if !std::mem::take(&mut first) {
                out.push(',');
            }
            escape_into(out, role);
        }
        out.push_str("],\"tenants\":");
        texts_into(out, self.tenants.as_deref());
        out.push_str(",\"unbound\":");
        out.push_str(if self.unbound { "true" } else { "false" });
        out.push_str(",\"append_only\":");
        texts_into(out, Some(&self.lines.append_only));
        out.push_str(",\"calls\":");
        let callable =
            |n: &str| db.is_none_or(|db| db.statements().get(n).is_some_and(|s| s.called()));
        self.granted_into(out, &self.lines.calls, &callable);
        out.push_str(",\"wakes\":");
        self.granted_into(out, &self.lines.wakes, &|_| true);
        out.push_str(",\"rules\":[");
        for (i, r) in self.rules.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"collection\":");
            escape_into(out, r.collection.as_deref().unwrap_or("*"));
            out.push_str(",\"grants\":[");
            let names = [
                (READ, "read"),
                (INSERT, "insert"),
                (UPDATE, "update"),
                (DELETE, "delete"),
                (EXPIRED, "expired"),
            ];
            let granted = names.iter().filter(|(bit, _)| r.ops & bit != 0);
            for (k, (_, name)) in granted.enumerate() {
                if k > 0 {
                    out.push(',');
                }
                escape_into(out, name);
            }
            out.push_str("],\"fields\":");
            texts_into(out, r.fields.as_deref());
            out.push_str(",\"read_fields\":");
            texts_into(out, r.read_fields.as_deref());
            out.push_str(",\"rows\":");
            match &r.text {
                Some(t) => escape_into(out, t),
                None => out.push_str("null"),
            }
            out.push('}');
        }
        out.push(']');
    }

    /// Whether `collection` is `append-only` in the policy.
    fn append_only(&self, collection: &str) -> bool {
        (self.lines.append_only.iter()).any(|a| a == "*" || a == collection)
    }

    /// `None`: no access. `Some(None)`: every row. `Some(Some(f))`: the rows
    /// `f` matches -- the filters of the rules granting `op`, any of them,
    /// a transition's by what the row before can answer of it.
    fn filter(&self, collection: &str, op: u8) -> Option<Option<Expr>> {
        if op & (UPDATE | DELETE) != 0 && self.append_only(collection) {
            return None;
        }
        granted(&self.rules, collection, op)
    }

    /// What [`Self::filter`] would answer, without making the filter:
    /// `None` no access, `Some(false)` every row, `Some(true)` rows a
    /// filter picks. Asked where only that is wanted: a `get` made the
    /// filter twice, once to AND it in and once to see that there was one,
    /// and a rule holding a claim to its kind (`kind_held`) copied two
    /// comparisons more each time.
    fn filtered(&self, collection: &str, op: u8) -> Option<bool> {
        if op & (UPDATE | DELETE) != 0 && self.append_only(collection) {
            return None;
        }
        let mut granting = self
            .rules
            .iter()
            .filter(|r| r.ops & op != 0 && r.covers(collection));
        let first = granting.next()?;
        Some(first.picks() && granting.all(Bound::picks))
    }

    /// Each reaching rule's inner `get`s held to the token's read rules on
    /// the collection each reads, at any depth -- the rules there may read
    /// further, which the ring check at startup bounds -- so that each is
    /// the `get` the token itself would send, answered under the lock that
    /// runs a statement ([`Self::bound`]). A collection no rule lets the
    /// token read gives none of its rows, as PostgreSQL's row security
    /// gives a policy's subquery none of a table no policy grants: refused
    /// as missing, as the token's own `get` of it is, it would fail every
    /// read of `positions` over a collection the token is not to know of.
    /// Done once a token, from the rules as bound to its claims, and as
    /// bound for an odd number of `not`s (`negated`, beside each), which a
    /// `get` under `not ... in` is held to ([`hold`]).
    fn held(rules: &mut [Bound], negated: Vec<Option<Held>>) {
        let read: Vec<Bound> = rules.to_vec();
        let mut unread = read.clone();
        for (r, n) in unread.iter_mut().zip(negated) {
            if n.is_some() {
                r.filter = n;
            }
        }
        for r in rules.iter_mut().filter(|r| r.reaches) {
            let mut filter = r.take_filter();
            if let Some(f) = &mut filter {
                hold(&read, &unread, f, true);
            }
            // A transition picks by what its row before can answer, its
            // inner `get`s held as the filter's are.
            if r.transition {
                r.before = filter
                    .clone()
                    .and_then(|f| relaxed(f, &|name| name.starts_with(NEW)))
                    .map(Held::Token);
            }
            r.filter = filter.map(Held::Token);
        }
    }

    /// The token as `stmts` run over `db`, under the lock the caller holds
    /// on it: each rule of a collection the statements read or write that
    /// reads another collection, its inner `get`s answered there as the
    /// `in` lists they are ([`answer`]) -- so that a statement's filters
    /// hold lists the engine reads as any other, and a written document is
    /// tested by them where no query can run ([`Check`]), and a row is
    /// shown the fields the rules admitting it name ([`Self::shown`]),
    /// where unanswered a rule admits no row it is asked of alone. A read
    /// `/batch` is bound once for all its statements, under its one lock.
    /// Rules of other
    /// collections are left as they are: answered for every statement, a
    /// customer's rule over `positions` would read `orders` for each of
    /// their reads of `orders` itself. A `/batch` answers them for each
    /// statement, under the lock it holds through all of them: the one
    /// before may have changed what an inner `get` reads -- a claim, then
    /// the courier followed.
    pub fn bound(&self, db: &Database, stmts: &[&Statement]) -> Result<Scope> {
        let mut touched = Vec::new();
        for stmt in stmts {
            statement_reads(stmt, &mut touched);
        }
        self.bound_over(db, &touched)
    }

    /// [`Self::bound`] for the rules of `collections`.
    pub fn bound_over(&self, db: &Database, collections: &[&str]) -> Result<Scope> {
        let mut rules = Vec::with_capacity(self.rules.len());
        for r in &self.rules {
            let here = r.reaches
                && r.collection
                    .as_deref()
                    .is_some_and(|c| collections.contains(&c));
            if !here {
                rules.push(r.clone());
                continue;
            }
            let mut filter = r.filter().cloned();
            if let Some(f) = &mut filter {
                answer(db, f, r)?;
            }
            // What a transition asks of the row before is its filter's,
            // read off the answer rather than answered again.
            let before = match r.transition {
                true => filter
                    .clone()
                    .and_then(|f| relaxed(f, &|name| name.starts_with(NEW))),
                false => None,
            };
            // Field by field: `..r.clone()` copied the filter once more.
            rules.push(Bound {
                collection: r.collection.clone(),
                ops: r.ops,
                fields: r.fields.clone(),
                read_fields: r.read_fields.clone(),
                values: Vec::new(),
                filter: filter.map(Held::Token),
                before: before.map(Held::Token),
                transition: r.transition,
                text: r.text.clone(),
                reaches: false,
                reads_out: r.reads_out,
            });
        }
        Ok(Scope {
            subject: self.subject.clone(),
            expires: self.expires,
            reaching: rules.iter().any(|r| r.reaches),
            rules,
            tenants: self.tenants.clone(),
            unbound: self.unbound,
            lines: Arc::clone(&self.lines),
            fielded: self.fielded,
            runs: self.runs.copied(),
            roles: (Arc::clone(&self.roles.0), Arc::clone(&self.roles.1)),
        })
    }

    /// Whether the token may read `collection` at all: a rule granting
    /// `read` there, its filter not made -- every scoped write asks.
    pub fn readable(&self, collection: &str) -> bool {
        self.rules
            .iter()
            .any(|r| r.ops & READ != 0 && r.covers(collection))
    }

    /// Whether any rule grants the token anything on `collection`: one
    /// none does does not exist for it, a REST path naming it answered so
    /// whatever its route said (`path_refusal`).
    pub fn known(&self, collection: &str) -> bool {
        self.rules
            .iter()
            .any(|r| r.ops != 0 && r.covers(collection))
    }

    /// Why the token may not `what` in `collection`: it does not exist for
    /// a token granted nothing there.
    fn refused(&self, collection: &str, what: &str) -> Error {
        if !self.known(collection) {
            return Error::NotFound(format!("collection `{collection}`"));
        }
        denied(format!("this token may not {what} `{collection}`"))
    }

    /// Whether the token may do in `collection` what a REST request of
    /// `method` does there -- read it, or write it -- its refusal as the
    /// statement it makes gets it: asked of the rules alone, for a request
    /// refused before they were (`crate::path_refusal`).
    pub(crate) fn may(&self, collection: &str, method: crate::http::Method) -> Result<()> {
        use crate::http::Method;
        let op = match method {
            Method::Post => INSERT,
            Method::Patch | Method::Put => UPDATE,
            Method::Delete => DELETE,
            _ if self.readable(collection) => return Ok(()),
            _ => return Err(self.refused(collection, "read")),
        };
        self.writable(collection, op).map(drop)
    }

    /// The read filter of `collection`, ANDed in before `filter`, which is
    /// asked of a row only once the rules passed it ([`and`]); a collection
    /// the token is granted nothing on does not exist for it.
    pub fn restrict(&self, collection: &str, filter: Option<Expr>) -> Result<Option<Expr>> {
        let f = self
            .filter(collection, READ)
            .ok_or_else(|| self.refused(collection, "read"))?;
        and_held(f, filter)
    }

    /// A subscription's filter as its stream reads it: each inner `get` of
    /// the subscriber's `shape` held to the read rules as a statement's is
    /// ([`Self::select`]), then the collection's read filter ANDed in
    /// ([`Self::restrict`]). Held to `restrict` alone, `GET
    /// /notes/changes?where=t in (get secrets select key)` read every row
    /// of `secrets` -- a collection the token is granted nothing on, the
    /// server's own, or rows its rules keep from it -- and streamed the
    /// notes whatever was there matched, where `/query`'s `get` of the same
    /// was refused as a missing collection.
    pub fn subscribed(&self, collection: &str, mut shape: Option<Expr>) -> Result<Option<Expr>> {
        self.inner(&mut shape, &[])?;
        self.restrict(collection, shape)
    }

    /// Every level of the query held to the token's read rules: its own
    /// filter, each `lookup` level's, and each inner `get` of an `in (get
    /// ...)` in any of them -- which reads its collection as any `get`
    /// does, so a token that may not read a row there learns nothing of
    /// it through the list it would have made.
    ///
    /// `mask` takes what the answer's rows must not show, where a rule
    /// names the fields it shows; `None` for an inner `get`, whose column
    /// is a list rather than rows.
    fn select(
        &self,
        mut sel: Select,
        params: &[Value],
        mask: Option<&mut Option<fields::Mask>>,
    ) -> Result<Select> {
        // A SQL join's probe, the engine's reading of it once its list
        // passes the bound, hangs a level off the rows that the masks made
        // below for the list's one level would not reach: a token's join
        // is held to the list's bound.
        if let Some(f) = &mut sel.flat {
            f.probe = false;
        }
        // A SQL join's tables, each held to the read rules whether the
        // reading reads it or not: a LEFT JOIN's `on` the reading leaves
        // out makes no inner `get` for the rules to reach, and the engine's
        // check of the join's names told a token granted nothing on
        // `orders` its columns -- `o.dropoff` answered, `o.nosuch` refused
        // naming them -- where `orders` does not exist for it.
        if let Some(n) = sel.flat.as_ref().and_then(|f| f.names.as_deref()) {
            for (_, c) in &n.tables {
                if self.filtered(c, READ).is_none() {
                    return Err(self.refused(c, "read"));
                }
            }
        }
        // The statement's own inner `get`s first: once a rule's filter stands
        // beside them, one it holds is the policy's, held already
        // ([`Self::held`]), and not the caller's. Asked after, `get kids where
        // note = 1` was refused for a field of `teams` the statement does not
        // name, read by the rule that shows `note`.
        sel.each_filter_mut(&mut |_, filter| self.inner(filter, params))?;
        // Most lists are fields alone, and nothing groups.
        let plain = sel.computed.is_empty() && sel.aggregate.is_empty();
        if !(plain && sel.group.is_empty() && sel.having.is_none() && sel.lookup.is_none()) {
            self.inner_lists(&sel, params)?;
        }
        // What a rule withholds is held out of what the statement does
        // with it before the rules are ANDed in, which read it as they must.
        if self.fielded {
            let m = fields::hold(self, &mut sel, params, mask.is_none())?;
            if let Some(mask) = mask {
                *mask = m;
            }
        }
        sel.each_filter_mut(&mut |collection, filter| {
            let f = self.reaping(collection, filter.take())?;
            *filter = self.restrict(collection, f)?;
            Ok(())
        })?;
        // A `match` held to some of the rows is scored over the rows its
        // filter selects, not the collection: BM25's statistics over every
        // row told a user how many rows it could not read held a word --
        // alice's own memo scored 9.87, and 4.79 once bob had written 200
        // private ones holding it.
        let held = self.filtered(&sel.collection, READ) == Some(true);
        if let Some(m) = sel.matcher.as_mut().filter(|_| held) {
            m.within = true;
        }
        Ok(sel)
    }

    /// `filter`, and where it asks `expired()` the filters of the rules
    /// granting `expired` ANDed in: a token reads, changes or deletes the
    /// rows past their time only by a grant naming them, beside the one
    /// its statement needs anyway.
    fn reaping(&self, collection: &str, filter: Option<Expr>) -> Result<Option<Expr>> {
        if !filter.as_ref().is_some_and(Expr::asks_expired) {
            return Ok(filter);
        }
        match self.filter(collection, EXPIRED) {
            Some(f) => and_held(f, filter),
            None if !self.known(collection) => Err(self.refused(collection, "read")),
            None => Err(denied(format!(
                "this token may not read the rows of `{collection}` past their time: \
                 that is the `expired` grant's"
            ))),
        }
    }

    /// [`Self::inner_held`] of what `sel` lists, groups by and holds its groups
    /// to, its levels' too.
    fn inner_lists(&self, sel: &Select, params: &[Value]) -> Result<()> {
        for c in sel.computed.iter().chain(&sel.aggregate) {
            self.inner_held(&c.expr, params)?;
        }
        for e in sel.group.iter().chain(&sel.having) {
            self.inner_held(e, params)?;
        }
        for l in sel.lookup.iter().flat_map(|l| l.chain()) {
            for e in l.list_exprs() {
                self.inner_held(e, params)?;
            }
        }
        Ok(())
    }

    /// Each inner `get` in `e`, which is no filter, held to the read rules as one
    /// in a filter is ([`Self::inner`]). The engine answers none there, and
    /// refuses it at the first row that comes to it -- but its kinds are asked
    /// before, of the statement as it was sent (`kinds_held`), and told a token
    /// that may read `notes` alone that there is a `pay`, and what its field
    /// holds: `title in (get pay select amount) as c` was refused naming an int,
    /// and over a collection nobody has as any inner `get` there is.
    #[inline]
    fn inner_held(&self, e: &Expr, params: &[Value]) -> Result<()> {
        match e.has_subquery() {
            true => self.inner(&mut Some(e.clone()), params),
            false => Ok(()),
        }
    }

    /// Each inner `get` in `filter` held to the read rules
    /// ([`Self::select`]), and the tree that holds them to the limit.
    fn inner(&self, filter: &mut Option<Expr>, params: &[Value]) -> Result<()> {
        let Some(f) = filter else {
            return Ok(());
        };
        let mut held = false;
        f.each_subquery_mut(&mut |e| {
            if let Expr::InSelect(_, sel) = e {
                **sel = self.select(std::mem::take(&mut **sel), params, None)?;
                held = true;
            }
            Ok(())
        })?;
        // Each inner `get` was held to the limit as if it stood at the
        // top, its rules ANDed in, and stands under its `in`: the tree
        // around it is measured again, whether or not rules are ANDed over
        // it next ([`and_held`]) -- a collection read whole ANDs none, and
        // `get logs where not ... n in (get notes ...)`, 512 levels as
        // written, left the rewrite 516 levels deep.
        match held && f.depth() > MAX_EXPR_DEPTH {
            true => Err(too_deep()),
            false => Ok(()),
        }
    }

    /// The rows of `collection` the token may `op` -- an insert's
    /// documents, as written, an update's before and after, a delete's --
    /// or why it may not. An update and a delete find their rows by a
    /// filter, so they are of rows the token may read, as PostgreSQL's
    /// need `SELECT` beside them; an insert needs no read.
    fn writable(&self, collection: &str, op: u8) -> Result<Option<Expr>> {
        let verb = match op {
            INSERT => "insert into",
            UPDATE => "update rows of",
            _ => "delete rows of",
        };
        if op != INSERT {
            if !self.readable(collection) {
                return Err(self.refused(collection, verb));
            }
            if self.append_only(collection) {
                return Err(denied(format!(
                    "`{collection}` is append-only: a scoped token inserts into it, and \
                     neither updates nor deletes its rows"
                )));
            }
        }
        self.filter(collection, op)
            .ok_or_else(|| self.refused(collection, verb))
    }

    /// Whether no rule granting this token `update` on `collection` lets it
    /// change every field: what [`Self::assignable`] asks before it reads what
    /// is assigned, and a REST request's refusal before its body is read again.
    pub(crate) fn lists_sets(&self, collection: &str) -> bool {
        let here = |r: &&Bound| r.ops & UPDATE != 0 && r.covers(collection);
        !self.rules.iter().filter(here).any(|r| r.fields.is_none())
    }

    /// Whether every field `set` assigns -- a `set`'s, an upsert's `else
    /// set` -- is one a rule granting this token `update` on `collection`
    /// names, a rule naming none naming every field; or the 403 naming the
    /// first that is not, before any row is read. Judged by the rows alone
    /// ([`Self::overwrites`]), such a field was refused over a row a rule
    /// admits and passed over one no rule does, which the `set` never
    /// found: wickfen's bell, granted `update(settled_seq,
    /// settled_history) where phase = "over"`, set `round` on a match in
    /// play and was answered 200, nothing written, and on an over match
    /// 403 -- the refusal told by the row's state. PostgreSQL's column
    /// privileges refuse `UPDATE ... SET` of a column not granted the same
    /// way, whatever the rows and whatever the value. A path (`meta.x`)
    /// is its field's; a field some rule names is still judged by each row
    /// it changes, a value it already holds changing nothing.
    pub(crate) fn assignable(&self, collection: &str, set: &[(String, Expr)]) -> Result<()> {
        if !self.lists_sets(collection) {
            return Ok(());
        }
        let here = |r: &&Bound| r.ops & UPDATE != 0 && r.covers(collection);
        let named = |key: &str| {
            let field = key.split_once('.').map_or(key, |(f, _)| f);
            self.rules.iter().filter(here).any(|r| {
                r.fields
                    .as_ref()
                    .is_some_and(|fs| fs.iter().any(|f| f == key || f == field))
            })
        };
        match set.iter().find(|(key, _)| !named(key)) {
            Some((key, _)) => Err(denied(format!(
                "this token may not change `{key}` in `{collection}`"
            ))),
            None => Ok(()),
        }
    }

    /// A write's rules `f`, with the read rules ANDed in when it answers
    /// its rows (`returning`) -- the statement's own filter going after
    /// both ([`and`]) -- what a write hands back being a read, as
    /// PostgreSQL's `RETURNING` is held to the `SELECT` policies.
    /// `writable` asked that a read rule exists; an update rule wider than
    /// the read one would otherwise answer rows the token cannot `get`.
    ///
    /// A `del` answers its rows as they were, so the read rules are asked
    /// of them as they stand. A `set` answers them as it wrote them, and a
    /// term of the read rules over a field it writes is asked of the row
    /// after, not before ([`Self::answerable`]): asked before, a courier --
    /// who reads the orders they carry -- claiming a ready order with
    /// `returning *` picked nothing and wrote nothing, where the same
    /// claim without it took the order.
    fn returning(
        &self,
        collection: &str,
        pick: &Option<Box<Pick>>,
        set: Option<&[(String, Expr)]>,
        f: Option<Expr>,
    ) -> Option<Expr> {
        if !pick.as_ref().is_some_and(|p| p.returning.is_some()) {
            return f;
        }
        let read = self.filter(collection, READ).flatten();
        match (set, read) {
            (Some(set), Some(read)) => and(f, Self::answerable(read, set)),
            (_, read) => and(f, read),
        }
    }

    /// The read rules `read` as a `set` writing `set` can be held to before
    /// it writes: each term over a field it assigns taken as passing
    /// ([`relaxed`]) -- the row as written answers those, through
    /// [`Check`]'s `answering`, and one it does not admit refuses the
    /// statement (403) rather than being written and left out of the
    /// answer. The terms over the fields it leaves alone are what they will
    /// be after, and pass over a row the token will not be able to read
    /// whatever the `set` writes, as a `get` passes it over.
    fn answerable(read: Expr, set: &[(String, Expr)]) -> Option<Expr> {
        // A path is its field's: `meta.owner` is written by `{meta: ...}`.
        fn field(name: &str) -> &str {
            name.split('.').next().unwrap_or(name)
        }
        relaxed(read, &|name| {
            set.iter().any(|(k, _)| field(k) == field(name))
        })
    }

    /// The statement as this token may run it, or why it may not.
    pub fn rewrite(&self, stmt: Statement) -> Result<Statement> {
        self.rewrite_with(stmt, &[], &mut None)
    }

    /// [`Self::rewrite`] with the statement's parameters, and in `mask`
    /// what its answer must not show ([`Self::shown`]): `None` where it
    /// shows all it holds -- a token none of whose rules name fields, a
    /// statement answering no rows, or only fields every row shows. The
    /// mask goes out beside the statement, not with it: a `Statement` is a
    /// kilobyte, and returned in a pair it was copied twice more, a scoped
    /// `set` in process 1 990 -> 2 060 ns with no field list anywhere.
    pub fn rewrite_with(
        &self,
        stmt: Statement,
        params: &[Value],
        mask: &mut Option<fields::Mask>,
    ) -> Result<Statement> {
        Ok(match stmt {
            Statement::Select(sel) => Statement::Select(self.select(sel, params, Some(mask))?),
            // A plan counts what an index chose before the rules held it --
            // `filter: the hash index on email, 1 rows` of a row the token
            // may not read -- and which index it names is a comparison of
            // two such counts: the planner takes the smaller set, so under
            // `owner = $jwt.sub` it named `email`'s exactly where no row
            // held the address. Counts held back would leave that. Held to
            // the rules first, so that a collection the token is granted
            // nothing on is missing here as for its `get`, then refused.
            Statement::Explain(sel) => {
                self.select(sel, params, Some(&mut None))?;
                return Err(denied(
                    "`explain` is the server token's: a plan counts rows this token's rules \
                     hide from it"
                        .into(),
                ));
            }
            Statement::Put {
                collection,
                mut docs,
                docs_param,
                insert,
                if_absent,
                else_set,
                require,
                mut pick,
            } => {
                // `scoped()` writes a parameter's documents in first, so
                // that each is held to the rules below.
                if docs_param.is_some() {
                    return Err(denied(
                        "a scoped token's documents are read before it writes them".into(),
                    ));
                }
                let f = self.writable(&collection, INSERT)?;
                // An upsert sets the row holding the value as `set` would:
                // the token updates as well as inserts, and the row it sets
                // is one it may update (`Check::before_overwrite`).
                if let Some(set) = &else_set {
                    self.writable(&collection, UPDATE)?;
                    self.assignable(&collection, set)?;
                    for (_, e) in set {
                        self.inner_held(e, params)?;
                    }
                }
                if self.fielded {
                    let set = (else_set.as_deref(), true);
                    *mask = fields::write(self, &collection, &mut None, set, &mut pick, params)?;
                }
                let mut pins = Vec::new();
                if let Some(f) = &f {
                    pinned(f, &mut pins);
                }
                for doc in &mut docs {
                    if doc.iter().any(|(k, _)| k == "id") {
                        return Err(denied(
                            "a scoped token puts new documents, without `id`; it changes \
                             existing ones with `set`"
                                .into(),
                        ));
                    }
                    for (field, v) in &pins {
                        if !gives(doc, field, params) {
                            doc.push((field.clone(), Expr::Lit(v.clone())));
                        }
                    }
                }
                // An insert stays one: made a put here, it would write over.
                Statement::Put {
                    collection,
                    docs,
                    docs_param,
                    insert,
                    if_absent,
                    else_set,
                    require,
                    pick,
                }
            }
            // `require` counts the rows the token's filter let it write, and
            // `order` and `limit` pick among those alone: a worker's token
            // claims only the jobs its rules let it update.
            Statement::Update {
                collection,
                set,
                mut filter,
                require,
                mut pick,
            } => {
                let f = self.writable(&collection, UPDATE)?;
                self.assignable(&collection, &set)?;
                for (_, e) in &set {
                    self.inner_held(e, params)?;
                }
                self.inner(&mut filter, params)?;
                if self.fielded {
                    let s = (Some(&set[..]), false);
                    *mask = fields::write(self, &collection, &mut filter, s, &mut pick, params)?;
                }
                let filter = self.reaping(&collection, filter)?;
                // The rules first: no term of the statement's is asked of a
                // row they keep from it ([`and`]).
                let rules = self.returning(&collection, &pick, Some(&set), f);
                Statement::Update {
                    filter: and_held(rules, filter)?,
                    collection,
                    set,
                    require,
                    pick,
                }
            }
            Statement::Delete {
                collection,
                mut filter,
                require,
                mut pick,
            } => {
                let f = self.writable(&collection, DELETE)?;
                self.inner(&mut filter, params)?;
                if self.fielded {
                    let s = (None, false);
                    *mask = fields::write(self, &collection, &mut filter, s, &mut pick, params)?;
                }
                let filter = self.reaping(&collection, filter)?;
                let rules = self.returning(&collection, &pick, None, f);
                Statement::Delete {
                    filter: and_held(rules, filter)?,
                    collection,
                    require,
                    pick,
                }
            }
            Statement::ListCollections => Statement::ListCollections,
            Statement::Describe(name) => {
                if !self.readable(&name) {
                    return Err(Error::NotFound(format!("collection `{name}`")));
                }
                Statement::Describe(name)
            }
            // A statement's text and what it depends on are the server's
            // token's: a scoped token is told what it may call by
            // `/_whoami`, and a name is answered as one no database holds.
            Statement::ListStatements => {
                return Err(denied(
                    "a scoped token is told the statements it may call by /_whoami".into(),
                ))
            }
            Statement::DescribeStatement(name) => {
                return Err(Error::NotFound(format!("statement `{name}`")))
            }
            // A call passes where a `call` line grants its name -- an
            // ungranted name answered as a missing one, so a name tried
            // says nothing -- bound to the token's claims, never to `as`.
            // Its body then runs with no scope installed ([`run_as`]): the
            // statement's text is its authority, its answer not masked by
            // the caller's field lists. A definition and a drop are schema
            // changes, refused below.
            Statement::Call(mut c) => {
                if !self.may_call(&c.name) {
                    return Err(Error::NotFound(format!("statement `{}`", c.name)));
                }
                if c.claims.is_some() {
                    return Err(denied(
                        "`as` names the claims the server's token calls with: a scoped token \
                         calls as itself"
                            .into(),
                    ));
                }
                let claims = self.roles.0.iter();
                let claims = claims.map(|(k, v)| (k.clone(), Expr::Lit(v.clone())));
                c.claims = Some(fennec_core::named::Args::Named(claims.collect()));
                *mask = None;
                Statement::Call(c)
            }
            _ => {
                return Err(denied(
                    "a scoped token reads and writes documents; it changes no schema".into(),
                ))
            }
        })
    }

    /// Whether a rule granting the token `update` in `collection` is a
    /// transition: there an update's row after is judged with its row
    /// before, by [`Self::overwrites`], and not on its own.
    fn transitions(&self, collection: &str) -> bool {
        self.rules
            .iter()
            .any(|r| r.transition && r.ops & UPDATE != 0 && r.covers(collection))
    }

    /// Whether the token may write `doc` over `old` in the collection
    /// `schema` describes, when a rule granting it `update` there names the
    /// fields it may change or is a transition: the fields that differ --
    /// a `set`'s, a `put`'s over an id, whatever route -- must all be one
    /// such rule's, a rule that also admits the change: a transition by
    /// being true of the row before and the row after together, any other
    /// by admitting the row before (`USING`) and after (`WITH CHECK`).
    /// Rules that name no fields reach every field, as before, so a policy
    /// with no field list and no transition judges nothing here: its rules
    /// widen each other, the row before one's and the row after another's,
    /// as PostgreSQL's permissive policies do. A transition never lends a
    /// half: true of the pair or not, it is not the before of one change
    /// and the after of another.
    ///
    /// A field in `guesses`, one the statement names and some row withholds
    /// ([`Self::guesses`]), is judged as one that differs over a row that
    /// withholds it: that the row holds the very value is what the token is not
    /// told.
    fn overwrites(
        &self,
        schema: &Schema,
        old: &Document,
        doc: &Document,
        guesses: &[String],
        registry: &Registry,
    ) -> Result<()> {
        let name = schema.name.as_str();
        let here = |r: &&Bound| r.ops & UPDATE != 0 && r.covers(name);
        if !self
            .rules
            .iter()
            .filter(here)
            .any(|r| r.fields.is_some() || r.transition)
        {
            return Ok(());
        }
        let ctx = EvalCtx {
            params: &[],
            registry,
            clock: None,
        };
        let guess = |f: &String| guesses.contains(f) && !self.shows(schema, old, f, &ctx);
        // Compared as their encodings: `==` takes -0.0 for 0.0.
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut changed = Vec::new();
        for (field, v) in &doc.fields {
            a.clear();
            b.clear();
            fennec_core::codec::encode_value(&mut a, v);
            fennec_core::codec::encode_value(&mut b, old.get(field).unwrap_or(&Value::Null));
            if a != b || guess(field) {
                changed.push(field.as_str());
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        let mut failed = Unanswered(None);
        let covers = |r: &Bound| {
            r.fields
                .as_ref()
                .is_none_or(|fs| changed.iter().all(|c| fs.iter().any(|f| f == c)))
        };
        let (mut before, mut after) = (false, false);
        for r in self.rules.iter().filter(here).filter(|r| covers(r)) {
            let Some(f) = r.filter() else {
                return Ok(());
            };
            if r.transition {
                // `new.` reads the row after, a bare name the row before.
                if failed.admits(over(f, schema, &[NEW], &mut Pair(old, doc, schema), &ctx)) {
                    return Ok(());
                }
                continue;
            }
            before = before || failed.admits(over(f, schema, &[], &mut Written(old, schema), &ctx));
            after = after || failed.admits(over(f, schema, &[], &mut Written(doc, schema), &ctx));
            if before && after {
                return Ok(());
            }
        }
        if let Some(e) = failed.0 {
            return Err(e);
        }
        // Name a field no rule lets it change, where there is one.
        let granted = |c: &&str| {
            self.rules
                .iter()
                .filter(here)
                .any(|r| r.fields.as_ref().is_none_or(|fs| fs.iter().any(|f| f == c)))
        };
        Err(denied(match changed.iter().find(|c| !granted(c)) {
            Some(field) => format!("this token may not change `{field}` in `{name}`"),
            None => format!(
                "this token may not change {} of that row of `{name}`",
                changed
                    .iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }))
    }

    /// Whether a rule granting `update` lets this token change each field of
    /// `guesses` that `old` withholds from it, asked before the write reads the
    /// row for the values it writes: a path into a field fails by what it meets
    /// on its way, naming its kind. Into one such a rule does let it change it is
    /// written as the row stands, and what it fails by there is told, to a token
    /// that may write over the whole of the field.
    fn unread(
        &self,
        schema: &Schema,
        old: &Document,
        guesses: &[String],
        registry: &Registry,
    ) -> Result<()> {
        let name = schema.name.as_str();
        let ctx = EvalCtx {
            params: &[],
            registry,
            clock: None,
        };
        let names = |r: &Bound, f: &String| r.fields.as_ref().is_none_or(|fs| fs.contains(f));
        let changes = |f: &String| {
            let mut failed = Unanswered(None);
            let mut granting = (self.rules.iter())
                .filter(|r| r.ops & UPDATE != 0 && r.covers(name) && names(r, f));
            granting.any(|r| {
                r.using().is_none_or(|u| {
                    failed.admits(over(u, schema, &[], &mut Written(old, schema), &ctx))
                })
            })
        };
        let mut withheld = guesses.iter().filter(|f| !self.shows(schema, old, f, &ctx));
        match withheld.find(|f| !changes(f)) {
            Some(f) => Err(denied(format!(
                "this token may not change `{f}` of that row of `{name}`"
            ))),
            None => Ok(()),
        }
    }

    /// Whether `doc`, as `op` would write it to `collection`, is one this
    /// token may write: an insert's by the rules granting `insert`, an
    /// update's by those granting `update`.
    ///
    /// The rules are asked one after another, as the `or` of their filters
    /// [`Self::filter`] makes would be, without making it, which copied
    /// each filter a write, twice an update: with that copy and
    /// [`Self::readable`]'s, a scoped `set`'s rules cost 2.2-2.9 us over
    /// the server token's in process, without them 1.6-1.9 (`make
    /// policy-bench`, in turns).
    fn admits(&self, schema: &Schema, op: u8, doc: &Document, registry: &Registry) -> Result<bool> {
        let name = schema.name.as_str();
        if op & (UPDATE | DELETE) != 0 && self.append_only(name) {
            return Ok(false);
        }
        let granting = || {
            self.rules
                .iter()
                .filter(move |r| r.ops & op != 0 && r.covers(name))
        };
        if granting().any(|r| !r.picks()) {
            return Ok(true);
        }
        let ctx = EvalCtx {
            params: &[],
            registry,
            clock: None,
        };
        let mut failed = Unanswered(None);
        for f in granting().filter_map(Bound::using) {
            if failed.admits(over(f, schema, &[], &mut Written(doc, schema), &ctx)) {
                return Ok(true);
            }
        }
        failed.0.map_or(Ok(false), Err)
    }
}

/// The first error a rule's filter failed with over a row written, kept
/// while the write's other rules are asked: a rule that cannot answer admits
/// nothing, and keeps nothing out that another admits. `* insert where
/// tenant = $jwt.tid` beside `events insert where kind = "click"` refused
/// every event, whose collection has no `tenant` ([`read`]), or took it by
/// which line stood first. It is the write's refusal where no rule admits
/// the row, so that a field misspelt is told of.
struct Unanswered(Option<Error>);

impl Unanswered {
    /// Whether a rule admits a row, by what its filter came to there.
    fn admits(&mut self, asked: Result<Value>) -> bool {
        match asked {
            Ok(v) => truthy(&v),
            Err(e) => {
                self.0.get_or_insert(e);
                false
            }
        }
    }
}

/// A document being written, read as the filter reads a stored one: a
/// field in a collation compares in it here too, and a `nocase` one by its
/// fold, or a token could write a row it would not be shown -- `owner =
/// $jwt.email` holding `Alice@x.com` reads a row of `alice@x.com`, and so
/// writes one.
struct Written<'a>(&'a Document, &'a Schema);

impl RowAccess for Written<'_> {
    fn id(&self) -> DocId {
        self.0.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        read(self.0, self.1, name)
    }
    fn text_order(&self, name: &str) -> fennec_core::collate::TextOrder {
        order_of(self.1, name)
    }
}

/// A field of `doc`, or a path into a json one, as a filter reads it off a
/// stored row: through [`Document::get`] alone, a rule's `meta.owner`
/// read `null` of every document written, and refused each. One `schema`
/// has none of is refused as a read under the rule is (404): read as
/// `null`, a rule denying by a field misspelt -- `ownr != 'ann'`, `lockd is
/// null` -- let in every row it was to keep out. The schema is asked only
/// where the document holds no value there, so that one holding it costs
/// what it did.
fn read(doc: &Document, schema: &Schema, name: &str) -> Result<Value> {
    if name == "id" {
        return Ok(Value::Int(doc.id as i64));
    }
    if let Some(v) = doc.at(name).filter(|v| !v.is_null()) {
        return Ok(v.clone());
    }
    match schema.field(name).is_some() || schema.path_of(name)?.is_some() {
        true => Ok(Value::Null),
        false => Err(Error::NotFound(format!(
            "field `{name}` in collection `{}`",
            schema.name
        ))),
    }
}

/// What `f`, a rule's filter, comes to over `at`, a row of a collection
/// declared `schema`, as the engine answers it of a row it reads: a list of
/// numbers beside a vector field is the `f32`s it writes
/// (`value::compared_vector`). A rule's is kept as written ([`rule`]), and a
/// vector is equal to no list: `v != [0, 0]` let in the rows it was to keep
/// out. A value worked out of a `nocase` or a collated field compares as the
/// field does (`Expr::ordered`): `coalesce(owner, '') = $jwt.email` shows a
/// row whose owner is that address in other letters, and so writes one.
/// `beside` is what a row beside it is read by, a transition's `new.`.
fn over(
    f: &Expr,
    schema: &Schema,
    beside: &[&str],
    at: &mut dyn RowAccess,
    ctx: &EvalCtx,
) -> Result<Value> {
    match read_over(f, schema, beside) {
        Some(f) => eval(&f, at, ctx),
        None => eval(f, at, ctx),
    }
}

/// `f` as [`over`] asks it of a row of `schema`, for a caller that asks it
/// of many and reads it once; `None` where that is as it is written, as
/// nearly every rule's is.
fn read_over(f: &Expr, schema: &Schema, beside: &[&str]) -> Option<Expr> {
    let read = vectored(f, schema);
    let said = read.as_ref().unwrap_or(f).ordered(schema, beside);
    said.or(read)
}

/// `e` with each such list its vector; `None` where it holds none, as nearly
/// every rule does.
fn vectored(e: &Expr, schema: &Schema) -> Option<Expr> {
    let read = |x: &Expr, v: &Expr| {
        let (Expr::Field(f), Expr::Lit(v @ Value::List(_))) = (x, v) else {
            return None;
        };
        let field = schema.field(f.strip_prefix(NEW).unwrap_or(f))?;
        let vector = matches!(field.ty, DataType::Vector(..));
        let read = vector.then(|| fennec_core::value::compared_vector(v));
        read.flatten().map(|v| Expr::Lit(Value::Vector(v)))
    };
    let either =
        |of: &dyn Fn(Box<Expr>, Box<Expr>) -> Expr, a: &Expr, b: &Expr, read: [Option<Expr>; 2]| {
            let or = |r: Option<Expr>, e: &Expr| Box::new(r.unwrap_or_else(|| e.clone()));
            let [x, y] = read;
            (x.is_some() || y.is_some()).then(|| of(or(x, a), or(y, b)))
        };
    let below = |a: &Expr, b: &Expr| [vectored(a, schema), vectored(b, schema)];
    // Asked before anything is made: every row a scoped token writes is asked of
    // its rules, and nearly none compares a list.
    let list = |e: &Expr| matches!(e, Expr::Lit(Value::List(_)));
    match e {
        Expr::And(a, b) => either(&Expr::And, a, b, below(a, b)),
        Expr::Or(a, b) => either(&Expr::Or, a, b, below(a, b)),
        Expr::Not(a) => vectored(a, schema).map(|a| Expr::Not(Box::new(a))),
        Expr::Cmp(op, a, b) if list(a) || list(b) => {
            either(&|a, b| Expr::Cmp(*op, a, b), a, b, [read(b, a), read(a, b)])
        }
        Expr::In(x, items) if items.iter().any(|i| read(x, i).is_some()) => {
            let read = |i: &Expr| read(x, i).unwrap_or_else(|| i.clone());
            Some(Expr::In(x.clone(), items.iter().map(read).collect()))
        }
        _ => None,
    }
}

fn order_of(schema: &Schema, name: &str) -> fennec_core::collate::TextOrder {
    let field = name.split('.').next().unwrap_or(name);
    schema
        .field(field)
        .map_or(fennec_core::collate::TextOrder::BYTES, |f| f.text_order())
}

/// The row before a write and the row it leaves, as a transition reads
/// them: `new.<field>` the row after, a bare name the row before, each in
/// its field's collation as [`Written`] reads one.
struct Pair<'a>(&'a Document, &'a Document, &'a Schema);

impl RowAccess for Pair<'_> {
    fn id(&self) -> DocId {
        self.0.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        match name.strip_prefix(NEW) {
            Some(after) => read(self.1, self.2, after),
            None => read(self.0, self.2, name),
        }
    }
    fn text_order(&self, name: &str) -> fennec_core::collate::TextOrder {
        order_of(self.2, name.strip_prefix(NEW).unwrap_or(name))
    }
}

/// The fields a statement names that a row may withhold from its token
/// ([`Scope::guesses`]): nearly always none.
type Guesses = Option<Arc<[String]>>;

/// The scope the write running on this thread is made under ([`CURRENT`]).
struct Current {
    scope: Arc<Scope>,
    guesses: Guesses,
    /// Whether the statement let a statement bound to its writes run
    /// ([`Check::waking`]): an error it ends with after that is the
    /// binding's -- its runs come after the statement's rows, hooks and
    /// `require` -- told as [`told_bound`] tells it. Set by the hook, read
    /// by [`within`] as it puts back what was installed before: in the
    /// scope's slot, so a write that wakes nothing touches no other
    /// thread-local than it did before bindings (a `Cell` of its own beside
    /// it was two more thread-local lookups a scoped write).
    woke: bool,
}

thread_local! {
    /// The scope the write running on this thread is made under. A
    /// thread-local, not a parameter: the check runs as a write hook, deep
    /// in the engine's write path, which knows nothing of tokens.
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    /// The scoped token whose call's body runs on this thread, with no
    /// scope installed ([`run_as`]), last: the caller the runs of the
    /// statements bound to the body's writes are charged to
    /// (`calls::charge_runs`). Noted for a call alone, never for every
    /// request ([`Calling`]).
    static CALLING: RefCell<Vec<Arc<Scope>>> = const { RefCell::new(Vec::new()) };
}

/// The scope the write running on this thread is made under and what its
/// statement guesses at, for a hook handed a row the write goes over.
#[inline]
fn written_under() -> Option<(Arc<Scope>, Guesses)> {
    CURRENT.with(|c| {
        let c = c.borrow();
        let c = c.as_ref()?;
        Some((Arc::clone(&c.scope), c.guesses.clone()))
    })
}

/// The scoped token a statement bound to the write running on this thread
/// charges its runs to (`calls::charge_runs`): the writer's ([`CURRENT`])
/// or a call's caller ([`CALLING`]).
fn charged_to() -> Option<Arc<Scope>> {
    (CURRENT.with(|c| c.borrow().as_ref().map(|c| Arc::clone(&c.scope))))
        .or_else(|| CALLING.with(|c| c.borrow().last().cloned()))
}

/// Runs `f` -- `stmt` executing under the write lock -- as `who`: the
/// documents it writes are checked against the token's rules, and what a
/// refusal tells is what the token may know ([`told`], and [`told_bound`]
/// for a statement bound to its writes that refused it).
pub fn within<T>(who: &Who, stmt: &Statement, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let Who::Scoped(scope) = who else {
        return f();
    };
    let guesses = scope.fielded.then(|| scope.guesses(stmt)).flatten();
    let (r, woke) = with_scope(scope, guesses, f);
    r.map_err(|e| match woke {
        // The operator's line names what the writer is not told.
        true => {
            crate::audit::told_bound();
            told_bound(e)
        }
        false => told(e),
    })
}

/// What a scoped token is told of a write that a statement bound to it
/// refused ([`told_bound`]).
pub(crate) const BOUND_REFUSED: &str = "a write bound to this one refused it: nothing was written";

/// A refusal a statement bound to a scoped token's write ended the write
/// with, as the token is told it (`docs/design/named-statements.md`, *When
/// a binding refuses*): its status, and the `reason` its guard's `else`
/// wrote -- the definer's words, written to be told -- in "a write bound to
/// this one refused it", never the binding's name or the engine's words,
/// which say what the schema does and name values the token may not read.
/// The server's trace keeps them. Every kind a binding's statements or the
/// hooks they meet may answer is told so -- a `ReadOnly` too, which
/// fennec-server's guard of a mirrored collection answers naming the
/// collection a binding writes, and a lapsed lease's, which the route
/// answers 503 whatever its words (`answered_under_lease`). A quota's and
/// the disk's refusals are the block's as it lands, told as ever, the
/// quota's naming its bound alone. Matched whole: a kind added is told one
/// way or the other on purpose.
fn told_bound(e: Error) -> Error {
    match e {
        Error::Unmet(_) => Error::Unmet(match e.reason() {
            Some(r) => format!("{r} (`this write` was put back: a write bound to it refused it)"),
            None => BOUND_REFUSED.into(),
        }),
        Error::Duplicate(_) => Error::Duplicate(BOUND_REFUSED.into()),
        Error::Query(_) => Error::Query(BOUND_REFUSED.into()),
        Error::Type(_) => Error::Type(BOUND_REFUSED.into()),
        Error::NotFound(_) => Error::NotFound(BOUND_REFUSED.into()),
        Error::Exists(_) => Error::Exists(BOUND_REFUSED.into()),
        Error::Denied(_) => Error::Denied(BOUND_REFUSED.into()),
        Error::Plugin(_) => Error::Plugin(BOUND_REFUSED.into()),
        Error::ReadOnly(_) => Error::ReadOnly(BOUND_REFUSED.into()),
        Error::Corrupt(_) => Error::Corrupt(BOUND_REFUSED.into()),
        e @ (Error::Quota(_) | Error::Io(_)) => e,
    }
}

/// A refusal as a scoped token is told it. A `@unique` clash names the
/// document holding the value and echoes the value: told to a token whose
/// rows are its own, it said that another user's row exists, its id and
/// what it holds (`insert profiles {email: 'bob@x.io'}` answered "document
/// 1 holds \"bob@x.io\" already"). The token is told the field alone; that
/// the value is taken is what uniqueness itself says. A scoped token names
/// no `id` ([`Scope::rewrite`]), so every duplicate it meets is a clash.
fn told(e: Error) -> Error {
    match e {
        Error::Duplicate(m) => Error::Duplicate(match m.split_once(" is unique, and document ") {
            Some((field, _)) => format!("{field} is unique, and the value is taken"),
            None => "a unique value is taken".into(),
        }),
        e => e,
    }
}

/// Runs `f` -- `stmt` executing under the write lock -- as `who` runs it:
/// [`within`] for every statement but a scoped token's call, the one
/// statement run outside it. A call's body runs with no scope installed --
/// the `Check` hook finds none, the field lists hold nothing -- since the
/// statement's text is its authority; what got it here is
/// [`Scope::rewrite`]'s grant and [`judge_call`]'s judgment. Its refusals
/// are told as [`told_call`] tells them.
pub fn run_as<T>(who: &Who, stmt: &Statement, f: impl FnOnce() -> Result<T>) -> Result<T> {
    match (who, stmt) {
        (Who::Scoped(scope), Statement::Call(c)) => {
            let _caller = Calling::note(scope);
            // A binding its body woke that refused it is named in the
            // audit's `bound` line, where the engine noted one.
            f().map_err(|e| {
                crate::audit::told_bound();
                told_call(&c.name, e)
            })
        }
        _ => within(who, stmt, f),
    }
}

/// A scoped token's call judged under the lock it runs under, against the
/// definition it will run: the statement there (404), the claims it reads
/// from the token (403), the arguments (400), `check` (400), whether it is
/// broken (409) -- [`Database::callee`] -- and then the policy's
/// `append-only` collections, which no scoped token updates or deletes in,
/// a call's body included (403), and the statements bound to the writes it
/// makes, which the token wakes only where a `wake` line grants each and
/// none updates or deletes in an `append-only` one (403, [`wakes_held`]).
/// Nothing for any other statement or token: the server's token's calls
/// are judged as they run.
pub fn judge_call(who: &Who, db: &Database, stmt: &Statement, params: &[Value]) -> Result<()> {
    match (who, stmt) {
        (Who::Scoped(_), Statement::Call(c)) => judged(who, db, c, params).map(drop),
        _ => Ok(()),
    }
}

/// The call `c` judged as `who` is under the lock it runs under, and what
/// it runs: [`judge_call`]'s judgment for a scoped token, and
/// [`Database::callee`]'s, its words the engine's, for the server's.
pub fn judged(
    who: &Who,
    db: &Database,
    c: &fennec_core::named::Call,
    params: &[Value],
) -> Result<fennec_core::engine::Callee> {
    let Who::Scoped(scope) = who else {
        return db.callee(c, params);
    };
    // A statement bound to writes is called by none: to a scoped token it
    // is the 404 a missing one is, as an ungranted one is, so a `call`
    // line naming it (logged as the server starts, `calls::log_unheld`)
    // tells the token nothing the engine's words would -- what it binds.
    if db.statements().get(&c.name).is_some_and(|s| !s.called()) {
        return Err(Error::NotFound(format!("statement `{}`", c.name)));
    }
    let callee = db.callee(c, params).map_err(|e| match e {
        // Why it is broken names what the schema lacks: the server's.
        Error::Exists(_) => Error::Exists(format!(
            "statement `{}` is broken: it runs again once it is defined again",
            c.name
        )),
        e => e,
    })?;
    if let Some(collection) = scope.reshapes(&callee.def.body) {
        return Err(denied(format!(
            "statement `{}` updates or deletes in `{collection}`, which is append-only: no \
             scoped token does, through a call or otherwise",
            c.name
        )));
    }
    wakes_held(scope, db, &callee.def)?;
    Ok(callee)
}

/// A scoped token's call whose body may wake a statement bound to the
/// writes it makes, held before the body runs: its body runs outside
/// [`within`], where the `Check` hook finds no scope to judge a binding by,
/// so the call is judged by what its text writes -- each collection and
/// kind of write, against the bindings of that collection and event -- as a
/// write of the token's is as it wakes one ([`Check::waking`]): each must
/// be granted by a `wake` line, and none may update or delete in an
/// `append-only` collection (403). A call's writes are fixed by its text,
/// so what they may wake is known before they run, where a write's rows
/// are not. The binding is named to no token, as an ungranted statement is
/// no name, and to the audit's line (`audit::unwoken`) for the operator.
fn wakes_held(scope: &Scope, db: &Database, def: &fennec_core::named::Definition) -> Result<()> {
    let t = db.statements();
    for (c, kind) in def.written() {
        if t.events_of(c) & kind == 0 {
            continue;
        }
        for b in t.bound_to(c) {
            if b.after
                .as_ref()
                .is_none_or(|(_, events)| events & kind == 0)
            {
                continue;
            }
            // A binding read from no tree here is broken or unread, and
            // refuses the write itself (409) as it wakes.
            let body = b.tree.as_ref().map_or(&[][..], |d| &d.body[..]);
            if scope.held_from(&b.name, body).is_err() {
                return Err(denied(format!(
                    "statement `{}` writes `{c}`, whose writes wake a statement bound to them \
                     that this token's writes may not: nothing was written",
                    def.name
                )));
            }
        }
    }
    Ok(())
}

/// A call's refusal as a scoped token is told it: its kind, and a guard's
/// `reason`, alone. A body's error names the collections, fields and values
/// it met -- "document 3 holds `bob@x.io` already" -- which a token that
/// may read none of them is told nothing of. What [`judge_call`] answered
/// came before the body ran and names the signature alone; the status
/// stays, and the message is the server's, in its trace -- and, where the
/// body could not run, in its log under the request's id
/// (`audit::not_run`).
fn told_call(name: &str, e: Error) -> Error {
    let ran = |what: &str| format!("statement `{name}` {what}");
    match e {
        Error::Unmet(_) => Error::Unmet(match e.reason() {
            Some(r) => format!("{r} (`{name}` was put back)"),
            None => ran("was put back: a guard of it was not met"),
        }),
        Error::Duplicate(_) => Error::Duplicate(ran("met a unique value taken")),
        Error::Query(m) if m.starts_with("a call examines at most") => Error::Query(m),
        // Its answer past `--http-max-answer-bytes`: the caller's own
        // answer's size and the ceiling, naming nothing of its rows.
        Error::Query(m) if m.starts_with(fennec_core::json::PAST_ANSWER) => Error::Query(m),
        // Its runs' charge to `--call-rate`, the caller's own to know.
        Error::Query(m) if m.starts_with(crate::calls::TOO_MANY_RUNS) => Error::Query(m),
        e @ (Error::Query(_) | Error::Type(_) | Error::NotFound(_) | Error::Exists(_)) => {
            crate::audit::not_run(name, &e);
            Error::Query(ran("could not run"))
        }
        Error::Denied(_) => Error::Denied(ran("was refused")),
        e => e,
    }
}

/// `f` run with `scope` installed for the `Check` hook ([`CURRENT`]) beside the
/// fields its statement `guesses` at, and whether a statement bound to its
/// writes ran ([`Current::woke`]).
fn with_scope<T>(scope: &Arc<Scope>, guesses: Guesses, f: impl FnOnce() -> T) -> (T, bool) {
    /// What was installed before, put back as `f` ends, a panic included.
    struct Restore(Option<Option<Current>>);
    impl Restore {
        /// What `f` left installed, once what was before is put back.
        fn put_back(&mut self) -> Option<Current> {
            let before = self.0.take()?;
            CURRENT.with(|c| c.replace(before))
        }
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            self.put_back();
        }
    }
    let current = Current {
        scope: Arc::clone(scope),
        guesses,
        woke: false,
    };
    let mut restore = Restore(Some(CURRENT.with(|c| c.replace(Some(current)))));
    let out = f();
    let woke = restore.put_back().is_some_and(|c| c.woke);
    (out, woke)
}

/// A scoped token's call's caller, noted for the runs its body's writes
/// wake ([`CALLING`]) while the body runs with no scope installed, and let
/// go as the body ends, a panic included. Out of line and holding nothing:
/// [`run_as`] is inlined into every path that runs a statement, and a note
/// inlined there, or a guard holding what it put back, was 2 to 3 KB of
/// `fennec-server`.
struct Calling;

impl Calling {
    #[inline(never)]
    fn note(scope: &Arc<Scope>) -> Calling {
        CALLING.with(|c| c.borrow_mut().push(Arc::clone(scope)));
        Calling
    }
}

impl Drop for Calling {
    #[inline(never)]
    fn drop(&mut self) {
        CALLING.with(|c| c.borrow_mut().pop());
    }
}

/// The `WITH CHECK` half: every document a scoped write puts or rewrites has
/// to match the token's rules once written.
pub struct Check {
    /// For the functions a filter may call; plugins' are not among them.
    registry: Registry,
}

impl Check {
    /// Whether `old`, a row a write would go over, is one `scope` may
    /// update, or why not.
    fn updatable(
        scope: &Scope,
        schema: &Schema,
        old: &Document,
        registry: &Registry,
    ) -> Result<()> {
        if scope.admits(schema, UPDATE, old, registry)? {
            return Ok(());
        }
        Err(denied(format!(
            "the row of `{}` holding that value is outside what this token may update",
            schema.name
        )))
    }
}

impl Hook for Check {
    fn name(&self) -> &str {
        "access"
    }
    /// It judges a document and changes nothing of it.
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(&self, schema: &Schema, op: WriteOp, doc: &mut Document) -> Result<()> {
        let Some(scope) = CURRENT.with(|c| c.borrow().as_ref().map(|c| Arc::clone(&c.scope)))
        else {
            return Ok(());
        };
        let op = match op {
            WriteOp::Insert => INSERT,
            // Where a transition grants it, the row after is judged with
            // the row before, which `before_overwrite` is handed next:
            // every update is a write over a row the collection holds.
            WriteOp::Update if scope.transitions(&schema.name) => return Ok(()),
            WriteOp::Update => UPDATE,
            // A delete's rows were found through its filter, the token's
            // ANDed in; nothing is written to check.
            WriteOp::Delete => return Ok(()),
        };
        if scope.admits(schema, op, doc, &self.registry)? {
            return Ok(());
        }
        Err(denied(format!(
            "the document is outside what this token may write to `{}`",
            schema.name
        )))
    }
    fn before_overwrite(&self, schema: &Schema, old: &Document, doc: &Document) -> Result<()> {
        let Some((scope, guesses)) = written_under() else {
            return Ok(());
        };
        // The row written over is one the token may update: a `set` found
        // it through the token's filter, and an upsert by the value it
        // holds, which is any row's -- PostgreSQL's `ON CONFLICT DO UPDATE`
        // asks the row the same of its `USING`. An upsert's was asked once
        // already, before its `else set` read it (`before_upsert`), and is
        // asked again here as every row is: the hook keeps no note of the
        // rows it judged.
        Self::updatable(&scope, schema, old, &self.registry)?;
        let guesses = guesses.as_deref().unwrap_or_default();
        scope.overwrites(schema, old, doc, guesses, &self.registry)
    }
    fn before_upsert(&self, schema: &Schema, old: &Document) -> Result<()> {
        let Some((scope, guesses)) = written_under() else {
            return Ok(());
        };
        Self::updatable(&scope, schema, old, &self.registry)?;
        scope.unread(
            schema,
            old,
            guesses.as_deref().unwrap_or_default(),
            &self.registry,
        )
    }
    fn before_path(&self, schema: &Schema, old: &Document) -> Result<()> {
        match written_under() {
            Some((scope, Some(guesses))) => scope.unread(schema, old, &guesses, &self.registry),
            _ => Ok(()),
        }
    }
    /// It judges whoever writes: a binding's writes, its text's authority,
    /// pass over it once [`Self::waking`] let the binding run.
    fn writer_only(&self) -> bool {
        true
    }
    /// A scoped token's write waking a statement bound to it, judged
    /// before the binding runs (`docs/design/named-statements.md`, *A
    /// binding's authority*): one no `wake` line grants the token's roles,
    /// or whose body updates or deletes in an `append-only` collection, is
    /// refused (403), its block put back -- a binding never skips, and
    /// never runs on a token's behalf with no grant. Asked as a binding
    /// wakes, a row passing its condition: a write waking none needs
    /// nothing -- but where the condition reads a field the token is not
    /// shown ([`Scope::reads_unshown`]), of every write a row of which
    /// reached the binding, passing or not (`rows` 0), so that a 403
    /// against a 200 tells the token nothing of a value it may not read.
    /// The token is told no name; the audit's line names it
    /// ([`Scope::held_from`]). Then the runs are charged to the caller's
    /// `--call-rate` ([`crate::calls::charge_runs`]) -- a scoped call's
    /// body's too, which runs with no scope installed and was judged
    /// before it ran ([`judge_call`]) -- and the statement's error after
    /// this is the binding's, told as [`told_bound`] tells it.
    fn waking(&self, binding: &Definition, rows: usize) -> Result<()> {
        let held = |scope: &Scope| match (rows, binding.after.as_deref()) {
            (0, Some(b)) => {
                (b.condition.as_ref()).is_some_and(|c| scope.reads_unshown(&b.collection, c))
            }
            _ => true,
        };
        let scoped = CURRENT.with(|c| match c.borrow().as_ref() {
            Some(c) if held(&c.scope) => c
                .scope
                .held_from(&binding.name, &binding.body)
                .map(|_| true),
            _ => Ok(false),
        });
        if rows == 0 {
            return scoped.map(drop);
        }
        // No binding runs where one is refused, those let through before
        // it included: the refusal is the policy's, told as it is.
        let r = scoped
            .and_then(|s| crate::calls::charge_runs(charged_to().as_deref(), rows).map(|_| s));
        CURRENT.with(|c| {
            if let Some(c) = c.borrow_mut().as_mut() {
                c.woke = matches!(r, Ok(true)) || (r.is_ok() && c.woke);
            }
        });
        r.map(drop)
    }
    fn answering(&self, schema: &Schema, op: WriteOp, doc: &Document) -> Result<()> {
        // A delete's rows were picked through the read rules as they stood
        // ([`Scope::returning`]), and are answered so: asked again here, a
        // rule reading `now()` could find a row picked a moment before
        // past it.
        if op == WriteOp::Delete {
            return Ok(());
        }
        let Some(scope) = CURRENT.with(|c| c.borrow().as_ref().map(|c| Arc::clone(&c.scope)))
        else {
            return Ok(());
        };
        if scope.admits(schema, READ, doc, &self.registry)? {
            return Ok(());
        }
        // The token knows the row: it may write it, and wrote it so. What
        // it may read is its own rules, which `/_whoami` shows it.
        let rules: Vec<&str> = scope
            .rules
            .iter()
            .filter(|r| r.ops & READ != 0)
            .filter(|r| r.covers(&schema.name))
            .filter_map(|r| r.text.as_deref())
            .collect();
        Err(denied(format!(
            "`returning` answers the rows this token may read, and the write leaves a row of \
             `{}` outside them (read where {}): nothing was written",
            schema.name,
            rules.join(" or ")
        )))
    }
}

/// Installs [`Check`]: the server does it for a database it serves with a
/// policy.
pub struct CheckPlugin;

impl Plugin for CheckPlugin {
    fn name(&self) -> &str {
        "access"
    }
    fn init(&self, reg: &mut Registry) -> Result<()> {
        reg.register_hook(Arc::new(Check {
            registry: Registry::with_builtins(),
        }));
        Ok(())
    }
}

/// A check held between its signature and keeping its token, for the
/// test of a reload landing there: a token is held by its text, so no
/// other test's checks meet the gate.
#[cfg(test)]
mod held {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    pub struct Gate {
        /// Whether the check has arrived, and whether it may go on.
        state: Mutex<(bool, bool)>,
        changed: Condvar,
    }

    static HELD: Mutex<Vec<(String, Arc<Gate>)>> = Mutex::new(Vec::new());

    /// Checks of `token` stop at the gate until it is released.
    pub fn hold(token: &str) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        HELD.lock()
            .unwrap()
            .push((token.to_string(), Arc::clone(&gate)));
        gate
    }

    pub fn at(token: &str) {
        let gate = HELD
            .lock()
            .unwrap()
            .iter()
            .find(|(t, _)| t == token)
            .map(|(_, g)| Arc::clone(g));
        if let Some(gate) = gate {
            gate.state.lock().unwrap().0 = true;
            gate.changed.notify_all();
            gate.wait(|s| s.1);
        }
    }

    impl Gate {
        /// Waits for what must happen, bounded only so a broken test fails
        /// rather than hangs.
        fn wait(&self, until: impl Fn(&(bool, bool)) -> bool) {
            let state = self.state.lock().unwrap();
            let (state, timeout) = self
                .changed
                .wait_timeout_while(state, Duration::from_secs(60), |s| !until(s))
                .unwrap();
            drop(state);
            assert!(!timeout.timed_out(), "the held check never moved");
        }

        pub fn arrived(&self) {
            self.wait(|s| s.0);
        }

        pub fn release(&self) {
            self.state.lock().unwrap().1 = true;
            self.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::hmac_sha256;

    const SECRET: &[u8] = b"a secret of more than thirty-two bytes, as HS256 wants";

    fn access(policy: &str) -> Access {
        Access::new(SECRET, policy).unwrap()
    }

    /// The fields a condition reads, each once and in the order it reads them,
    /// few or many: past a few they are told apart by a set, and what the
    /// first few hold is in it. An upsert's `new.` is no field of the row.
    #[test]
    fn a_conditions_fields_are_each_named_once() {
        for n in [1, 31, 32, 33, 100] {
            let names =
                |of: std::ops::Range<usize>| of.map(|i| format!("f{i}")).collect::<Vec<_>>();
            let twice = [names(0..n), names(0..n)].concat();
            let terms: Vec<String> = twice.iter().map(|f| format!("{f}.k = id")).collect();
            let text = format!("get t where {}", terms.join(" or "));
            let Statement::Select(sel) = fennec_ql::parse_one(&text).unwrap() else {
                unreachable!()
            };
            assert_eq!(read_by(sel.filter.as_ref().unwrap(), false), names(0..n));
        }
        let upsert = "put t {k: 1, n: 1} if absent else set {n: n + new.n}";
        let Statement::Put { else_set, .. } = fennec_ql::parse_one(upsert).unwrap() else {
            unreachable!()
        };
        assert_eq!(read_by(&else_set.unwrap()[0].1, true), ["n"]);
    }

    /// An inner `get` reads the time wherever it makes its list -- its
    /// filter, an `order` key, an item of its list, a group key, `having`,
    /// at any depth -- and a stream answers it again at every look then;
    /// the filter's `now()` alone was asked.
    #[test]
    fn an_inner_get_reads_the_time_wherever_it_makes_its_list() {
        let reads = |inner: &str| {
            let stmt =
                fennec_ql::parse_one(&format!("get board where msg in (get {inner})")).unwrap();
            let Statement::Select(sel) = stmt else {
                unreachable!()
            };
            inner_reads(sel.filter.as_ref().unwrap())
        };
        for inner in [
            "notes select title where at > now() - 1000",
            "notes select title order now() - at limit 5",
            "notes select bucket(now(), 1d) as day",
            "notes select title group title having max(at) > now() - 1000",
            "notes select title where k in (get keys select k where at < now())",
        ] {
            assert!(reads(inner).1, "{inner}");
        }
        for inner in [
            "notes select title",
            "notes select title order at desc limit 5",
            "notes select title where k in (get keys select k)",
        ] {
            assert!(!reads(inner).1, "{inner}");
        }
        assert_eq!(
            reads("notes select title where k in (get keys select k)").0,
            ["notes", "keys"]
        );
    }

    /// `holds_get` and `reads_time`, taken apart as fennec-core's
    /// `each_tree` takes a select, ask the places they say, one at a time:
    /// an inner `get` is found wherever an expression stands but a filter,
    /// and `now()` wherever the list is made, a ranking's vector or text
    /// among them -- a highlight's tags not, nor a level's `having`.
    #[test]
    fn holds_get_and_reads_time_ask_the_places_they_say() {
        use fennec_core::query::Facet;
        type Put = fn(&mut Select, Expr);
        fn near(s: &mut Select, vector: Expr) {
            s.near = Some(Near {
                field: "v".into(),
                vector,
                ef: None,
                exact: false,
                metric: None,
            })
        }
        fn matcher(s: &mut Select, query: Expr) {
            s.matcher = Some(Match {
                field: "t".into(),
                query,
                within: false,
                fuzzy: 0,
                prefix: false,
            })
        }
        fn rerank(s: &mut Select, vector: Expr) {
            s.rerank = Some(Rerank {
                field: "v".into(),
                vector,
                candidates: None,
            })
        }
        fn mark(s: &mut Select, e: Expr) {
            s.marks = vec![Mark {
                field: "t".into(),
                snippet: None,
                args: vec![e],
            }]
        }
        fn facet(s: &mut Select, e: Expr) {
            s.facets = vec![Facet {
                disjunctive: true,
                rest: Some(Some(e)),
                ..Facet::new("b")
            }]
        }
        fn column(expr: Expr) -> Column {
            Column {
                expr,
                name: "n".into(),
            }
        }
        fn level(filter: Option<Expr>, having: Option<Expr>) -> Lookup {
            Lookup {
                collection: "c".into(),
                filter,
                having,
                ..Lookup::default()
            }
        }
        // (place, holds_get, reads_time)
        let places: [(&str, Put, bool, bool); 13] = [
            ("where", |s, e| s.filter = Some(e), false, true),
            ("near", near, true, true),
            ("match", matcher, true, true),
            ("rerank", rerank, true, true),
            ("a highlight's tag", mark, true, false),
            ("a disjunctive facet's filter", facet, false, true),
            ("having", |s, e| s.having = Some(e), true, true),
            ("group", |s, e| s.group = vec![e], true, true),
            (
                "an aggregate",
                |s, e| s.aggregate = vec![column(e)],
                true,
                true,
            ),
            (
                "order",
                |s, e| s.order = vec![Sort::by(e, true)],
                true,
                true,
            ),
            (
                "a computed column",
                |s, e| s.computed = vec![column(e)],
                true,
                true,
            ),
            (
                "lookup's where",
                |s, e| s.lookup = Some(level(Some(e), None)),
                false,
                true,
            ),
            (
                "lookup's having",
                |s, e| s.lookup = Some(level(None, Some(e))),
                false,
                false,
            ),
        ];
        let list = Select {
            collection: "d".into(),
            project: Some(vec!["n".into()]),
            ..Select::default()
        };
        let get = Expr::InSelect(Box::new(Expr::Field("n".into())), Box::new(list));
        let now = Expr::Call("now".into(), vec![]);
        for (place, put, held, timed) in places {
            let at = |e: &Expr| {
                let mut s = Select {
                    collection: "a".into(),
                    ..Select::default()
                };
                put(&mut s, e.clone());
                s
            };
            assert_eq!(holds_get(&at(&get)), held, "holds_get at {place}");
            assert_eq!(reads_time(&at(&now)), timed, "reads_time at {place}");
        }
    }

    /// A binding's refusal tells a scoped writer its status and nothing it
    /// names: fennec-server's guard of a mirrored collection answers
    /// `ReadOnly` naming the collection the binding writes, which went
    /// through as it was. A quota's names its bound alone, told as ever.
    #[test]
    fn a_binding_s_refusal_names_nothing_to_a_scoped_writer() {
        let mirrored = "`payroll` mirrors a PostgreSQL table: its writes come from there";
        for e in [
            Error::ReadOnly(mirrored.into()),
            Error::Corrupt(format!("{mirrored}, torn")),
            Error::Plugin(mirrored.into()),
        ] {
            let told = told_bound(e.clone());
            assert_eq!(std::mem::discriminant(&told), std::mem::discriminant(&e));
            assert!(!told.to_string().contains("payroll"), "{told}");
            assert!(told
                .to_string()
                .contains("a write bound to this one refused it"));
        }
        let quota = Error::Quota("the tenant holds 1000 rows at most".into());
        assert_eq!(told_bound(quota.clone()), quota);
    }

    /// A `call` line grants statements by name, to its role or to every
    /// token; `* call`, `call` beside another grant or a filter, and a name
    /// no statement may have are refused at startup.
    #[test]
    fn a_call_line_grants_statements_by_name_alone() {
        for bad in [
            "* call",
            "* call for admin",
            "transfer, * call",
            "transfer read,call",
            "transfer call,read",
            "transfer call where $jwt.sub = 'a'",
            "trans-fer call",
        ] {
            let e = Access::new(SECRET, bad)
                .err()
                .unwrap_or_else(|| panic!("{bad}"));
            assert!(e.starts_with("policy line 1"), "{bad}: {e}");
        }
        let a = access("transfer, refund  call  for teller\nboard call\nnotes read\n");
        let calls = |claims: &str| {
            let s = a.scope(&a.mint(claims).unwrap(), 0).unwrap();
            let mut out = String::new();
            s.granted_into(&mut out, &s.lines.calls, &|_| true);
            out
        };
        assert_eq!(
            calls(r#"{"sub":"t","role":"teller"}"#),
            r#"["transfer","refund","board"]"#
        );
        assert_eq!(calls(r#"{"sub":"c"}"#), r#"["board"]"#);
        let s = a
            .scope(&a.mint(r#"{"sub":"t","role":"teller"}"#).unwrap(), 0)
            .unwrap();
        assert!(s.may_call("refund") && s.may_call("board") && !s.may_call("notes"));
        let s = a
            .scope(
                &a.mint(r#"{"sub":"c","role":["clerk","teller"]}"#).unwrap(),
                0,
            )
            .unwrap();
        assert!(s.may_call("transfer"));
        let lines: Vec<_> = a.call_grants().collect();
        assert_eq!(lines, [(1, "transfer"), (1, "refund"), (2, "board")]);
    }

    /// A `wake` line grants waking the statements it names, to its role or
    /// every token, and is held as a `call` line is: alone on its line, no
    /// filter, never `*`, with or without a role.
    #[test]
    fn a_wake_line_grants_bindings_by_name_alone() {
        for (bad, says) in [
            ("* wake", "`* wake` grants no statement"),
            ("* wake for customer", "`* wake` grants no statement"),
            ("paid, * wake", "`* wake` grants no statement"),
            ("paid read,wake", "`wake` stands alone"),
            ("paid wake,call", "stands alone"),
            ("paid call,wake", "`call` stands alone"),
            ("paid wake where $jwt.sub = 'a'", "`wake` takes no filter"),
            ("pa-id wake", ""),
        ] {
            let e = Access::new(SECRET, bad)
                .err()
                .unwrap_or_else(|| panic!("{bad}"));
            assert!(
                e.starts_with("policy line 1") && e.contains(says),
                "{bad}: {e}"
            );
        }
        let a = access("paid, voided  wake  for customer\ncounted wake\npay call\n");
        let scope = |claims: &str| a.scope(&a.mint(claims).unwrap(), 0).unwrap();
        let listed = |s: &Scope, lines: &[CallLine]| {
            let mut out = String::new();
            s.granted_into(&mut out, lines, &|_| true);
            out
        };
        let s = scope(r#"{"sub":"c","role":"customer"}"#);
        assert_eq!(listed(&s, &s.lines.wakes), r#"["paid","voided","counted"]"#);
        assert!(s.may_wake("paid") && !s.may_wake("pay"));
        // A `wake` grants no call, and a `call` no wake.
        assert_eq!(listed(&s, &s.lines.calls), r#"["pay"]"#);
        assert!(s.may_call("pay") && !s.may_call("paid"));
        let d = scope(r#"{"sub":"d"}"#);
        assert_eq!(listed(&d, &d.lines.wakes), r#"["counted"]"#);
        assert!(d.may_wake("counted") && !d.may_wake("paid"));
        let lines: Vec<_> = a.wake_grants().collect();
        assert_eq!(lines, [(1, "paid"), (1, "voided"), (2, "counted")]);
        let mut out = String::new();
        s.summary_into(&mut out, None);
        assert!(
            out.contains(r#""wakes":["paid","voided","counted"]"#),
            "{out}"
        );
    }

    /// The token from RFC 7515's era of examples that jwt.io shows, with
    /// its secret: a signature computed elsewhere, checked here.
    #[test]
    fn a_token_signed_elsewhere_verifies() {
        let key = Jwk {
            kid: None,
            kind: KeyKind::Hmac(HmacKey::new(b"your-256-bit-secret")),
        };
        // It names no `exp`, which a server takes only when told to.
        let a = Access::with(vec![key], None, "")
            .unwrap()
            .demanding(Demands {
                require_exp: false,
                ..Demands::default()
            });
        let token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.\
                     eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.\
                     SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let claims = a.verify(token, 1_600_000_000).unwrap();
        assert!(claims.contains(&("sub".into(), Value::Text("1234567890".into()))));
    }

    #[test]
    fn a_forged_or_stale_token_is_refused() {
        let a = access("");
        let good = a.mint(r#"{"sub":"alice","exp":2000}"#).unwrap();
        assert!(a.verify(&good, 1_000).is_ok());
        assert_eq!(a.verify(&good, 2_000).unwrap_err(), "the token has expired");
        // Another secret, a changed claim, no signature, `alg: none`.
        let other = Access::new(&[7u8; 32], "").unwrap();
        let forged = other.mint(r#"{"sub":"alice"}"#).unwrap();
        assert!(a.verify(&forged, 1_000).is_err());
        let (head, rest) = good.split_once('.').unwrap();
        let sig = rest.rsplit_once('.').unwrap().1;
        let bob = format!(
            "{head}.{}.{sig}",
            b64url_encode(br#"{"sub":"bob","exp":2000}"#)
        );
        assert!(a.verify(&bob, 1_000).is_err());
        let none = format!(
            "{}.{}.",
            b64url_encode(br#"{"alg":"none"}"#),
            b64url_encode(br#"{"sub":"alice"}"#)
        );
        assert_eq!(
            a.verify(&none, 1_000).unwrap_err(),
            "only HS256, RS256 and ES256 tokens are accepted"
        );
        let early = a.mint(r#"{"sub":"alice","nbf":5000}"#).unwrap();
        assert!(a.verify(&early, 1_000).is_err());
        assert!(Access::new(b"short", "").is_err());
    }

    /// RFC 7515 4.1.11: a token whose header names `crit` is refused, signed
    /// right or not, whatever the list holds -- an extension, a registered
    /// claim, nothing, which the RFC forbids, or no list at all -- and the
    /// same header without it is taken. RS256 and ES256 tokens signed with
    /// `crit` are node:crypto's (tests/es256.rs).
    #[test]
    fn a_token_whose_header_names_crit_is_refused() {
        let a = access("");
        let signed = |head: &[u8]| {
            let head = b64url_encode(head);
            let body = b64url_encode(br#"{"sub":"alice","exp":2000}"#);
            let sig = hmac_sha256(SECRET, format!("{head}.{body}").as_bytes());
            format!("{head}.{body}.{}", b64url_encode(&sig))
        };
        let plain = signed(br#"{"alg":"HS256","typ":"JWT"}"#);
        assert_eq!(a.verify(&plain, 1_000).unwrap().len(), 2);
        for head in [
            &br#"{"alg":"HS256","typ":"JWT","b64":false,"crit":["b64"]}"#[..],
            br#"{"alg":"HS256","typ":"JWT","crit":["exp"]}"#,
            br#"{"alg":"HS256","typ":"JWT","crit":[]}"#,
            br#"{"crit":"exp","alg":"HS256"}"#,
            br#"{"alg":"HS256","crit":null}"#,
        ] {
            let token = signed(head);
            let why = a.verify(&token, 1_000).unwrap_err();
            assert_eq!(why, CRIT_WHY, "{}", String::from_utf8_lossy(head));
            assert_eq!(refusal_code(why), None);
        }
        // Refused before the signature, as `alg` is: no key signed this.
        let forged = format!(
            "{}.{}.{}",
            b64url_encode(br#"{"alg":"HS256","crit":["b64"]}"#),
            b64url_encode(br#"{"sub":"alice","exp":2000}"#),
            b64url_encode(&[0; 32])
        );
        assert_eq!(a.verify(&forged, 1_000).unwrap_err(), CRIT_WHY);
    }

    /// Only a token's expiry is told by a code, a refusal an app cures
    /// with a fresh token without a second thought -- and only of a token
    /// this server took until its `exp`: one no key signed, or one for
    /// another audience, is refused for that before its `exp` is read,
    /// past it or not. A stream ended at the `exp` says the same.
    #[test]
    fn only_an_expired_token_is_told_by_its_code() {
        let a = access("");
        let good = a.mint(r#"{"sub":"alice","exp":2000}"#).unwrap();
        assert_eq!(
            refusal_code(a.verify(&good, 2_000).unwrap_err()),
            Some(EXPIRED_CODE)
        );
        let other = Access::new(&[7u8; 32], "").unwrap();
        let forged = other.mint(r#"{"sub":"alice","exp":2000}"#).unwrap();
        let early = a.mint(r#"{"sub":"alice","nbf":5000,"exp":9000}"#).unwrap();
        for (token, now) in [
            (forged.as_str(), 3_000),
            (forged.as_str(), 1_000),
            (early.as_str(), 1_000),
            ("not.a.token", 3_000),
            ("", 3_000),
        ] {
            let why = a.verify(token, now).unwrap_err();
            assert_eq!(refusal_code(why), None, "{why}");
        }
        let picky = access("").demanding(Demands {
            audiences: vec!["notes-api".into()],
            ..Demands::default()
        });
        let foreign = picky
            .mint(r#"{"sub":"alice","aud":"other","exp":2000}"#)
            .unwrap();
        let why = picky.verify(&foreign, 3_000).unwrap_err();
        assert_eq!((why, refusal_code(why)), (NO_AUDIENCE, None));
        let Ok(Value::Object(said)) = fennec_core::json::parse_json(crate::sse::EXPIRED) else {
            panic!("{}", crate::sse::EXPIRED)
        };
        let said = |k: &str| said.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(said("error"), Some(Value::Text(EXPIRED_WHY.into())));
        assert_eq!(said("code"), Some(Value::Text(EXPIRED_CODE.into())));
        assert_eq!(said("status"), Some(Value::Int(401)));
    }

    /// A token with no `exp` was taken for ever: one that leaked could be
    /// outlived only by rotating every key.
    #[test]
    fn a_token_without_exp_is_refused_unless_told() {
        let a = access("");
        let signed = |claims: &[u8]| {
            let head = b64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
            let body = b64url_encode(claims);
            let sig = hmac_sha256(SECRET, format!("{head}.{body}").as_bytes());
            format!("{head}.{body}.{}", b64url_encode(&sig))
        };
        let forever = signed(br#"{"sub":"alice"}"#);
        assert_eq!(
            a.verify(&forever, 1_000).unwrap_err(),
            "the token has no exp: one without would be good for ever"
        );
        // Minted with none, it gets an hour.
        let minted = a.mint(r#"{"sub":"alice"}"#).unwrap();
        let now = unix_now();
        assert!(a.verify(&minted, now).is_ok());
        assert!(a.verify(&minted, now + MINTED_FOR + 1).is_err());
        assert!(a.mint("{}").is_ok() && a.mint(" { } ").is_ok());

        let lax = access("").demanding(Demands {
            require_exp: false,
            ..Demands::default()
        });
        assert!(lax.verify(&forever, 1_000).is_ok());

        // An `exp` further ahead than --jwt-max-age is no `exp`.
        let capped = access("").demanding(Demands {
            max_age: Some(600),
            ..Demands::default()
        });
        let far = signed(br#"{"sub":"alice","exp":100000}"#);
        assert!(capped.verify(&far, 99_500).is_ok());
        assert_eq!(
            capped.verify(&far, 1_000).unwrap_err(),
            "the token's exp is further ahead than this server takes"
        );
        let most = access("").demanding(Demands {
            max_age: Some(u64::MAX),
            ..Demands::default()
        });
        assert!(most.verify(&far, 1_000).is_ok());
    }

    /// A token's `exp` and `nbf` are numbers (RFC 7519): as anything else
    /// each was no such claim, and the token was taken before the time its
    /// issuer named or, where none is asked for, after it. No such token is
    /// minted.
    #[test]
    fn a_token_s_times_are_numbers() {
        let a = access("").demanding(Demands {
            require_exp: false,
            ..Demands::default()
        });
        for (name, why) in [
            ("exp", "the token's exp is not a number"),
            ("nbf", "the token's nbf is not a number"),
        ] {
            for given in ["\"5000\"", "\"1970-01-02\"", "[5000]", "true", "null", "{}"] {
                let claims = format!(r#"{{"sub":"alice","{name}":{given}}}"#);
                let said = a.verify(&signed(&claims), 1_000);
                assert_eq!(said.unwrap_err(), why, "{name}: {given}");
                assert_eq!(a.mint(&claims).unwrap_err(), why, "{name}: {given}");
            }
        }
        // By default too, where a token is asked for an `exp`.
        let token = signed(r#"{"sub":"alice","exp":"5000"}"#);
        let said = access("").verify(&token, 1_000);
        assert_eq!(said.unwrap_err(), "the token's exp is not a number");
        // A whole number or not, and one in milliseconds, far off.
        for exp in ["5000", "5000.5", "1700000000000"] {
            let token = signed(&format!(r#"{{"sub":"alice","nbf":999.5,"exp":{exp}}}"#));
            assert!(access("").verify(&token, 1_000).is_ok(), "{exp}");
        }
    }

    /// A JWKS as an identity provider publishes it -- an EC key on P-256
    /// (tests/es256.rs has its tokens), an RSA key -- and tokens
    /// node:crypto signed with the RSA key's private half.
    #[test]
    fn an_identity_providers_keys_verify_its_tokens() {
        let mut lines = include_str!("jwks_vectors.txt").lines();
        let (jwks, alice, bob, confused) = (
            lines.next().unwrap(),
            lines.next().unwrap(),
            lines.next().unwrap(),
            lines.next().unwrap(),
        );
        let dir = std::env::temp_dir().join(format!("fennec-jwks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        std::fs::write(&path, jwks).unwrap();
        // node:crypto signed them with no `exp`.
        let a = Access::from_jwks(&path, "notes read where owner = $jwt.sub")
            .unwrap()
            .demanding(Demands {
                require_exp: false,
                ..Demands::default()
            });
        let sub = |t: &str, now| a.scope(t, now).map(|s| s.subject.unwrap_or_default());
        assert_eq!(sub(alice, 1).unwrap(), "alice", "named by its kid");
        assert_eq!(sub(bob, 1).unwrap(), "bob", "no kid: each RS256 key");
        // The modulus is public: an HS256 token signed with it is refused.
        assert_eq!(
            sub(confused, 1).unwrap_err(),
            "the token's signature does not match"
        );
        assert!(a.mint("{}").is_err(), "an RS256 key does not sign");

        // Rotation: the file changes, an oct key comes in with a kid of its
        // own, the RSA key goes -- seen the next second.
        let secret = b64url_encode(&[5u8; 32]);
        let next = format!(r#"{{"keys":[{{"kty":"oct","kid":"h2","k":"{secret}"}}]}}"#);
        std::fs::write(&path, &next).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(sub(alice, 1).unwrap(), "alice", "looked at once a second");
        assert_eq!(sub(alice, 2).unwrap_err(), "no key has the token's kid");
        let minted = a.mint(r#"{"sub":"carol"}"#).unwrap();
        assert!(minted.starts_with(&b64url_encode(br#"{"alg":"HS256","typ":"JWT","kid":"h2"}"#)));
        assert_eq!(sub(&minted, 2).unwrap(), "carol");
        // A file that no longer reads keeps the keys read last.
        std::fs::write(&path, "{").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later + std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(sub(&minted, 3).unwrap(), "carol");

        for bad in [
            r#"{"keys":[]}"#,
            r#"{"keys":[{"kty":"oct","k":"c2hvcnQ"}]}"#,
            r#"{"keys":[{"kty":"RSA","n":"AQAB","e":"AQAB"}]}"#,
            r#"{"keys":[{"kty":"oct","use":"enc","k":"BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU"}]}"#,
            r#"{"nothing": 1}"#,
        ] {
            assert!(read_jwks(bad).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reload landing between a check's signature and its keeping the
    /// token: the token was kept after the reload emptied its shard, and a
    /// key taken out went on verifying it from there.
    #[test]
    fn a_token_checked_across_a_reload_is_not_kept_past_it() {
        let dir = std::env::temp_dir().join(format!("fennec-jwks-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        let oct = |kid: &str, byte: u8| {
            let k = b64url_encode(&[byte; 32]);
            format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","k":"{k}"}}]}}"#)
        };
        std::fs::write(&path, oct("old", 1)).unwrap();
        let a = Arc::new(Access::from_jwks(&path, "").unwrap());
        let token = a.mint(r#"{"sub":"alice"}"#).unwrap();
        let now = unix_now();

        let gate = held::hold(&token);
        let checking = {
            let (a, token) = (Arc::clone(&a), token.clone());
            std::thread::spawn(move || a.scope(&token, now).map(|_| ()))
        };
        // Its signature checked against the old key, the check waits to
        // keep the token; the old key goes meanwhile.
        gate.arrived();
        std::fs::write(&path, oct("new", 2)).unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(a.keys(now + 1)[0].kid.as_deref(), Some("new"));
        gate.release();
        // Answered under the keys it was checked against, and kept by
        // none: the next use meets the new keys.
        assert!(checking.join().unwrap().is_ok());
        assert_eq!(
            a.scope(&token, now + 1).err(),
            Some("no key has the token's kid")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A JWKS rewritten in place, read while half-written, and finished
    /// under the same modification time -- a file system keeping whole
    /// seconds, or a second write inside one tick: the half read refused,
    /// the finished file is read at the next look all the same. Its time
    /// was noted before the read, and the finished file, its time
    /// unchanged, was never read: a key the rotation took out went on
    /// verifying tokens.
    #[test]
    fn a_jwks_read_half_written_is_read_again_once_whole() {
        let dir = std::env::temp_dir().join(format!("fennec-jwks-torn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        let oct = |kid: &str, byte: u8| {
            let k = b64url_encode(&[byte; 32]);
            format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","k":"{k}"}}]}}"#)
        };
        let stamp = |at: SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        std::fs::write(&path, oct("old", 1)).unwrap();
        let a = Access::from_jwks(&path, "").unwrap();
        let old = a.mint(r#"{"sub":"alice"}"#).unwrap();
        let now = unix_now();
        assert!(a.scope(&old, now).is_ok());

        // The rotation, written in place: its first half read at a look.
        let at = SystemTime::now() + std::time::Duration::from_secs(5);
        let whole = oct("new", 2);
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        stamp(at);
        assert!(a.scope(&old, now + 1).is_ok(), "the keys read before stay");
        // Finished under the same time: read again a minute after the read
        // that failed, not at each look before -- the read of a file that
        // does not parse costs a request once a minute, not each second.
        std::fs::write(&path, &whole).unwrap();
        stamp(at);
        assert!(a.scope(&old, now + 2).is_ok(), "read again within a minute");
        assert!(a.scope(&old, now + JWKS_FAILED_AGAIN).is_ok());
        assert_eq!(
            a.scope(&old, now + 1 + JWKS_FAILED_AGAIN).err(),
            Some("no key has the token's kid"),
            "the key the rotation took out still verifies"
        );
        // A file whose time moves is read at the next look.
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        stamp(at + std::time::Duration::from_secs(1));
        let new = a.mint(r#"{"sub":"alice"}"#).unwrap();
        assert!(a.scope(&new, now + 70).is_ok(), "the keys read before stay");
        std::fs::write(&path, oct("third", 3)).unwrap();
        stamp(at + std::time::Duration::from_secs(2));
        assert_eq!(
            a.scope(&new, now + 71).err(),
            Some("no key has the token's kid"),
            "a file changed since was not read at the next look"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A JWKS file that could not be read -- an error opening or reading
    /// it, which says nothing of what it holds: here a directory in its
    /// place -- is read again at the next look, its modification time
    /// unchanged; the minute's wait is a file's that did not parse. Held
    /// back that minute, a rotation renamed in and met by a passing error
    /// -- a process out of descriptors, a mount gone stale -- was taken a
    /// minute late: its new key's tokens refused, a key it took out
    /// verifying.
    #[test]
    fn a_jwks_file_that_could_not_be_read_is_read_at_the_next_look() {
        let dir = std::env::temp_dir().join(format!("fennec-jwks-unread-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        let oct = |kid: &str, byte: u8| {
            let k = b64url_encode(&[byte; 32]);
            format!(r#"{{"keys":[{{"kty":"oct","kid":"{kid}","k":"{k}"}}]}}"#)
        };
        let stamp = |at: SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        std::fs::write(&path, oct("old", 1)).unwrap();
        // An hour back: no directory made now shares its time.
        stamp(SystemTime::now() - std::time::Duration::from_secs(3600));
        let a = Access::from_jwks(&path, "").unwrap();
        let old = a.mint(r#"{"sub":"alice"}"#).unwrap();
        let now = unix_now();
        assert!(a.scope(&old, now).is_ok());

        // The look meets a file it cannot read.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let at = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(std::fs::read_to_string(&path).is_err());
        assert!(a.scope(&old, now + 1).is_ok(), "the keys read before stay");
        // The rotation in its place, under the time that look met.
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, oct("new", 2)).unwrap();
        stamp(at);
        assert_eq!(
            a.scope(&old, now + 2).err(),
            Some("no key has the token's kid"),
            "a file that could not be read was let be past the next look"
        );
        let new = a.mint(r#"{"sub":"alice"}"#).unwrap();
        assert!(a.scope(&new, now + 2).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An `exp` past what milliseconds in a `u64` hold: the token verifies
    /// (its `exp` is asked as an `f64`), and the instant a stream ends at
    /// is the furthest one, never a product that wrapped -- which ended a
    /// stream at once, and in a debug build panicked the connection's
    /// thread.
    #[test]
    fn an_exp_past_the_range_ends_nothing_early() {
        let a = access("notes read where owner = $jwt.sub");
        for exp in ["9223372036854775807", "18446744073709551615", "1e300"] {
            let token = a
                .mint(&format!(r#"{{"sub":"alice","exp":{exp}}}"#))
                .unwrap();
            let scope = a.scope(&token, unix_now()).unwrap();
            assert_eq!(scope.expires_ms(), Some(u64::MAX), "{exp}");
        }
        // One in range keeps its milliseconds.
        let token = a.mint(r#"{"sub":"alice","exp":4102444800}"#).unwrap();
        let scope = a.scope(&token, unix_now()).unwrap();
        assert_eq!(scope.expires_ms(), Some(4_102_444_800_000));
    }

    #[test]
    fn rules_bind_claims_and_roles() {
        let a = access(
            "# a comment\n\
             notes read,write where owner = $jwt.sub\n\
             posts read where published = true or author = $jwt.sub\n\
             posts write where author = $jwt.sub and team = $jwt.team\n\
             * read for dashboard\n",
        );
        let alice = a.scope(&a.mint(r#"{"sub":"alice"}"#).unwrap(), 0).unwrap();
        assert!(alice.readable("notes") && alice.readable("posts"));
        assert!(!alice.readable("secrets"));
        // The write rule names a claim alice's token lacks: it does not apply.
        assert!(alice.writable("posts", UPDATE).is_err());
        let Some(Some(Expr::Cmp(CmpOp::Eq, _, v))) = alice.filter("notes", INSERT) else {
            panic!("a bound filter");
        };
        assert_eq!(*v, Expr::Lit(Value::Text("alice".into())));

        let dash = a
            .scope(&a.mint(r#"{"sub":"d","role":"dashboard"}"#).unwrap(), 0)
            .unwrap();
        assert!(dash.readable("secrets"));
        assert!(matches!(dash.filter("secrets", READ), Some(None)));
        assert!(dash.writable("secrets", INSERT).is_err());

        for bad in [
            "notes",
            "notes admin",
            "notes read where",
            "notes read where $1 = 2",
            "notes append-only where owner = $jwt.sub",
            "notes append-only for admin",
            "notes read,update\nnotes append-only",
            "notes delete\n* append-only",
        ] {
            assert!(Access::new(SECRET, bad).is_err(), "{bad}");
        }
    }

    /// A token's rules ANDed over a caller's filter make a tree held to
    /// the limit a text's is: a filter of 512 levels under a rule's `and`
    /// is 513, refused in the limit's words wherever the two meet -- a
    /// `get`'s levels, a `set`'s and a `del`'s -- and one of 511 taken.
    #[test]
    fn a_rule_over_a_callers_filter_is_held_to_the_expression_limit() {
        let a = access("notes read,update,delete where owner = $jwt.sub\nlogs read\n");
        let alice = a.scope(&a.mint(r#"{"sub":"alice"}"#).unwrap(), 0).unwrap();
        // `n = 0 or ...`: a chain of `depth` levels.
        let chain = |depth: usize| {
            (0..depth)
                .map(|i| format!("n = {i}"))
                .collect::<Vec<_>>()
                .join(" or ")
        };
        let deep = MAX_EXPR_DEPTH;
        for (statement, ruled) in [
            ("get notes where", true),
            ("set notes {n: 1} where", true),
            ("del notes where", true),
            ("get logs where", false),
        ] {
            let text = |d: usize| format!("{statement} {}", chain(d));
            let stmt = fennec_ql::parse_one(&text(deep)).unwrap();
            match alice.rewrite(stmt) {
                // A collection the token reads whole ANDs nothing in.
                Ok(_) => assert!(!ruled, "{statement}"),
                Err(e) => {
                    assert!(ruled, "{statement}: {e}");
                    assert_eq!(e.to_string(), format!("query error: {TOO_DEEP}"));
                }
            }
            let stmt = fennec_ql::parse_one(&text(deep - 1)).unwrap();
            assert!(alice.rewrite(stmt).is_ok(), "{statement}");
        }
    }

    /// An inner `get`'s rules deepen the tree around it: over a collection
    /// read whole, which ANDs no rule of its own, the tree is measured
    /// again where the inner `get`s were held. Measured only where rules
    /// were ANDed, `get logs where not ... n in (get notes ...)`, 512
    /// levels as written, left the rewrite 516 levels deep.
    #[test]
    fn an_inner_gets_rules_are_held_to_the_limit_where_it_stands() {
        let a = access(
            "notes read,update,delete where owner = $jwt.sub or (shared = true and not \
             archived = true)\nlogs read,update,delete\n",
        );
        let alice = a.scope(&a.mint(r#"{"sub":"alice"}"#).unwrap(), 0).unwrap();
        // The rules are 4 levels and their `and` one more over the inner
        // `n = 1`: 4 more under the `in`, so 506 `not`s are 512.
        for verb in ["get logs where", "del logs where", "set logs {n: 1} where"] {
            for nots in [506, 507, 510] {
                let text = format!(
                    "{verb} {}n in (get notes select n where n = 1)",
                    "not ".repeat(nots)
                );
                let stmt = fennec_ql::parse_one(&text).unwrap();
                match alice.rewrite(stmt) {
                    Ok(st) => {
                        assert_eq!(nots, 506, "{verb}");
                        let (Statement::Select(Select { filter, .. })
                        | Statement::Delete { filter, .. }
                        | Statement::Update { filter, .. }) = st
                        else {
                            panic!("{verb}")
                        };
                        assert_eq!(filter.map(|f| f.depth()), Some(MAX_EXPR_DEPTH));
                    }
                    Err(e) => {
                        assert!(nots > 506, "{verb} {nots}: {e}");
                        assert_eq!(e.to_string(), format!("query error: {TOO_DEEP}"));
                    }
                }
            }
        }
    }

    /// Each write is granted on its own, and `append-only` takes updates
    /// and deletes from every scoped token, whatever `write` and `*` say.
    #[test]
    fn grants_are_per_operation_and_append_only_holds_every_token() {
        let a = access(
            "journal read,write where owner = $jwt.sub\n\
             journal append-only\n\
             events insert where user = $jwt.sub\n\
             notes read,insert,update where owner = $jwt.sub\n\
             * write for admin\n\
             * read for admin\n",
        );
        let alice = a.scope(&a.mint(r#"{"sub":"alice"}"#).unwrap(), 0).unwrap();
        assert!(alice.writable("journal", INSERT).is_ok());
        for op in [UPDATE, DELETE] {
            let e = alice.writable("journal", op).unwrap_err();
            assert!(matches!(e, Error::Denied(_)) && e.to_string().contains("append-only"));
        }
        // Inserted into, never read: not listed, and its reads refused.
        assert!(alice.writable("events", INSERT).is_ok());
        assert!(!alice.readable("events"));
        assert!(matches!(
            alice.restrict("events", None),
            Err(Error::Denied(_))
        ));
        assert!(matches!(
            alice.writable("events", DELETE),
            Err(Error::Denied(_))
        ));
        assert!(alice.writable("notes", UPDATE).is_ok());
        assert!(matches!(
            alice.writable("notes", DELETE),
            Err(Error::Denied(_))
        ));
        // A collection granted nothing does not exist.
        assert!(matches!(
            alice.writable("secrets", INSERT),
            Err(Error::NotFound(_))
        ));

        // A role claim may be a list.
        let admin = a
            .scope(
                &a.mint(r#"{"sub":"root","role":["ops","admin"]}"#).unwrap(),
                0,
            )
            .unwrap();
        assert!(admin.writable("secrets", DELETE).is_ok());
        assert!(admin.writable("journal", DELETE).is_err());
    }

    /// A line says one thing, and says it as the server reads it: refused at
    /// the start with what to write where it was taken as less -- a claim in
    /// a text as the text, a field list beside the whole grant as nothing, a
    /// list of collections as the name of one, a mark no editor shows as
    /// the first letter of a name.
    #[test]
    fn a_line_that_would_be_read_as_less_is_refused() {
        let refused = |policy: &str| match Access::new(SECRET, policy) {
            Err(why) => why,
            Ok(_) => panic!("{policy:?} was taken"),
        };
        let quoted = "stands inside a text: write the claim bare, as in `owner = $jwt.sub`";
        for (policy, claim) in [
            ("docs read where owner = \"$jwt.sub\"", "sub"),
            ("docs read where owner = '$jwt.sub'", "sub"),
            ("docs read where owner != 'x$jwt.team' for admin", "team"),
            (
                "docs read where owner = $jwt.sub or note = 'it\\'s $jwt.sub'",
                "sub",
            ),
            (
                "docs read where id in (get acl select doc where who = '$jwt.sub')",
                "sub",
            ),
        ] {
            let why = format!("policy line 1: `$jwt.{claim}` {quoted}");
            assert_eq!(refused(policy), why, "{policy}");
        }
        let one = "write one of them";
        for (grants, every, some, does) in [
            ("read,read(title)", "read", "read(title)", "shows"),
            ("read(title),insert,read", "read", "read(title)", "shows"),
            (
                "read,write,update(amount)",
                "write",
                "update(amount)",
                "changes",
            ),
            ("update(a, b),update", "update", "update(a, b)", "changes"),
        ] {
            let why =
                format!("policy line 1: `{every}` {does} every field and `{some}` some: {one}");
            assert_eq!(refused(&format!("docs {grants}")), why, "{grants}");
        }
        // One name, or `*`: a pattern, a list, a schema's name before a
        // table's and SQL's comment held nothing, by any line.
        let one = "one collection a line, or `*` for every one";
        for grant in ["append-only", "read"] {
            for (name, meant) in [
                ("ledger,docs", ""),
                ("ledger;docs", ""),
                ("ledger|docs", ""),
                ("public.ledger", ""),
                ("*.*", ""),
                ("**", ""),
                ("audit_*", ", and a line takes no pattern"),
                ("ledger,", ": write `ledger`"),
                ("\"ledger\"", ": write `ledger`"),
                ("'ledger'", ": write `ledger`"),
                ("`ledger`", ": write `ledger`"),
                ("\u{201c}ledger\u{201d}", ": write `ledger`"),
                ("[ledger]", ": write `ledger`"),
                ("ledger:", ": write `ledger`"),
                ("--ledger", ": write `ledger`"),
                ("\u{feff}my-ledger", ": write `my-ledger`"),
            ] {
                let why = format!("policy line 2: {one}: `{name}` is no collection's name{meant}");
                let policy = format!("docs read\n{name} {grant}\n");
                assert_eq!(refused(&policy), why, "{name}");
            }
        }
        // And one role: a list of them was a role no token holds, and the
        // line granted nobody anything.
        for role in [
            "admin,editor",
            "admin;",
            "admin|editor",
            "'admin'",
            "`admin`",
            "admin\"",
            "*",
        ] {
            for line in [
                "docs read",
                "docs read where owner = $jwt.sub",
                "transfer call",
                "paid wake",
            ] {
                let why = refused(&format!("{line} for {role}"));
                let is = format!("policy line 1: one role a line: `for {role}` -- write a line");
                assert!(why.starts_with(&is), "{why}");
            }
        }
        assert_eq!(
            refused("\u{feff}docs append-only\ndocs read,insert,delete for admin\n"),
            "policy line 1: the file begins with a byte order mark: save it as UTF-8 without one"
        );
        // The nearest that stay: a quoted claim's own name, a `$` in a text,
        // two lines widening each other, a list of each grant, CRLF ends.
        for policy in [
            "docs read where grp = $jwt.\"cognito:groups\" and note = 'costs $jwt or more'",
            "docs read(title)\r\ndocs read for admin\r\n",
            "ledger read,insert,update(amount)\nledger update for admin",
            "docs read(a),read(b),update(a),update(b)",
            "my-coll append-only\nmy-coll read,insert",
            "\u{fc}r\u{fc}nler read\n1st append-only\n* append-only",
            "docs read for \"admin,editor\"\ndocs read for org:admin\ndocs read for /staff/a.b",
            "transfer, refund call",
        ] {
            assert!(Access::new(SECRET, policy).is_ok(), "{policy}");
        }
    }

    /// What a transition asks of the row before, written out.
    #[test]
    fn a_transition_picks_by_what_the_row_before_can_answer() {
        let before = |filter: &str| {
            let r = rule(&format!("orders update where {filter}"), 1).unwrap();
            assert!(r.transition, "{filter}");
            r.before.map(|e| format!("{e:?}"))
        };
        let get = |filter: &str| {
            let Statement::Select(s) =
                fennec_ql::parse_one(&format!("get _ where {filter}")).unwrap()
            else {
                unreachable!()
            };
            Some(format!("{:?}", s.filter.unwrap()))
        };
        assert_eq!(
            before(r#"status = "ready" and new.status = "cancelled""#),
            get(r#"status = "ready""#)
        );
        assert_eq!(
            before(r#"(status = "a" and new.status = "b") or (status = "c" and new.status = "d")"#),
            get(r#"status = "a" or status = "c""#)
        );
        assert_eq!(
            before(r#"not (status = "a" or new.status = "b") and owner = "u""#),
            get(r#"not (status = "a") and owner = "u""#)
        );
        // Nothing of the row before asked: every row.
        assert_eq!(before(r#"new.x = 1 or owner = "u""#), None);
        assert_eq!(before(r#"new.status = "x""#), None);
        assert_eq!(before(r#"not (new.status = "x")"#), None);
        // A term reading both rows is the pair's; a value the rule writes is
        // held to its kind.
        assert_eq!(
            before("new.n = n + 1 and run_at <= 5"),
            get("run_at <= 5 and run_at > true")
        );
        // A rule naming no `new.` is no transition.
        assert!(
            !rule(r#"orders update where status = "new.x""#, 1)
                .unwrap()
                .transition
        );
    }

    /// A row the pair admits is never left out by what the row before
    /// answers: every filter of up to three levels over two terms of the
    /// row before, two of the row after and one of both, against every
    /// assignment of 0, 1 and null to the four fields.
    #[test]
    fn what_the_row_before_answers_admits_every_row_the_pair_does() {
        struct Row([Value; 4]);
        impl RowAccess for Row {
            fn id(&self) -> DocId {
                1
            }
            fn field(&mut self, name: &str) -> Result<Value> {
                let at = ["a", "b", "new.n", "new.m"].iter().position(|f| *f == name);
                Ok(self.0[at.unwrap()].clone())
            }
        }
        let terms: Vec<Expr> = ["a = 1", "b = 1", "new.n = 1", "new.m = 1", "a = new.m"]
            .iter()
            .map(|t| {
                let Statement::Select(s) =
                    fennec_ql::parse_one(&format!("get _ where {t}")).unwrap()
                else {
                    unreachable!()
                };
                s.filter.unwrap()
            })
            .collect();
        let not = |e: &Expr| Expr::Not(Box::new(e.clone()));
        let mut one: Vec<Expr> = terms.to_vec();
        one.extend(terms.iter().map(not));
        let mut two = Vec::new();
        for x in &one {
            for y in &one {
                two.push(Expr::And(Box::new(x.clone()), Box::new(y.clone())));
                two.push(Expr::Or(Box::new(x.clone()), Box::new(y.clone())));
            }
        }
        let negated: Vec<Expr> = two.iter().map(not).collect();
        two.extend(negated);
        let mut every = one.clone();
        every.extend(two.iter().cloned());
        for x in &two {
            for y in &terms {
                every.push(Expr::And(Box::new(x.clone()), Box::new(y.clone())));
                every.push(Expr::Or(Box::new(y.clone()), Box::new(x.clone())));
            }
        }
        let registry = Registry::with_builtins();
        let ctx = EvalCtx {
            params: &[],
            registry: &registry,
            clock: None,
        };
        let values = [Value::Int(0), Value::Int(1), Value::Null];
        for e in &every {
            let loose = relaxed(e.clone(), &|name| name.starts_with(NEW));
            for k in 0..81 {
                let v = |i: u32| values[(k / 3usize.pow(i)) % 3].clone();
                let mut row = Row([v(0), v(1), v(2), v(3)]);
                if !truthy(&eval(e, &mut row, &ctx).unwrap()) {
                    continue;
                }
                let admitted = match &loose {
                    None => true,
                    Some(l) => truthy(&eval(l, &mut row, &ctx).unwrap()),
                };
                assert!(admitted, "{e:?} as {loose:?} over {:?}", row.0);
            }
        }
    }

    /// An HS256 token for `claims` exactly as given: `mint` stamps what
    /// claims leave out.
    fn signed(claims: &str) -> String {
        let head = b64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let body = b64url_encode(claims.as_bytes());
        let sig = hmac_sha256(SECRET, format!("{head}.{body}").as_bytes());
        format!("{head}.{body}.{}", b64url_encode(&sig))
    }

    /// Told issuers, audiences and clients, a token is taken only where it
    /// names one of each; told none, whatever it names, or not.
    #[test]
    fn whom_a_token_is_for_is_asked_where_told() {
        let told = |d: Demands| access("").demanding(d);
        let ask = |a: &Access, claims: &str| a.verify(&signed(claims), 1_000).map(|_| ());
        let iss = told(Demands {
            issuers: vec!["https://a.example/".into(), "https://b.example".into()],
            ..Demands::default()
        });
        assert_eq!(
            ask(&iss, r#"{"iss":"https://a.example/","exp":2000}"#),
            Ok(())
        );
        assert_eq!(
            ask(&iss, r#"{"iss":"https://b.example","exp":2000}"#),
            Ok(())
        );
        for wrong in [
            r#"{"iss":"https://a.example","exp":2000}"#,
            r#"{"iss":"https://c.example","exp":2000}"#,
            r#"{"iss":["https://a.example/"],"exp":2000}"#,
            r#"{"iss":null,"exp":2000}"#,
            r#"{"exp":2000}"#,
        ] {
            assert_eq!(ask(&iss, wrong), Err(NO_ISSUER), "{wrong}");
        }

        let aud = told(Demands {
            audiences: vec!["notes-api".into()],
            ..Demands::default()
        });
        assert_eq!(ask(&aud, r#"{"aud":"notes-api","exp":2000}"#), Ok(()));
        assert_eq!(
            ask(&aud, r#"{"aud":["other","notes-api"],"exp":2000}"#),
            Ok(())
        );
        for wrong in [
            r#"{"aud":"other","exp":2000}"#,
            r#"{"aud":["other"],"exp":2000}"#,
            r#"{"aud":[],"exp":2000}"#,
            r#"{"aud":{"notes-api":true},"exp":2000}"#,
            r#"{"exp":2000}"#,
        ] {
            assert_eq!(ask(&aud, wrong), Err(NO_AUDIENCE), "{wrong}");
        }

        // `azp` where the token names one, `client_id` (Cognito's access
        // tokens) where it names none.
        let client = told(Demands {
            clients: vec!["app-1".into()],
            ..Demands::default()
        });
        assert_eq!(ask(&client, r#"{"azp":"app-1","exp":2000}"#), Ok(()));
        assert_eq!(ask(&client, r#"{"client_id":"app-1","exp":2000}"#), Ok(()));
        for wrong in [
            r#"{"azp":"app-2","client_id":"app-1","exp":2000}"#,
            r#"{"client_id":"app-2","exp":2000}"#,
            r#"{"aud":"app-1","exp":2000}"#,
        ] {
            assert_eq!(ask(&client, wrong), Err(NO_CLIENT), "{wrong}");
        }

        // An empty text names nothing: a server told one takes no token.
        let empty = told(Demands {
            issuers: vec![String::new()],
            ..Demands::default()
        });
        assert_eq!(ask(&empty, r#"{"iss":"","exp":2000}"#), Err(NO_ISSUER));

        // Told none, nothing is asked of them.
        let open = access("");
        assert_eq!(
            ask(&open, r#"{"iss":5,"aud":{},"azp":[],"exp":2000}"#),
            Ok(())
        );

        // A token kept before the demands were is let go by them.
        let a = access("");
        let t = signed(r#"{"iss":"https://c.example","exp":2000}"#);
        assert!(a.verify(&t, 1_000).is_ok());
        let a = a.demanding(Demands {
            issuers: vec!["https://a.example/".into()],
            ..Demands::default()
        });
        assert_eq!(a.verify(&t, 1_000).unwrap_err(), NO_ISSUER);

        // A refusal names the check, never the value the token holds.
        for why in [NO_ISSUER, NO_AUDIENCE, NO_CLIENT] {
            assert!(!why.contains("example") && !why.contains("app-"), "{why}");
        }

        // A token minted here is one the server takes: the first of each
        // stamped where the claims name none, never over one they name.
        let all = told(Demands {
            issuers: vec!["https://a.example/".into()],
            audiences: vec!["notes-api".into(), "x".into()],
            clients: vec!["app-1".into()],
            ..Demands::default()
        });
        let minted = all.mint(r#"{"sub":"alice"}"#).unwrap();
        assert!(all.verify(&minted, unix_now()).is_ok());
        let body = minted.split('.').nth(1).unwrap();
        let body = String::from_utf8(b64url_decode(body).unwrap()).unwrap();
        assert!(
            body.contains(r#""iss":"https://a.example/""#)
                && body.contains(r#""aud":"notes-api""#)
                && body.contains(r#""azp":"app-1""#),
            "{body}"
        );
        let other = all.mint(r#"{"sub":"alice","aud":"y"}"#).unwrap();
        assert_eq!(all.verify(&other, unix_now()).unwrap_err(), NO_AUDIENCE);
        assert!(all.mint("{}").is_ok() && all.mint(" { } ").is_ok());
    }

    /// `for <role>` reads the claim the server names, a text or a list
    /// holding the role; `role` unless told.
    #[test]
    fn a_role_is_read_from_the_claim_named() {
        let policy = "notes read for editors\n";
        let reads = |a: &Access, claims: &str| {
            a.scope(&a.mint(claims).unwrap(), 0)
                .unwrap()
                .readable("notes")
        };
        let plain = access(policy);
        assert!(reads(&plain, r#"{"sub":"a","role":"editors"}"#));
        assert!(reads(&plain, r#"{"sub":"a","role":["x","editors"]}"#));
        assert!(!reads(
            &plain,
            r#"{"sub":"a","cognito:groups":["editors"]}"#
        ));
        let groups = access(policy).demanding(Demands {
            role_claim: "cognito:groups".into(),
            ..Demands::default()
        });
        assert!(reads(
            &groups,
            r#"{"sub":"a","cognito:groups":["editors"]}"#
        ));
        assert!(reads(&groups, r#"{"sub":"a","cognito:groups":"editors"}"#));
        // The claim named, and no other: `role` is a claim like any there.
        assert!(!reads(&groups, r#"{"sub":"a","role":"editors"}"#));
        assert!(!reads(
            &groups,
            r#"{"sub":"a","cognito:groups":["readers"]}"#
        ));
        // Neither a number nor an object compared as text.
        assert!(!reads(
            &groups,
            r#"{"sub":"a","cognito:groups":{"editors":1}}"#
        ));
    }

    /// `$jwt."<name>"` names a claim of any characters, top-level; a path
    /// into a nested one is refused at startup.
    #[test]
    fn a_quoted_claim_name_is_read_whole() {
        let a = access(
            "notes read where team in $jwt.\"cognito:groups\"\n\
             posts read,write where owner = $jwt.\"https://example.com/user\" and org = $jwt.org\n\
             docs read where owner = $jwt.\"sub\"\n",
        );
        let s = a
            .scope(
                &a.mint(
                    r#"{"sub":"alice","org":"o1","cognito:groups":["t1","t2"],"https://example.com/user":"u9"}"#,
                )
                .unwrap(),
                0,
            )
            .unwrap();
        let Some(Some(Expr::In(_, items))) = s.filter("notes", READ) else {
            panic!("an in list");
        };
        assert_eq!(
            items,
            vec![
                Expr::Lit(Value::Text("t1".into())),
                Expr::Lit(Value::Text("t2".into()))
            ]
        );
        let Some(Some(Expr::And(owner, _))) = s.filter("posts", INSERT) else {
            panic!("an and");
        };
        let Expr::Cmp(CmpOp::Eq, _, v) = *owner else {
            panic!("owner = ...");
        };
        assert_eq!(*v, Expr::Lit(Value::Text("u9".into())));
        let Some(Some(Expr::Cmp(CmpOp::Eq, _, v))) = s.filter("docs", READ) else {
            panic!("owner = ...");
        };
        assert_eq!(*v, Expr::Lit(Value::Text("alice".into())));
        // `$jwt."sub"` and `$jwt.sub` are one claim, one parameter.
        let r = rule(
            r#"notes read where owner = $jwt."sub" or editor = $jwt.sub"#,
            1,
        )
        .unwrap();
        assert_eq!(r.claims, vec!["sub".to_string()]);
        // A dot inside the quotes is part of the name.
        let r = rule(r#"notes read where owner = $jwt."a.b""#, 1).unwrap();
        assert_eq!(r.claims, vec!["a.b".to_string()]);

        for (bad, says) in [
            ("notes read where x = $jwt.app_metadata.role", "top-level"),
            (
                r#"notes read where x = $jwt."app_metadata".role"#,
                "top-level",
            ),
            (
                r#"notes read where x = $jwt.app_metadata."role""#,
                "top-level",
            ),
            (
                r#"notes read where x in $jwt."https://x/".roles"#,
                "top-level",
            ),
            (r#"notes read where x = $jwt."open"#, "not closed"),
            (r#"notes read where x = $jwt."""#, "names no claim"),
            (r#"notes read where x = $jwt."a\"b""#, "no `\\`"),
            ("notes read where x = $jwt.", "names no claim"),
            ("notes read where x = $jwt.'sub'", "names no claim"),
        ] {
            let e = Access::new(SECRET, bad).err().unwrap_or_default();
            assert!(e.contains(says), "{bad}: {e}");
        }
    }

    /// `in $jwt.rooms` takes a list claim's values, and a token listing
    /// more than the bound is refused.
    #[test]
    fn a_list_claim_is_spread_into_in() {
        let a = access(
            "messages read,insert where room in $jwt.rooms\n\
             rooms read where id in [$jwt.rooms, 0]\n",
        );
        let s = a
            .scope(&a.mint(r#"{"sub":"a","rooms":["r1","r2"]}"#).unwrap(), 0)
            .unwrap();
        let Some(Some(Expr::In(_, items))) = s.filter("messages", READ) else {
            panic!("an in list");
        };
        assert_eq!(
            items,
            vec![
                Expr::Lit(Value::Text("r1".into())),
                Expr::Lit(Value::Text("r2".into()))
            ]
        );
        // Numbers stay as written, not a vector's f32s.
        let s = a
            .scope(&a.mint(r#"{"sub":"a","rooms":[123456789]}"#).unwrap(), 0)
            .unwrap();
        let Some(Some(Expr::In(_, items))) = s.filter("rooms", READ) else {
            panic!("an in list");
        };
        assert_eq!(
            items,
            vec![Expr::Lit(Value::Int(123456789)), Expr::Lit(Value::Int(0))]
        );
        // A text claim is a list of one.
        let s = a
            .scope(&a.mint(r#"{"sub":"a","rooms":"r1"}"#).unwrap(), 0)
            .unwrap();
        let Some(Some(Expr::In(_, items))) = s.filter("messages", READ) else {
            panic!("an in list");
        };
        assert_eq!(items.len(), 1);
        let many: Vec<String> = (0..=MAX_CLAIM_VALUES)
            .map(|i| format!("\"r{i}\""))
            .collect();
        let claims = format!(r#"{{"sub":"a","rooms":[{}]}}"#, many.join(","));
        assert!(a.scope(&a.mint(&claims).unwrap(), 0).is_err());
    }

    /// SQL's `= any($jwt.rooms)` is `in $jwt.rooms`, and `<> all(..)` its
    /// `not`: one rule however it is spelled, bound to the same list and
    /// held by the same checks -- a list of none, or past the bound, alike.
    #[test]
    fn a_list_claim_after_any_is_the_list_after_in() {
        let rules = |m: &str, n: &str, t: &str| {
            access(&format!(
                "messages read where {m}\n\
                 notes read where {n}\n\
                 teams read where team in (get members select team where {t})\n\
                 members read\n"
            ))
        };
        let a = rules(
            "room in $jwt.rooms",
            "not (room in $jwt.rooms)",
            "user in $jwt.rooms",
        );
        let b = rules(
            "room = any($jwt.rooms)",
            "room <> all($jwt.rooms)",
            "user = any($jwt.rooms)",
        );
        let lists = |x: &Access| x.rules.iter().map(|r| r.lists.clone()).collect::<Vec<_>>();
        assert_eq!(lists(&a), lists(&b));
        let many: Vec<String> = (0..=MAX_CLAIM_VALUES)
            .map(|i| format!("\"r{i}\""))
            .collect();
        let many = format!(r#"{{"sub":"a","rooms":[{}]}}"#, many.join(","));
        for claims in [
            r#"{"sub":"a","rooms":["r1","r2"]}"#,
            r#"{"sub":"a","rooms":[123456789, 2]}"#,
            r#"{"sub":"a","rooms":"r1"}"#,
            r#"{"sub":"a","rooms":[]}"#,
            r#"{"sub":"a","rooms":["r1",null]}"#,
            r#"{"sub":"a"}"#,
            &many,
        ] {
            let scope = |x: &Access| x.scope(&x.mint(claims).unwrap(), 0);
            let (sa, sb) = match (scope(&a), scope(&b)) {
                (Ok(sa), Ok(sb)) => (sa, sb),
                (Err(_), Err(_)) => continue,
                _ => panic!("{claims}: one spelling refused"),
            };
            for c in ["messages", "notes", "teams"] {
                assert_eq!(sa.readable(c), sb.readable(c), "{c} {claims}");
                assert_eq!(sa.filter(c, READ), sb.filter(c, READ), "{c} {claims}");
            }
        }
        assert!(b.scope(&b.mint(&many).unwrap(), 0).is_err());
    }

    /// A claim held as `null`, `""`, an object, a list where one value is
    /// read or a list holding any of those is a claim the token lacks: the
    /// rule naming it does not apply. Where a rule reads a claim as a list
    /// alone -- an `in`'s list, the list `has` looks in -- a list is a
    /// value, every value in it one.
    #[test]
    fn a_claim_no_rule_can_compare_is_no_claim() {
        let a = access(
            "notes read where owner = $jwt.sub\n\
             rooms read where id in [$jwt.rooms, 0]\n\
             posts read where $jwt.rooms has room\n\
             mixed read where room in $jwt.rooms or owner = $jwt.rooms\n\
             teams read where team in (get members select team where user = $jwt.sub)\n\
             members read where user = $jwt.sub\n",
        );
        let lists = |name: &str| {
            let r = a
                .rules
                .iter()
                .find(|r| r.collection.as_deref() == Some(name));
            r.unwrap().lists.clone()
        };
        assert_eq!(lists("notes"), [false]);
        assert_eq!(lists("rooms"), [true]);
        assert_eq!(lists("posts"), [true]);
        assert_eq!(lists("mixed"), [false]);
        assert_eq!(lists("teams"), [false]);

        let readable = |claims: &str| {
            let s = a.scope(&a.mint(claims).unwrap(), 0).unwrap();
            ["notes", "rooms", "posts", "mixed", "teams"]
                .into_iter()
                .filter(|c| s.readable(c))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            readable(r#"{"sub":"a","rooms":["r1",2]}"#),
            ["notes", "rooms", "posts", "teams"]
        );
        assert_eq!(readable(r#"{"sub":"a","rooms":"r1"}"#).len(), 5);
        assert_eq!(readable(r#"{"sub":7,"rooms":[]}"#).len(), 4);
        assert_eq!(readable(r#"{"sub":true,"rooms":1.5}"#).len(), 5);
        for nobody in [
            r#"{"sub":null,"rooms":null}"#,
            r#"{"sub":"","rooms":""}"#,
            r#"{"sub":{"id":"a"},"rooms":{"r":1}}"#,
            r#"{"sub":["a"],"rooms":["r1",null]}"#,
            r#"{"sub":[],"rooms":["r1",""]}"#,
            r#"{"sub":[null],"rooms":[["r1"]]}"#,
            r#"{"rooms":["r1",{"r":1}]}"#,
        ] {
            assert!(readable(nobody).is_empty(), "{nobody}");
        }
        // A parameter of the policy's own stood for whichever claim the
        // rewrite numbered so -- `$3` after three claims for the third --
        // and after fewer for nothing, panicking every request.
        for bad in [
            "notes read where owner = $3",
            "notes read where owner = $jwt.sub or x = $2",
            "notes read where a = $jwt.a or b = $jwt.b or c = $jwt.c or d = $3",
            "notes read where title = \"$1\"",
        ] {
            let why = Access::new(SECRET, bad).err().expect(bad);
            assert!(why.contains("by claim, `$jwt.<claim>`"), "{bad}: {why}");
        }
    }

    /// `""` is no one: a subject of `""` kept its Idempotency-Keys under
    /// the server token's. A tenant claim present but naming no tenant
    /// reaches none, even where a token without the claim reaches every one.
    #[test]
    fn an_empty_subject_is_none_and_a_tenant_claim_naming_none_reaches_none() {
        let a = access("").demanding(Demands {
            unbound_tenants: true,
            ..Demands::default()
        });
        let scope = |claims: &str| a.scope(&a.mint(claims).unwrap(), 0).unwrap();
        assert_eq!(scope(r#"{"sub":""}"#).subject(), None);
        assert_eq!(scope(r#"{"sub":5}"#).subject(), None);
        assert_eq!(scope(r#"{"sub":"a"}"#).subject(), Some("a"));
        assert_eq!(scope(r#"{"sub":"a"}"#).reaches("acme"), Ok(()));
        assert_eq!(scope(r#"{"tenant":["acme",""]}"#).reaches("acme"), Ok(()));
        assert_eq!(
            scope(r#"{"tenant":"acme"}"#).reaches("globex"),
            Err("this token is for another tenant")
        );
        for none in ["null", "\"\"", "0", "false", "{}", "[]", "[null, \"\", 3]"] {
            assert_eq!(
                scope(&format!(r#"{{"tenant":{none}}}"#)).reaches("acme"),
                Err("this token's tenant claim names no tenant"),
                "{none}"
            );
        }
    }

    /// An ordered comparison with a claim holds the other side to the
    /// claim's kind on the side the comparison leaves open: under an even
    /// number of `not`s by the edge beside it, under an odd one by what
    /// ranks past the other. A text that reads as a time takes a text's
    /// lower edge or a time's; `=` asks nothing more, and a `!=` both.
    #[test]
    fn an_ordered_claim_is_held_to_its_kind() {
        let a = access(
            "files read where level <= $jwt.c\n\
             people read where $jwt.c < name\n\
             notes read where owner = $jwt.c\n\
             negated read where not (level > $jwt.c)\n\
             other read where level != $jwt.c\n\
             listed read where level not in [$jwt.c]\n",
        );
        let filter = |c: &str, collection: &str| {
            let s = a
                .scope(&a.mint(&format!(r#"{{"c":{c}}}"#)).unwrap(), 0)
                .unwrap();
            s.filter(collection, READ).unwrap().unwrap()
        };
        let lit = |v: Value| Box::new(Expr::Lit(v));
        let edge = |op, v| Expr::Cmp(op, Box::new(Expr::Field("level".into())), lit(v));
        let held = |e: Expr| match e {
            Expr::And(_, held) => Some(*held),
            Expr::Cmp(..) => None,
            e => panic!("{e:?}"),
        };
        let blank = || Value::Text(String::new());
        assert_eq!(
            held(filter("5", "files")),
            Some(edge(CmpOp::Gt, Value::Bool(true)))
        );
        assert_eq!(
            held(filter("\"top\"", "files")),
            Some(edge(CmpOp::Ge, blank()))
        );
        assert_eq!(
            held(filter("\"2026-07-01T00:00:00Z\"", "files")),
            Some(Expr::Or(
                Box::new(edge(CmpOp::Ge, blank())),
                Box::new(edge(CmpOp::Ge, Value::Text(EARLIEST.into())))
            ))
        );
        assert_eq!(held(filter("true", "files")), None);
        let name = |op, v| Expr::Cmp(op, Box::new(Expr::Field("name".into())), lit(v));
        assert_eq!(held(filter("5", "people")), Some(name(CmpOp::Lt, blank())));
        assert_eq!(
            held(filter("\"b\"", "people")),
            Some(name(CmpOp::Lt, Value::Bytes(vec![0xFF])))
        );
        assert_eq!(
            held(filter("false", "people")),
            Some(name(CmpOp::Le, Value::Bool(true)))
        );
        assert_eq!(held(filter("5", "notes")), None);
        // Under a `not`: what ranks below the claim's kind, beside the
        // comparison it does not pass.
        let not = |c: &str, collection: &str| match filter(c, collection) {
            Expr::Not(inner) => *inner,
            e => panic!("{e:?}"),
        };
        let or = |a, b| Expr::Or(Box::new(a), Box::new(b));
        let below = || edge(CmpOp::Le, Value::Bool(true));
        assert_eq!(
            not("5", "negated"),
            or(edge(CmpOp::Gt, Value::Int(5)), below())
        );
        assert_eq!(not("true", "negated"), edge(CmpOp::Gt, Value::Bool(true)));
        // Another value than the claim is one of its kind: past neither edge.
        let neither = |a, b| Some(Expr::Not(Box::new(or(a, b))));
        assert_eq!(
            held(filter("5", "other")),
            neither(below(), edge(CmpOp::Ge, blank()))
        );
        assert_eq!(
            held(filter("\"top\"", "other")),
            neither(
                edge(CmpOp::Lt, blank()),
                edge(CmpOp::Ge, Value::Bytes(vec![0xFF]))
            )
        );
        // Of a list, each value's, a kind once.
        let Expr::Or(listed, past) = not("[5,6]", "listed") else {
            panic!("an or");
        };
        assert!(matches!(&*listed, Expr::In(_, items) if items.len() == 2));
        assert_eq!(*past, or(below(), edge(CmpOp::Ge, blank())));
    }

    /// A value the rule writes is held as a claim of its kind is where it is
    /// ordered by, on either side and under a `not`, and what the start says
    /// of a declared field ([`alike`]) is what comes of every value it holds:
    /// no row where the kinds differ, the plain comparison's rows where they
    /// do not. A claim is held in a `!=`, an `=` and a list too, where the
    /// rule's own value stands as it is written. A `null` answers as the
    /// rule written out, and inside a value the comparison is left alone.
    #[test]
    fn a_rule_s_own_value_is_held_as_a_claim_is() {
        let registry = Registry::default();
        let ctx = EvalCtx {
            params: &[],
            registry: &registry,
            clock: None,
        };
        let holds = |e: &Expr, v: &Value| {
            let doc = Document {
                id: 1,
                fields: vec![("x".into(), v.clone())],
            };
            let schema = Schema::new("c", vec![Field::new("x", DataType::Json)]).unwrap();
            truthy(&eval(e, &mut Written(&doc, &schema), &ctx).unwrap())
        };
        let samples = [
            (
                DataType::Int,
                vec![Value::Int(i64::MIN), Value::Int(1), Value::Int(i64::MAX)],
            ),
            (
                DataType::Float,
                vec![Value::Float(-0.5), Value::Float(1e300)],
            ),
            (
                DataType::Timestamp,
                vec![Value::Timestamp(0), Value::Timestamp(1_700_000_000_000)],
            ),
            (DataType::Bool, vec![Value::Bool(false), Value::Bool(true)]),
            (
                DataType::Text,
                ["", "3", "z", "2021-01-01"]
                    .map(|t| Value::Text(t.into()))
                    .to_vec(),
            ),
            (
                DataType::Bytes,
                vec![Value::Bytes(vec![0x20]), Value::Bytes(vec![0x7A])],
            ),
            // One of numbers from 0 to 255 is bytes ([`kind_held`]).
            (
                DataType::Vector(1, VecPrec::F32),
                vec![Value::Vector(vec![0.5]), Value::Vector(vec![-1.0])],
            ),
        ];
        let written = [
            "3",
            "-3",
            "2.5",
            "'3'",
            "'2021'",
            "'2021-01-01'",
            "true",
            "false",
        ];
        let one = |text: &str| rule(&format!("c read where {text}"), 1).unwrap();
        // What a token's read is held to, and what it is under a `not`: a
        // claim of the value as the value.
        let held = |text: &str, claims: &[Value]| {
            bind_held(&one(text).held[0].clone().unwrap(), claims, true)
        };
        let under = |text: &str, claims: &[Value]| {
            bind_held(&one(text).held[1].clone().unwrap(), claims, false)
        };
        // The comparisons a row of a field of type `ty` is asked, as the
        // engine binds them.
        fn left(e: &Expr, schema: &Schema) -> usize {
            match fennec_core::engine::seen(schema, e) {
                Expr::And(a, b) | Expr::Or(a, b) => left(a, schema) + left(b, schema),
                Expr::Not(a) => left(a, schema),
                _ => 1,
            }
        }
        let null = Value::Null;
        for (ty, values) in &samples {
            let schema = Schema::new("c", vec![Field::new("x", ty.clone())]).unwrap();
            // What the type answers: every edge, but the one below a time,
            // which one before the year 0 is under.
            let answered = !matches!(ty, DataType::Bytes | DataType::Vector(..));
            let time = |v: &Value| *ty == DataType::Timestamp && matches!(v, Value::Text(_));
            for lit in written {
                for op in ["<", "<=", ">", ">=", "=", "!="] {
                    let plain = one(&format!("x {op} {lit}")).filter.unwrap();
                    let Expr::Cmp(_, _, v) = &plain else {
                        panic!("{plain:?}")
                    };
                    let Expr::Lit(v) = &**v else { panic!("{v:?}") };
                    let alike = alike(ty, v);
                    if alike && answered {
                        for text in [format!("x {op} $jwt.c"), format!("not (x {op} $jwt.c)")] {
                            let e = held(&text, std::slice::from_ref(v));
                            let asked = left(&e, &schema);
                            assert!(asked <= 1 + time(v) as usize, "{ty:?} {text} {lit}: {e:?}");
                        }
                    }
                    let turned = match op {
                        "<" => ">",
                        "<=" => ">=",
                        ">" => "<",
                        ">=" => "<=",
                        op => op,
                    };
                    let claim = std::slice::from_ref(v);
                    for value in values.iter().chain([&null]) {
                        let as_written = holds(&plain, value);
                        for (text, claims) in [
                            (format!("x {op} {lit}"), &[][..]),
                            (format!("{lit} {turned} x"), &[]),
                            (format!("x {op} $jwt.c"), claim),
                            (format!("$jwt.c {turned} x"), claim),
                        ] {
                            let own = claims.is_empty() && matches!(op, "=" | "!=");
                            let (yes, no) = match own || value.is_null() || alike {
                                true => (as_written, !as_written),
                                false => (false, false),
                            };
                            let given = holds(&held(&text, claims), value);
                            assert_eq!(given, yes, "{ty:?} {text} {value:?}");
                            let not = holds(&held(&format!("not ({text})"), claims), value);
                            assert_eq!(not, no, "{ty:?} not {text} {value:?}");
                            let turned = !holds(&under(&text, claims), value);
                            assert_eq!(turned, no, "{ty:?} {text} {value:?}");
                        }
                    }
                }
            }
            // One of a list is found where it is, and is none of it where it
            // is another than each: of each one's kind.
            for list in [
                "3",
                "'3'",
                "'3', 'z'",
                "3, '3'",
                "true, 'z', null",
                "'2021-01-01', 'b'",
                "'2021', 2.5",
            ] {
                let plain = one(&format!("x in ({list})")).filter.unwrap();
                let Expr::In(_, items) = &plain else {
                    panic!("{plain:?}")
                };
                let mut of = Vec::new();
                for i in items {
                    let Expr::Lit(v) = i else { panic!("{i:?}") };
                    of.push(v.clone());
                }
                let every = (of.iter()).all(|v| v.is_null() || alike(ty, v));
                let claim = [Value::List(of)];
                for value in values.iter().chain([&null]) {
                    let found = holds(&plain, value);
                    for (text, claims) in [
                        (format!("x in ({list})"), &[][..]),
                        (format!("[{list}] has x"), &[]),
                        ("x in [$jwt.c]".into(), &claim[..]),
                        ("$jwt.c has x".into(), &claim[..]),
                    ] {
                        let no = !found && (claims.is_empty() || every || value.is_null());
                        let given = holds(&held(&text, claims), value);
                        assert_eq!(given, found, "{ty:?} {text} {value:?}");
                        let not = holds(&held(&format!("not ({text})"), claims), value);
                        assert_eq!(not, no, "{ty:?} not {text} {list} {value:?}");
                        let turned = !holds(&under(&text, claims), value);
                        assert_eq!(turned, no, "{ty:?} {text} {list} {value:?}");
                    }
                }
            }
        }
        // Left as written: a comparison inside a value, a distance, a number
        // whatever the row holds, two values, what is told apart by a value
        // of the rule's own, and one beside a claim, which is held to the
        // claim's kind as it is bound.
        for text in [
            "(x <= '3') = true",
            "x != '3'",
            "not (x = '3')",
            "x not in ('3', 'z')",
            "case when x > 3 then 1 else 0 end = 1",
            "distance(at, [1, 2]) < 500",
            "3 <= '3'",
            "$jwt.c <= 5",
            "$jwt.c != 'a'",
            "x <= $jwt.c",
            "x != $jwt.c",
            "not (x in [$jwt.c, 'a'])",
            "not (['a'] has $jwt.c)",
        ] {
            let r = one(text);
            let as_written = |h: &Option<Arc<Expr>>| h.as_deref() == r.filter.as_ref();
            assert!(r.held.iter().all(as_written), "{text}: {:?}", r.held);
        }
    }

    /// A claim whose kind a rule cannot hold -- inside a call or a sum, or
    /// compared in order inside a value -- stops the server at startup;
    /// one compared bare, under `and`, `or`, `not` or in an inner `get`'s
    /// condition, is taken.
    #[test]
    fn a_claim_held_nowhere_is_refused_at_startup() {
        for bad in [
            "files read where level <= lower($jwt.c)",
            "files read where coalesce($jwt.c, 0) >= level",
            "files read where least(level, $jwt.c) = level",
            "files read where owner = upper($jwt.sub)",
            "files read where level < $jwt.c * 2",
            "files read where (level <= $jwt.c) = true",
            "files read where ((level <= $jwt.c) and x) = true",
            "files read where (level <= $jwt.c) is null",
            "files read where case when level <= $jwt.c then 1 else 0 end = 1",
            "files read where id in (get other select x where y = lower($jwt.c))",
            // `like`'s pattern is exempt as the claim it is, not a call
            // over one; the text matched is no claim.
            "files read where path like lower($jwt.home)",
            "files read where $jwt.home like path",
        ] {
            assert!(Access::new(SECRET, bad).is_err(), "{bad}");
        }
        for good in [
            "files read where level <= $jwt.c or not (level > $jwt.d)",
            "files read where (level = $jwt.c) = true",
            "files read where id in (get other select x where not (y > $jwt.c))",
            "files read where room in [$jwt.rooms, 'lobby'] and $jwt.rooms has room",
            "files read where level <= length(name)",
            "files read where path like $jwt.home",
            "files read where email ilike $jwt.domain",
            "files read where path not like $jwt.home escape $jwt.esc",
            "files read where id in (get other select x where name like $jwt.p)",
        ] {
            assert!(Access::new(SECRET, good).is_ok(), "{good}");
        }
    }

    /// A token for another app as an adversary would send one: a member
    /// given twice, an audience or issuer differing by case, Unicode form,
    /// a slash or white space, an `azp` that is no text beside a matching
    /// `client_id` -- each refused; and no spelling of a policy reaches a
    /// member of an object claim.
    #[test]
    fn whom_a_token_is_for_is_not_told_by_near_spellings() {
        let told = |d: Demands| access("").demanding(d);
        let ask = |a: &Access, claims: &str| a.verify(&signed(claims), 1_000).map(|_| ());
        let aud = told(Demands {
            audiences: vec!["notes-api".into()],
            issuers: vec!["https://idp.example/".into()],
            clients: vec!["app-1".into()],
            ..Demands::default()
        });
        let base = r#""iss":"https://idp.example/","azp":"app-1","exp":2000"#;
        // A member given twice is no token: neither the first nor the last
        // is believed.
        assert!(ask(
            &aud,
            &format!(r#"{{"aud":"other","aud":"notes-api",{base}}}"#)
        )
        .is_err());
        assert!(ask(
            &aud,
            &format!(r#"{{"aud":"notes-api","aud":"other",{base}}}"#)
        )
        .is_err());
        // Case and Unicode form are not folded; a trailing slash is not
        // trimmed; nor is white space.
        for wrong in ["Notes-api", "notes-api/", " notes-api", "notes\u{2010}api"] {
            assert!(
                ask(&aud, &format!(r#"{{"aud":"{wrong}",{base}}}"#)).is_err(),
                "{wrong}"
            );
        }
        assert!(ask(
            &aud,
            r#"{"aud":"notes-api","iss":"HTTPS://idp.example/","azp":"app-1","exp":2000}"#
        )
        .is_err());
        // A list holding the audience beside values of other kinds is
        // taken (lenient: RFC 7519 says a list of texts).
        assert!(ask(&aud, &format!(r#"{{"aud":[null,5,"notes-api"],{base}}}"#)).is_ok());
        // `azp` held as null, a list or "" is judged as `azp`: a matching
        // `client_id` beside it does not stand in for it.
        for azp in ["null", r#"["app-1"]"#, r#""""#, r#"{"app-1":1}"#] {
            let claims = format!(
                r#"{{"aud":"notes-api","iss":"https://idp.example/","azp":{azp},"client_id":"app-1","exp":2000}}"#
            );
            assert_eq!(ask(&aud, &claims), Err(NO_CLIENT), "{claims}");
        }

        // `$jwt."a.b"` reads the top-level claim of that name, never the
        // member `b` of an object `a`.
        let a = access(r#"notes read where owner = $jwt."a.b""#);
        let nested = a
            .scope(&a.mint(r#"{"a":{"b":"alice"}}"#).unwrap(), 0)
            .unwrap();
        assert!(!nested.readable("notes"));
        let flat = a.scope(&a.mint(r#"{"a.b":"alice"}"#).unwrap(), 0).unwrap();
        assert!(flat.readable("notes"));
        // Nor can FennecQL reach a member of an object claim another way.
        for bad in [
            "notes read where owner = $jwt.a.b",
            r#"notes read where owner = $jwt."a"."b""#,
            r#"notes read where owner = $jwt."a".b"#,
            r#"notes read where owner = $jwt.a."b""#,
            "notes read where owner = $jwt.a.0",
            "notes read where owner = $jwt.a->>'b'",
            "notes read where owner = $jwt.a['b']",
            // `json_extract($jwt.a, 'b')` parses, and is an unknown
            // function at the first row: no builtin reads an object member.
        ] {
            if let Ok(a) = Access::new(SECRET, bad) {
                let s = a.scope(&a.mint(r#"{"a":{"b":"alice"}}"#).unwrap(), 0);
                if let Ok(s) = s {
                    let f = s.filter("notes", READ);
                    panic!("{bad}: parsed, filter {f:?}");
                }
            }
        }
    }

    /// A role is the word after the last `for` standing alone, or a quoted
    /// name: a provider's group `platform-admins` or
    /// `information-security` holds the letters `for`, and was cut at
    /// them -- refused at startup, or read as another role.
    #[test]
    fn a_role_holding_for_is_read_whole() {
        for (line, want) in [
            ("notes read for platform-admins", "platform-admins"),
            (
                "notes read where owner = $jwt.sub for platform-admins",
                "platform-admins",
            ),
            (
                "notes read for information-security",
                "information-security",
            ),
            ("notes read for for", "for"),
            (r#"notes read for "Account Admin""#, "Account Admin"),
            (
                r#"notes read where x = "y" for "Team #1"  # a comment"#,
                "Team #1",
            ),
            ("notes read\twhere owner = $jwt.sub\tfor\tops", "ops"),
        ] {
            let r = rule(uncommented(line).trim(), 1);
            assert!(r.is_ok(), "{line}: {:?}", r.err());
            assert_eq!(r.unwrap().role.as_deref(), Some(want), "{line}");
        }
        // A filter ending in a quoted text has no role, nor does a word
        // ending in `for`.
        for line in [
            r#"notes read where title = "for""#,
            r#"notes read where title = "x for""#,
            "notes read where owner = $jwt.sub or x = platformfor",
        ] {
            let r = rule(line, 1);
            assert_eq!(r.ok().and_then(|r| r.role), None, "{line}");
        }
        let a = access(r#"notes read for "Account Admin""#);
        let reads = |claims: &str| {
            a.scope(&a.mint(claims).unwrap(), 0)
                .unwrap()
                .readable("notes")
        };
        assert!(reads(r#"{"role":["Account Admin"]}"#));
        assert!(!reads(r#"{"role":"Account"}"#));
        assert!(Access::new(SECRET, r#"notes read for """#).is_err());
    }

    /// A `#` inside quotes is no comment: a quoted claim holding a URL's
    /// fragment, and a filter's text holding one, are read whole.
    #[test]
    fn a_quoted_claim_holding_a_hash_is_read_whole() {
        let a = Access::new(
            SECRET,
            "notes read where owner = $jwt.\"https://example.com/#user\"  # the user\n\
             chans read where name = '#general' # every member's\n",
        );
        let a = a.unwrap_or_else(|e| panic!("{e}"));
        let s = a
            .scope(
                &a.mint(r##"{"https://example.com/#user":"u1"}"##).unwrap(),
                0,
            )
            .unwrap();
        let Some(Some(Expr::Cmp(CmpOp::Eq, _, v))) = s.filter("notes", READ) else {
            panic!("owner = ...");
        };
        assert_eq!(*v, Expr::Lit(Value::Text("u1".into())));
        let Some(Some(Expr::Cmp(CmpOp::Eq, _, v))) = s.filter("chans", READ) else {
            panic!("name = ...");
        };
        assert_eq!(*v, Expr::Lit(Value::Text("#general".into())));
        assert_eq!(uncommented("a # b"), "a ");
        assert_eq!(uncommented(r##"a "x\"#y" # z"##), r##"a "x\"#y" "##);
    }

    /// `--jwt-tenant-claim "$CLAIM"` with CLAIM unset was taken at the
    /// start, and with `--jwt-unbound-tenants` a token naming tenant `acme`
    /// reached every tenant: no token holds a claim named "". The flag is
    /// refused empty; a library's `Demands` holding one binds no token.
    #[test]
    fn an_empty_tenant_claim_binds_no_token() {
        let a = access("").demanding(Demands {
            tenant_claim: String::new(),
            unbound_tenants: true,
            ..Demands::default()
        });
        let s = a
            .scope(&a.mint(r#"{"sub":"a","tenant":"acme"}"#).unwrap(), 0)
            .unwrap();
        assert!(s.reaches("beta").is_err(), "a token for acme reached beta");
        assert!(s.reaches("acme").is_err());
    }

    /// A claim named with `-` or `:`, unquoted, ran on as arithmetic or
    /// failed as FennecQL: refused, saying to quote it.
    #[test]
    fn an_unquoted_claim_running_into_a_dash_is_refused() {
        for (bad, quoted) in [
            (
                "notes read where owner = $jwt.x-hasura-user-id",
                r#"$jwt."x-hasura-user-id""#,
            ),
            (
                "notes read where team in $jwt.cognito:groups",
                r#"$jwt."cognito:groups""#,
            ),
            ("notes read where n = $jwt.n-1", r#"$jwt."n-1""#),
        ] {
            let e = Access::new(SECRET, bad).err().unwrap_or_default();
            assert!(e.contains(&format!("quote it: `{quoted}`")), "{bad}: {e}");
        }
        // Spaced, the dash is a minus after the claim `n` -- read so, and
        // refused as a claim in arithmetic is (`claims_held`), not as a
        // claim to quote.
        let e = Access::new(SECRET, "notes read where n = $jwt.n - 1")
            .err()
            .unwrap_or_default();
        assert!(e.contains("`$jwt.n` in arithmetic"), "{e}");
        assert!(Access::new(SECRET, "notes read where n - 1 = $jwt.n").is_ok());
        assert!(Access::new(SECRET, r#"notes read where x = $jwt."x-hasura-user-id""#).is_ok());
    }

    /// A claim alone held for every row wherever a token carried it, the
    /// text `false` among them, and a `#>>` and a `flags # 4` were the policy's
    /// own comments.
    /// Refused where the policy is read, in the words it was written in.
    #[test]
    fn a_value_alone_or_a_hash_arrow_is_no_filter() {
        let alone = |v: &str| format!("a value alone is no test: write `<a> = {v}`");
        let claim = |c: &str| format!("{}, or `$jwt.{c} = true`", alone(&format!("$jwt.{c}")));
        let path = "a json field's member is read by a path: `meta.source`".to_string();
        let xor = "`#` begins a comment, and".to_string();
        for (bad, says) in [
            (
                "notes read where owner = $jwt.sub or $jwt.admin",
                claim("admin"),
            ),
            ("notes read where $jwt.sub", claim("sub")),
            ("notes read where not $jwt.banned", claim("banned")),
            (
                "notes read where state = 'open' or 'held'",
                alone("\"held\""),
            ),
            (
                "notes read where id in (get shares where $jwt.sub select note)",
                claim("sub"),
            ),
            (
                "notes read where meta #>> '{owner}' = $jwt.sub",
                path.clone(),
            ),
            ("notes read where meta#>'{owner}' = $jwt.sub", path.clone()),
            ("notes read where meta #- '{owner}' = $jwt.sub", path),
            ("notes read where flags # 4 = 0", xor.clone()),
            ("notes read where (flags # 4) = 0", xor.clone()),
            ("notes read where flags # (4) = 0", xor.clone()),
            ("notes read where flags # (1 << 2) = 0", xor.clone()),
            ("notes read where flags # -1 = 0", xor.clone()),
            ("notes read where flags # ~4 = 0", xor.clone()),
            ("notes read where flags # '4' = 0", xor.clone()),
            ("notes read where flags # 4 in (1, 2)", xor.clone()),
            ("notes read where flags # 4 is null for ops", xor.clone()),
            ("notes read where flags # 4 between 1 and 2", xor.clone()),
            (
                "notes read where flags = $jwt.mask # 4 and owner = $jwt.sub",
                xor.clone(),
            ),
            (
                "notes read where owner = $jwt.sub and flags#$jwt.mask <> 0 for ops",
                xor,
            ),
            // A claim in the quotes it is read whole by, as it was written.
            (
                r#"notes read where $jwt."https://example.com/admin" or a = 1"#,
                claim(r#""https://example.com/admin""#),
            ),
            // The twelfth claim's parameter holds the first's, `$1`.
            (
                "notes read where a in [$jwt.a, $jwt.b, $jwt.c, $jwt.d, $jwt.e, $jwt.f, $jwt.g, \
                 $jwt.h, $jwt.i, $jwt.j, $jwt.k] or $jwt.last",
                claim("last"),
            ),
        ] {
            let e = Access::new(SECRET, bad).err().unwrap_or_default();
            assert!(e.contains(&says), "{bad}: {e}");
        }
        // SQL's quoted column, the same text in every row.
        for bad in [
            r#"notes read where lower("owner") = $jwt.sub"#,
            r#"notes read where "owner" = $jwt.sub"#,
            r#"notes read where ("owner") = lower($jwt.sub)"#,
            r#"notes read where owner = $jwt.sub or coalesce("owner", false)"#,
            r#"notes read where id in (select note from shares where "owner" = $jwt.sub)"#,
            r#"notes read where id in (select note from shares where $jwt.role = lower("owner"))"#,
        ] {
            let e = Access::new(SECRET, bad).err().unwrap_or_default();
            assert!(
                e.contains("`owner`, not \"owner\": double quotes"),
                "{bad}: {e}"
            );
        }
        for good in [
            r#"notes read where $jwt.role = "admin" or owner = "all""#,
            "notes read where owner = $jwt.sub or $jwt.admin = true",
            "notes read where public or owner = $jwt.sub # > a field alone",
            "#> a line's own comment\nnotes read where public",
            "notes read where public #- a note\nnotes insert #------",
            "notes read where owner = $jwt.sub # 4 of them\n# flags # 4 = 0",
            "notes read # owner = the user",
            // A text worked out beside a field is the text it says, and so is one
            // beside a claim, in SQL's order too.
            r#"notes read where at >= timestamp("2026-01-01")"#,
            r#"notes read where owner = lower("ADA") or tags has lower("Rust")"#,
            r#"notes read where $jwt.role in ("admin", "staff")"#,
            r#"notes read where id in (select note from shares where $jwt.role = "admin")"#,
            r#"notes read where id in (get shares where $jwt.role = "admin" select note)"#,
        ] {
            let e = Access::new(SECRET, good).err();
            assert_eq!(e, None, "{good}");
        }
    }

    /// An ordinary comment after a rule is one, whatever stands before it and
    /// whatever it says: read as PostgreSQL's XOR, it kept a server from starting
    /// on the policy it had started on.
    #[test]
    fn a_comment_after_a_rule_stays_one() {
        for rule in [
            "notes read,write",
            "notes read where public",
            "notes read where owner = $jwt.sub",
            "notes read where team = 'a'",
            "notes read where level = 3",
            "notes read where lower(owner) = $jwt.sub",
            "notes read where state in (1, 2)",
            "notes read where owner = $jwt.sub for admin",
            "notes read where public for \"Account Admin\"",
            "notes read(id, title) where public",
        ] {
            for note in [
                "# their own",
                "# customers and staff",
                "# EUR and more",
                "# owner = the user",
                "# sub = the user's id",
                "# mask = 0",
                "# TODO(ada): staff too",
                "# team a, b and c",
                "# 1234",
                "# 100 = the minimum",
                "# 4 of them",
                "# 2026-12-27: was all of them",
                "# 1) first",
                "# 24/7",
                "# \"a\" = b",
                "# > 1",
            ] {
                let line = format!("{rule}  {note}");
                assert_eq!(uncommented(&line).trim_end(), rule, "{line}");
                assert_eq!(Access::new(SECRET, &line).err(), None, "{line}");
            }
        }
        // What a constant or a claim means, and past a rule's role.
        for (rule, note) in [
            ("notes read where owner = $jwt.sub", "# 1, 2 and 3"),
            ("notes read where owner = $jwt.sub", "# 1 = staff"),
            ("notes read where state = 1", "# 1 = open, 2 = closed"),
            ("notes read where state in (1, 2)", "# 1 = open, 2 = closed"),
            ("notes read where public for ops", "# 1, 2 and 3"),
            ("notes read where public for ops", "# 4 = 0"),
            ("notes read", "# 4 = 0"),
        ] {
            let line = format!("{rule} {note}");
            assert_eq!(uncommented(&line).trim_end(), rule, "{line}");
            assert_eq!(Access::new(SECRET, &line).err(), None, "{line}");
        }
    }

    /// `/_whoami` names the roles the server read, from the claim it reads
    /// them from: under `--jwt-role-claim`, `role` is no role.
    #[test]
    fn whoami_names_the_roles_read_from_the_role_claim() {
        let roles = |a: &Access, claims: &str| {
            let s = a.scope(&a.mint(claims).unwrap(), 0).unwrap();
            let mut out = String::new();
            s.summary_into(&mut out, None);
            let at = out.find("\"roles\":").unwrap() + 8;
            out[at..at + out[at..].find(']').unwrap() + 1].to_string()
        };
        let plain = access("");
        assert_eq!(roles(&plain, r#"{"role":"ops"}"#), r#"["ops"]"#);
        assert_eq!(roles(&plain, r#"{"role":["a",5,"","b"]}"#), r#"["a","b"]"#);
        assert_eq!(roles(&plain, r#"{"sub":"x"}"#), "[]");
        let groups = access("").demanding(Demands {
            role_claim: "cognito:groups".into(),
            ..Demands::default()
        });
        assert_eq!(
            roles(&groups, r#"{"role":"ops","cognito:groups":["editors"]}"#),
            r#"["editors"]"#
        );
        assert_eq!(roles(&groups, r#"{"role":"ops"}"#), "[]");
    }

    /// Under `--jwt-max-age` below an hour, a token `mint` signs lives that
    /// long: an hour's was refused by the server that minted it.
    #[test]
    fn a_minted_token_lives_no_longer_than_the_server_takes() {
        let a = access("").demanding(Demands {
            max_age: Some(600),
            ..Demands::default()
        });
        let now = unix_now();
        let t = a.mint(r#"{"sub":"a"}"#).unwrap();
        assert!(a.verify(&t, now).is_ok());
        assert!(a.verify(&t, now + 601).is_err());
        let long = access("").demanding(Demands {
            max_age: Some(86_400),
            ..Demands::default()
        });
        let t = long.mint(r#"{"sub":"a"}"#).unwrap();
        assert!(
            long.verify(&t, now + MINTED_FOR + 1).is_err(),
            "an hour still"
        );
    }
}
