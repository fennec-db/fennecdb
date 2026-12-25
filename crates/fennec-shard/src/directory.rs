//! Where each tenant lives: the router's only state.
//!
//! Kept in a fennecdb file of its own -- two collections, `nodes` and
//! `tenants` -- and mirrored in maps for the request path, which never
//! touches the database. Every change goes to the file first and is synced
//! before the map changes, so a router that dies mid-operation comes back
//! with a directory that is at most one step behind, never ahead.
//!
//! A placement moves in one statement (`node` and `state` together), so
//! there is no moment on disk where a tenant belongs to both nodes or to
//! neither.
//!
//! A node is in a region and a zone (a datacenter), and a tenant is in its
//! node's region: kept on the node alone, so a move or a failover changes a
//! tenant's region with its node, and there is no second record to drift
//! from it.
//!
//! **A region may keep its own directory** (`fennec-shard --region`). Its
//! router holds the region's nodes and tenants in a file of its own, the
//! same collections, and leases and fails them over with no word from any
//! other region. The global directory then holds a home for each of its
//! tenants -- a row of `tenants` whose node is `@<region>`, a name no node
//! can have -- and the region's routers (`regions`). So the global
//! directory still holds every tenant's name, which a create anywhere is
//! checked against, and a router from before regional directories reading
//! it refuses whatever it is asked of such a tenant -- no node `@us` -- and
//! leases none of the region's nodes, which it does not know, rather than
//! route by a placement it cannot see. A regional directory names its
//! region in `scope`, so a router opened over the wrong file refuses it.

use fennec_core::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, RwLock};

/// What a tenant's node is in the global directory when the tenant lives
/// in a region keeping its own: `@` and the region.
pub const HOME: char = '@';

const SCHEMA: [&str; 13] = [
    "create collection if not exists nodes \
     (name text @hash, addr text, token text, region text, zone text)",
    // `failed_from` (`TENANT_FIELDS`): the node a failover took the tenant
    // off, written with the placement on the copy it promoted;
    // `moving_to`, what a move inside this directory is undone by.
    "create collection if not exists tenants \
     (name text @hash, node text @hash, state text, failed_from text, moving_to text)",
    // Which node replicates which. A collection of its own rather than a
    // field on `nodes`: a directory written before this existed opens as it
    // is, and the engine had no `alter` to add one then.
    "create collection if not exists pairs (node text @hash, standby text)",
    // Which node holds a tenant's replica, where it has one of its own
    // rather than its node's standby -- a collection of its own for the
    // reason `pairs` is.
    "create collection if not exists replicas (tenant text @hash, node text @hash)",
    // What a tenant's quota is set to over its node's (`fennec_http::quota`),
    // as the JSON a node is sent: kept here so that every node the tenant
    // is placed on -- its primary, its standby, its replica, the node it
    // moves or fails over to -- is sent it from one place.
    "create collection if not exists quotas (tenant text @hash, quota text)",
    // The regions keeping their own directory, and their routers' URLs,
    // comma-separated, the one keeping the directory first: the global
    // directory's alone.
    "create collection if not exists regions (name text @hash, routers text)",
    // The region a regional directory holds: one row, none in the global
    // directory.
    "create collection if not exists scope (region text)",
    // A tenant's read replicas: a follower of its primary on a node of
    // another region, which a router near that region answers the reads
    // its clients mark from. Kept in the directory holding the node -- a
    // region keeping its own directory keeps its own -- and keyed
    // `<tenant>/<node>`, one row a replica, since a tenant has one in each
    // of several regions. `follows` is the primary's address it was last
    // told to follow, which the router compares with where the primary is;
    // `lineage` the tenant's it copies (`lineages`), which a primary of
    // another -- the name made again -- it is taken off rather than
    // pointed at.
    "create collection if not exists readers \
     (key text @hash, tenant text @hash, node text @hash, follows text, lineage text)",
    // The regions keeping their own directory a read replica of a tenant's
    // name may be kept in, as their routers said placing one -- the global
    // directory's alone, keyed `<tenant>/<region>`. A create of the name
    // asks those regions alone whether one is still kept: every region,
    // one out of reach refused every create. A row outlives its replica
    // where the router taking it off could not say so, and goes once the
    // region says it keeps none. Read from the database where asked, never
    // mapped: a create reads it, nothing routes by it.
    "create collection if not exists traces (key text @hash, tenant text @hash, region text)",
    // Each tenant's lineage, as its node said when it made the tenant or
    // took its image in: the top half of its history's first id, 8 hex
    // digits, which a failover and a move keep and a tenant made again
    // under the name does not. Its read replicas are bound to it. `was`
    // the lineages it succeeded, space-separated: where the tenant's
    // primary came to be of another -- another file of it promoted by
    // force (a node refuses a copy of another lineage otherwise), an older
    // file restored, a file put in its place by hand -- the primary is the
    // tenant, and the replicas bound to one it was are pointed at it, not
    // taken off as another tenant's. `history` (`LINEAGE_FIELDS`) the
    // history its primary forked at its last failover, 16 hex digits,
    // which the copy promoted at the next must hold.
    "create collection if not exists lineages (tenant text @hash, lineage text, was text)",
    // The longest lease, in milliseconds, a router leasing from this
    // directory may have granted that can still run: one row, raised by a
    // router with a longer lease before its first grant, lowered to its
    // own once it has led a lease and a tenth of the one recorded. A
    // router started -- restarted, or a standby promoted -- counts a node
    // that has not taken a grant of its own by it: by its own shorter
    // lease, a node cut off across the start held its predecessor's
    // longer one, and wrote, as its tenants were failed over. A collection
    // of its own, read where asked, never mapped; a router from before it
    // neither reads nor writes it.
    "create collection if not exists leasing (ms int)",
    // A tenant's file this directory's router may have left on a node --
    // made, or meant to take off, and placed by nothing ([`Leftover`]): a
    // create or a move taken back whose `DELETE` the node did not take, a
    // create's `PUT` unanswered, a replica whose attach failed once its
    // `PUT` was answered, a detached or deleted tenant's copy that stayed,
    // a move's source that would not go, an old primary's file on a node
    // silent as its tenant's replica went elsewhere. Keyed
    // `<tenant>/<node>`, with why, the directory's change it was noted at,
    // and the identities the node gave the file as the router's calls made
    // or changed it (`instances`, `LEFTOVER_FIELDS`). Reported to an
    // operator -- every repair's `left`, `fennec_router_files_left` -- and
    // forgotten once a repair's look finds the file gone, the directory
    // gives it its tenant, or its node takes it back by one of those
    // identities, the node judging. Ignored, it was an orphan that every
    // create of the name on that node met as 409, unsaid. Read where
    // asked, never mapped; a router from before it neither reads nor
    // writes it.
    LEFTOVERS,
    // The identity each file this directory's router placed of a tenant
    // carried on its node, as the node answered the call that made or
    // changed it -- a create, a move's install, a replica's follow
    // (`fennec_http::instance`) -- keyed `<tenant>/<node>`. An attach
    // finding a file of the tenant there (409) names it, and the node has
    // the file follow only where it still carries it, judged under its
    // slot as a reclaim is: a node back from a failover has its old primary
    // follow the tenant's new one, as before identities, while a file
    // another router placed since -- a live primary -- carries another or
    // none. Written in the block of the placement it goes with
    // (`place_with`, `place_promoted`); where no placement here goes with
    // it -- a replica's, a move's frozen source -- unsynced, the write
    // after it syncing it: lost to a crash, the file is reported instead.
    // Read where asked, never mapped; a router from before it neither
    // reads nor writes it.
    FILES,
];

const FILES: &str = "create collection if not exists files \
     (key text @hash, tenant text, node text, instance text, follows text)";

/// The field `files` took after it was first written: `follows`, the
/// identity the tenant's primary carried as this file was made its copy,
/// null for a primary's own ([`Directory::copy_following`]). Added as
/// `LEFTOVER_FIELDS` are; a router from before it writes none, and its
/// copies are told from an old primary by nothing, so stay where they are.
const FILE_FIELDS: [&str; 1] = ["follows"];

/// A tenant's webhook secrets as the directory knows them
/// ([`HookSet`]): the names of its hooks and the version of the set its
/// primary holds, and the copies -- its pair's standby, its `--replicas`
/// copy -- known to lack that version, which the router's repair copies it
/// to. Never a secret: those are its nodes' alone, beside each copy's file
/// (`fennec_http::tenant_hooks`), and this directory is replicated and
/// archived. Made by the first hook set, read where asked, never mapped; a
/// router from before it neither reads nor writes it.
const HOOK_SETS: &str = "create collection if not exists hook_sets \
     (tenant text @hash, names text, version text, behind text)";

/// What [`HOOK_SETS`] holds of a tenant: its hooks' names, the version of
/// the set its primary holds (16 hex digits, empty where it holds none),
/// and the copies lacking it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookSet {
    pub names: Vec<String>,
    pub version: String,
    pub behind: Vec<String>,
}

/// What a placement writes beside it, in its block and under its one sync
/// ([`Directory::place_with`]): each record left as it is where `None`,
/// and dropped where `Some(None)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Beside<'a> {
    /// The identity the tenant's file on the node placed carries, as the
    /// call that made or changed it answered ([`Directory::note_placed`]).
    pub instance: Option<Option<u64>>,
    /// Its lineage as a tenant made, or an image taken in, has it: none
    /// succeeded, no history ([`Directory::set_lineage`]).
    pub lineage: Option<Option<&'a str>>,
    /// Its quota, the JSON a node is sent ([`Directory::set_quota`]).
    pub quota: Option<Option<&'a str>>,
    /// Its hook set ([`Directory::set_hook_set`]).
    pub hooks: Option<Option<&'a HookSet>>,
    /// Its replica's record dropped: a tenant leaving this directory's
    /// region, whose copies here go.
    pub no_replica: bool,
    /// A file of the tenant the placement leaves placed by nothing, noted
    /// as left there ([`Directory::note_leftover`]): a move's frozen source,
    /// forgotten once its node deleted it. Noted only after its `DELETE`
    /// failed, a router stopped between the flip and that `DELETE` left
    /// the frozen file on its node unnoted, which no repair reached.
    pub left: Option<Left<'a>>,
    /// The tenant's move across regions recorded done: its intent
    /// ([`Directory::note_move`]) dropped with the flip.
    pub moved: bool,
}

/// A tenant's file noted as left on `node` in a block of the directory
/// ([`Beside::left`], [`Directory::remove_tenant_with`]): why, and the
/// identities it carries ([`Leftover`]).
#[derive(Clone, Copy, Debug)]
pub struct Left<'a> {
    pub node: &'a str,
    pub why: &'a str,
    pub instances: &'a [u64],
}

/// A move across regions the global router began and has not recorded
/// done (`moves`, [`Directory::note_move`]): written before the source is
/// frozen, dropped in the flip's block or once the move is undone, and
/// finished -- forward where it landed and the region it goes to holds the
/// tenant, back otherwise -- by a router finding it at its start or a
/// repair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Move {
    pub tenant: String,
    /// The region it leaves.
    pub source: String,
    /// The region it goes to.
    pub region: String,
    /// Its node there, where this directory keeps that region: the image
    /// is installed on it unrecorded until the flip.
    pub node: Option<String>,
    /// What the flip records beside the placement, once the region it goes
    /// to took the image -- on `node`, or recorded by that region's router
    /// ([`Directory::move_landed`]) -- none before, and none again once the
    /// move is being undone ([`Directory::move_unlanded`]). A landed move
    /// names a source frozen since its export, which a finish takes
    /// forward; an unlanded one, a source that may take writes again, which
    /// a finish takes back alone.
    pub landed: Option<Landed>,
}

/// What a move into a region this directory keeps records beside its
/// placement as it lands ([`Move::landed`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Landed {
    pub lineage: Option<String>,
    pub quota: Option<String>,
    pub hooks: Option<HookSet>,
}

/// The moves across regions begun and not recorded done: the global
/// directory's alone, a row a tenant, made by the first and read where
/// asked, never mapped; a router from before it neither reads nor writes
/// it. `landed` and what follows it are written once the image is
/// installed on `node`.
const MOVES: &str = "create collection if not exists moves \
     (tenant text @hash, source text, region text, node text, landed bool, \
     lineage text, quota text, names text, version text)";

/// What a promotion's answer said beside the placement it records, in its
/// block ([`Directory::place_promoted`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Promoted<'a> {
    /// The identity the promotion minted for the file, where `Some` -- none
    /// known, `Some(None)` ([`Directory::note_placed`]).
    pub instance: Option<Option<u64>>,
    /// The lineage its node says the promoted file is of: recorded where it
    /// is another, the one before kept as one the tenant was
    /// ([`Directory::succeed_lineage`]).
    pub lineage: Option<&'a str>,
    /// The history the promotion forked ([`Directory::set_history`]).
    pub history: Option<&'a str>,
}

/// A statement of a directory's block and its parameters.
type Stmt = (&'static str, Vec<Value>);

const LEFTOVERS: &str = "create collection if not exists leftovers \
     (key text @hash, tenant text, node text, why text, noted int, instances text)";

/// The fields `leftovers` took after it was first written: `instances`,
/// the identities a file left was noted under, space-separated 16-hex
/// texts ([`fennec_http::instance`]), added and selected as
/// `READER_FIELDS` are. A router from before it notes a file with none --
/// and so does this one where the node, from before identities, named
/// none -- which nothing takes back.
const LEFTOVER_FIELDS: [&str; 1] = ["instances"];

/// The fields `nodes` took after directories were first written, added to
/// one written before them as the engine adds a field: its nodes read them
/// as null, the unnamed region and zone. A binary from before them reads
/// `name, addr, token` as it always did -- it forwards every tenant where
/// it is, and places without regard to regions.
const NODE_FIELDS: [&str; 2] = ["region", "zone"];

/// The fields `tenants` took after directories were first written:
/// `failed_from`, the node a failover took the tenant off, written in the
/// very statement that places it on the copy promoted
/// ([`Directory::place_promoted`]) and cleared by every other placement
/// ([`Directory::place`]). A router following the directory tells a
/// failover from a move by it ([`FailedOver`]): a move's source still
/// answers and refuses its frozen writes on its own, so what is out to it
/// is left to it, where a node failed over answers nothing. Added to a
/// directory from before it as `NODE_FIELDS` are; a router from before it
/// neither writes nor reads it, and one following such a directory ends
/// nothing, as before.
///
/// `moving_to`, beside a placement marked moving by a move inside this
/// directory, what the router that finds it so undoes it by ([`OwnMove`]):
/// `<move> <history>`, and ` <node>` where the move's image may be there.
/// Null under any other placement, one a move across regions marks among
/// them ([`Directory::place`]), whose source is that move's to thaw. A
/// router from before it neither writes nor reads it: `state` says
/// `moving` as it did, the tenant served where it is and moved again by
/// an operator.
const TENANT_FIELDS: [&str; 2] = ["failed_from", "moving_to"];

/// The fields `readers` took after it was first written: `lineage`, and
/// `marked` -- the copy was told it is a read replica's, which no hook's
/// answer at its primary waits for -- added to one written before them as
/// `NODE_FIELDS` are. Selected only where the collection has them
/// ([`reader_fields`]): asked of one without it, the select failed with
/// the field not found, which read as an empty directory -- every read
/// replica record forgotten.
const READER_FIELDS: [&str; 2] = ["lineage", "marked"];

/// The fields `lineages` took after it was first written: `history`,
/// added and selected as `READER_FIELDS` are. A router from before it
/// writes a tenant's lineage without it, which leaves the next promotion
/// held to the lineage alone.
const LINEAGE_FIELDS: [&str; 1] = ["history"];

/// A tenant's lineage, and the ones it succeeded, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage {
    pub now: String,
    pub was: Vec<String>,
    /// The history the tenant's primary forked at its last failover, as
    /// the promotion answered it ([`Directory::set_history`]).
    pub history: Option<String>,
}

impl Lineage {
    fn of(row: &[Value]) -> Lineage {
        Lineage {
            now: text(&row[1]),
            was: match row.get(2) {
                Some(Value::Text(w)) => w.split_whitespace().map(str::to_string).collect(),
                _ => Vec::new(),
            },
            history: match row.get(3) {
                Some(Value::Text(h)) => Some(h.clone()),
                _ => None,
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub addr: String,
    /// The node's `--admin-token`. Never leaves the router, and is wiped
    /// as it is let go: a directory read again, a node removed. The
    /// directory's own `nodes` keeps it as a database keeps a document, in
    /// its file and its memory, for as long as the router runs
    /// (docs/design/security.md#secrets-wiped-from-memory).
    pub token: fennec_http::crypto::Secret,
    /// Where the node runs: a tenant lives in one region, and its replica
    /// is kept in the same one. Empty: the unnamed region, one region like
    /// any other, which every node of a directory that names none is in.
    pub region: String,
    /// The datacenter inside the region: a replica goes to another zone
    /// than its primary's where the region has one. Empty: not known.
    pub zone: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    /// A move started and has not been recorded as finished. The tenant is
    /// still served from `node`, its file there frozen, and a copy may
    /// exist on another node. A move inside this directory left so is
    /// undone by its router ([`OwnMove`]).
    Moving,
}

/// A move inside this directory begun and not recorded done, as a tenant's
/// placement marked moving names it (`moving_to`): what the router that
/// left it so -- stopped in its middle, or its source never heard to thaw
/// -- or the one after it undoes it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnMove {
    pub tenant: String,
    /// Its source, where the tenant is placed.
    pub from: String,
    /// The identity proposed for its image, which names it to its source
    /// (`fennec_http::tenants::Tenants::freeze_as`).
    pub id: u64,
    /// Its target, where the image may be: none once the router that began
    /// the move undid it but for its source's thaw.
    pub to: Option<String>,
    /// Whether this directory holds the move's flip had it been: it is on
    /// the history the move was begun on, or its file is, opened again
    /// after a kill ([`Directory::begun_here`]). A standby router's may be
    /// a change behind the one it took over from. A copy of the file reads
    /// as the file, so a source gone since is judged by its target's word.
    pub ours: bool,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Moving => "moving",
        }
    }

    fn parse(s: &str) -> State {
        match s {
            "moving" => State::Moving,
            _ => State::Active,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub node: String,
    pub state: State,
}

/// Which node a node's tenants are replicated to.
pub type Pairs = HashMap<String, String>;

/// Which node holds a tenant's replica.
pub type Replicas = HashMap<String, String>;

/// A tenant's read replica: the node holding it, in a region other than
/// the tenant's, and the primary's address it follows (`http://host:port`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reader {
    pub node: String,
    pub follows: String,
    /// The lineage of the tenant it copies, where it was known as it was
    /// placed (`lineages`).
    pub lineage: Option<String>,
    /// Whether its copy was told it is a read replica's (`"reader": true`):
    /// its stream says so, and no hook's answer at the primary waits for
    /// it. One placed by a router from before was not, and is told again
    /// once, at the next look.
    pub marked: bool,
}

/// A tenant's file a router may have left on a node, placed by nothing
/// (`leftovers`): reported, and taken back by its node where it still
/// carries one of `instances`, or by an operator's hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leftover {
    pub tenant: String,
    pub node: String,
    /// What the router was doing, and what the node said.
    pub why: String,
    /// The directory's change as it was noted, noted again or not: a look
    /// begun before then forgets nothing of it
    /// ([`Directory::forget_leftover`]).
    pub noted: i64,
    /// The identities the node gave the file as the router's calls made or
    /// changed it, or the router proposed for a call that went unanswered
    /// ([`fennec_http::instance`]): none where its node named none -- one
    /// from before identities -- or the router learned none.
    pub instances: Vec<u64>,
}

/// A tenant the directory's maps, brought up to what a router it follows
/// wrote ([`Directory::refresh`]), show failed over off the node they had
/// placed it on: that node's name and address. What the router following
/// had out to the node for the tenant is to be ended, as the router that
/// failed it over ended its own (`Router::cut_moved`): the node failed
/// over answers nothing, and a node gone with no reset closes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedOver {
    pub tenant: String,
    pub node: String,
    pub addr: String,
}

pub struct Directory {
    /// Shared, because a standby follows it: the follower thread applies the
    /// primary's writes to the same database (`fennec-shard --replica-of`).
    db: Arc<RwLock<Database>>,
    /// The change counter the maps were read at, and the images adopted by
    /// then. A standby's database moves under them as the primary's writes
    /// arrive, and [`Self::refresh`] reads them again when it has. The
    /// counter alone missed an image landing on the change it stood at: a
    /// router rejoining as a standby kept routing from its old maps.
    seq: u64,
    adopted: u64,
    nodes: BTreeMap<String, Node>,
    tenants: HashMap<String, Placement>,
    /// The tenants living in a region that keeps its own directory, and
    /// the region: the `@<region>` rows of `tenants`, kept apart so that
    /// nothing reading placements meets a node no directory has.
    homes: HashMap<String, String>,
    pairs: Pairs,
    replicas: Replicas,
    /// Each tenant's quota, where one is set: the JSON a node is sent.
    quotas: HashMap<String, String>,
    /// Each tenant's read replicas on this directory's nodes, a region
    /// each, sorted by node.
    readers: HashMap<String, Vec<Reader>>,
    /// Each tenant's lineage, where its node said it, and the ones it
    /// succeeded (`lineages`): read by every look for every tenant with a
    /// read replica, and by every placement another region asks for -- a
    /// statement parsed and run each, read from the database.
    lineages: HashMap<String, Lineage>,
    /// The regions keeping their own directory, and their routers.
    regions: BTreeMap<String, Vec<String>>,
    /// The region this directory holds, where it is a region's own.
    scope: Option<String>,
    /// Whether the maps exist: a standby's arrive with the primary's first
    /// writes, and until then it knows of no tenant rather than that there
    /// is none.
    arrived: bool,
    /// The document behind each map entry, so a deletion the change ring
    /// reports by id finds the entry it takes out. Kept by a read of the
    /// maps; a write of this router's own leaves them behind, and the next
    /// refresh reads everything again.
    ids: Ids,
    /// The tenants the changes read since the last [`Self::refresh`]
    /// showed failed over off the node the maps had them on, which that
    /// refresh hands over.
    failed_over: Vec<FailedOver>,
}

/// Document id -> key, one map a collection: nodes, tenants, pairs,
/// replicas, quotas, regions, scope, readers.
#[derive(Default)]
struct Ids {
    nodes: HashMap<DocId, String>,
    tenants: HashMap<DocId, String>,
    pairs: HashMap<DocId, String>,
    replicas: HashMap<DocId, String>,
    quotas: HashMap<DocId, String>,
    regions: HashMap<DocId, String>,
    scope: HashMap<DocId, String>,
    readers: HashMap<DocId, String>,
    lineages: HashMap<DocId, String>,
    kept: bool,
}

impl Directory {
    /// Opens (or creates) the directory file.
    pub fn open(path: impl AsRef<Path>) -> Result<Directory> {
        Directory::load(Arc::new(RwLock::new(fennec_core::fs::open(path)?)))
    }

    /// A directory that lives only as long as the process: tests.
    pub fn in_memory() -> Directory {
        Directory::load(Arc::new(RwLock::new(Database::new()))).expect("an empty database loads")
    }

    /// A directory over a database the caller already owns -- the one a
    /// standby's follower writes into, and a primary's feed reads from.
    pub fn load(db: Arc<RwLock<Database>>) -> Result<Directory> {
        {
            let mut g = write(&db);
            // A standby's collections arrive with the primary's writes; it
            // refuses writes of its own, this one included.
            if !g.history().following {
                for sql in SCHEMA {
                    g.execute(&fennec_ql::parse_one(sql)?)?;
                }
                for (coll, fields) in [
                    ("nodes", &NODE_FIELDS[..]),
                    ("tenants", &TENANT_FIELDS[..]),
                    ("readers", &READER_FIELDS[..]),
                    ("lineages", &LINEAGE_FIELDS[..]),
                    ("leftovers", &LEFTOVER_FIELDS[..]),
                    ("files", &FILE_FIELDS[..]),
                ] {
                    for f in fields {
                        if g.collection(coll)?.schema.field_pos(f).is_none() {
                            let sql = format!("alter collection {coll} add field {f} text");
                            g.execute(&fennec_ql::parse_one(&sql)?)?;
                        }
                    }
                }
            }
        }
        let mut d = Directory {
            db,
            seq: 0,
            adopted: 0,
            nodes: BTreeMap::new(),
            tenants: HashMap::new(),
            homes: HashMap::new(),
            pairs: Pairs::new(),
            replicas: Replicas::new(),
            quotas: HashMap::new(),
            readers: HashMap::new(),
            lineages: HashMap::new(),
            regions: BTreeMap::new(),
            scope: None,
            arrived: false,
            ids: Ids::default(),
            failed_over: Vec::new(),
        };
        d.reload()?;
        Ok(d)
    }

    /// The database itself: what the replication endpoints stream from and
    /// the follower applies to.
    pub fn db(&self) -> &Arc<RwLock<Database>> {
        &self.db
    }

    /// Whether this directory follows another router's.
    pub fn following(&self) -> bool {
        read(&self.db).history().following
    }

    /// Whether the database has moved since the maps were read: on a standby
    /// every write the primary sent moves it.
    pub fn stale(&self) -> bool {
        let g = read(&self.db);
        g.change_seq() != self.seq || g.adoptions() != self.adopted
    }

    /// Brings the maps up to the database when it has moved: from the
    /// changes since they were read where the change ring can say what
    /// they were, and by reading them again where it cannot. The tenants
    /// those changes placed on the copy a failover promoted, off the node
    /// the maps had them on ([`FailedOver`], `failed_from`): what a router
    /// following this directory had out there for each is to be ended. A
    /// move is none, nor is a failover off a node the maps had not placed
    /// the tenant on -- the changes read at once took it there by a move,
    /// whose source still answers -- nor one the changes read at once moved
    /// on from, `failed_from` cleared: that node's requests wait as before.
    pub fn refresh(&mut self) -> Result<Vec<FailedOver>> {
        if self.stale() && !self.catch_up()? {
            self.reload()?;
        }
        Ok(std::mem::take(&mut self.failed_over))
    }

    /// The tenant of `row` -- `tenants`' fields as [`tenant_fields`] names
    /// them -- failed over off the node the maps place it on, where it is:
    /// asked before the maps take the row.
    fn failed_over_off(&self, row: &[Value]) -> Option<FailedOver> {
        let (Value::Text(tenant), Value::Text(to), Some(Value::Text(from))) =
            (&row[0], &row[1], row.get(3))
        else {
            return None;
        };
        let was = self.tenants.get(tenant.as_str())?;
        if was.node != *from || to == from {
            return None;
        }
        let addr = self.nodes.get(from)?.addr.clone();
        Some(FailedOver {
            tenant: tenant.clone(),
            node: from.clone(),
            addr,
        })
    }

    fn reload(&mut self) -> Result<()> {
        let g = read(&self.db);
        let mut ids = Ids {
            kept: true,
            ..Ids::default()
        };
        let mut nodes = BTreeMap::new();
        let select = format!("get nodes select {}", node_fields(&g).join(", "));
        for (id, mut row) in rows(&g, "nodes", &select)? {
            ids.nodes.insert(id, text(&row[0]));
            nodes.insert(text(&row[0]), node_of(&mut row));
        }
        let (mut tenants, mut homes) = (HashMap::new(), HashMap::new());
        let mut failed_over = Vec::new();
        let select = format!("get tenants select {}", tenant_fields(&g).join(", "));
        for (id, row) in rows(&g, "tenants", &select)? {
            ids.tenants.insert(id, text(&row[0]));
            failed_over.extend(self.failed_over_off(&row));
            put_tenant(&mut tenants, &mut homes, text(&row[0]), &row);
        }
        let mut pairs = Pairs::new();
        for (id, row) in rows(&g, "pairs", "get pairs select node, standby")? {
            ids.pairs.insert(id, text(&row[0]));
            pairs.insert(text(&row[0]), text(&row[1]));
        }
        let mut replicas = Replicas::new();
        for (id, row) in rows(&g, "replicas", "get replicas select tenant, node")? {
            ids.replicas.insert(id, text(&row[0]));
            replicas.insert(text(&row[0]), text(&row[1]));
        }
        let mut quotas = HashMap::new();
        for (id, row) in rows(&g, "quotas", "get quotas select tenant, quota")? {
            ids.quotas.insert(id, text(&row[0]));
            quotas.insert(text(&row[0]), text(&row[1]));
        }
        let mut regions = BTreeMap::new();
        for (id, row) in rows(&g, "regions", "get regions select name, routers")? {
            ids.regions.insert(id, text(&row[0]));
            regions.insert(text(&row[0]), routers_of(&row[1]));
        }
        let mut scope = None;
        for (id, row) in rows(&g, "scope", "get scope select region")? {
            ids.scope.insert(id, text(&row[0]));
            scope = Some(text(&row[0]));
        }
        let mut readers = HashMap::new();
        let select = format!("get readers select {}", reader_fields(&g).join(", "));
        for (id, row) in rows(&g, "readers", &select)? {
            ids.readers.insert(id, text(&row[0]));
            put_reader(&mut readers, &row);
        }
        let mut lineages = HashMap::new();
        let select = format!("get lineages select {}", lineage_fields(&g).join(", "));
        for (id, row) in rows(&g, "lineages", &select)? {
            ids.lineages.insert(id, text(&row[0]));
            lineages.insert(text(&row[0]), Lineage::of(&row));
        }
        self.seq = g.change_seq();
        self.adopted = g.adoptions();
        self.nodes = nodes;
        self.tenants = tenants;
        self.homes = homes;
        self.pairs = pairs;
        self.replicas = replicas;
        self.quotas = quotas;
        self.regions = regions;
        self.scope = scope;
        self.readers = readers;
        self.lineages = lineages;
        self.ids = ids;
        self.arrived = g.collection("tenants").is_ok();
        self.failed_over.extend(failed_over);
        Ok(())
    }

    /// The maps brought up to the database from the changes since they were
    /// read. On a standby every change the primary makes lands here, and
    /// reading every map again held the router's write lock 6.4 ms at
    /// 10 000 tenants and 93 ms at 100 000. `false` when the changes cannot
    /// say what happened -- an image adopted, the ring outrun, a schema
    /// changed, the ids left behind -- and the maps are to be read again.
    fn catch_up(&mut self) -> Result<bool> {
        let db = Arc::clone(&self.db);
        let g = read(&db);
        if !self.arrived || !self.ids.kept || g.adoptions() != self.adopted {
            return Ok(false);
        }
        // All five read before any map changes, so a collection the ring
        // cannot answer for leaves the maps as they were for the reload.
        let changes = |coll: &str, fields: &[&str]| -> Result<Option<ChangeBatch>> {
            let project: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
            match g.changes_since(coll, self.seq, None, Some(&project), &[]) {
                Ok(Changes::Batch(b)) if !b.schema_changed => Ok(Some(b)),
                Ok(_) | Err(Error::NotFound(_)) => Ok(None),
                Err(e) => Err(e),
            }
        };
        // Collections a directory from before them lacks -- a standby's,
        // following a primary from before them -- have no changes; one
        // that is there and cannot say has the maps read again.
        let optional = |coll: &str, fields: &[&str]| -> Result<Option<Option<ChangeBatch>>> {
            if g.collection(coll).is_err() {
                return Ok(Some(None));
            }
            Ok(changes(coll, fields)?.map(Some))
        };
        let (
            Some(nodes),
            Some(tenants),
            Some(pairs),
            Some(replicas),
            Some(quotas),
            Some(regions),
            Some(scope),
            Some(readers),
            Some(lineages),
        ) = (
            changes("nodes", &node_fields(&g))?,
            changes("tenants", &tenant_fields(&g))?,
            changes("pairs", &["node", "standby"])?,
            changes("replicas", &["tenant", "node"])?,
            changes("quotas", &["tenant", "quota"])?,
            optional("regions", &["name", "routers"])?,
            optional("scope", &["region"])?,
            optional("readers", &reader_fields(&g))?,
            optional("lineages", &lineage_fields(&g))?,
        )
        else {
            return Ok(false);
        };
        // Asked of the maps as they were, before any of them takes these
        // changes: the node a tenant was placed on, and where it is.
        let failed: Vec<FailedOver> = tenants
            .puts
            .rows
            .iter()
            .filter_map(|r| self.failed_over_off(&r.values))
            .collect();
        self.failed_over.extend(failed);
        let ids = &mut self.ids;
        apply(&mut ids.nodes, nodes, |k, v| match v {
            Some(v) => drop(self.nodes.insert(k.into(), node_of(v))),
            None => drop(self.nodes.remove(k)),
        });
        apply(&mut ids.tenants, tenants, |k, v| match v {
            Some(v) => put_tenant(&mut self.tenants, &mut self.homes, k.into(), v),
            None => {
                self.tenants.remove(k);
                self.homes.remove(k);
            }
        });
        if let Some(regions) = regions {
            apply(&mut ids.regions, regions, |k, v| match v {
                Some(v) => drop(self.regions.insert(k.into(), routers_of(&v[1]))),
                None => drop(self.regions.remove(k)),
            });
        }
        if let Some(scope) = scope {
            apply(&mut ids.scope, scope, |k, v| match v {
                Some(_) => self.scope = Some(k.into()),
                None => self.scope = None,
            });
        }
        if let Some(readers) = readers {
            apply(&mut ids.readers, readers, |k, v| match v {
                Some(v) => put_reader(&mut self.readers, v),
                None => drop_reader(&mut self.readers, k),
            });
        }
        if let Some(lineages) = lineages {
            apply(&mut ids.lineages, lineages, |k, v| match v {
                Some(v) => drop(self.lineages.insert(k.into(), Lineage::of(v))),
                None => drop(self.lineages.remove(k)),
            });
        }
        apply(&mut ids.pairs, pairs, |k, v| match v {
            Some(v) => drop(self.pairs.insert(k.into(), text(&v[1]))),
            None => drop(self.pairs.remove(k)),
        });
        apply(&mut ids.replicas, replicas, |k, v| match v {
            Some(v) => drop(self.replicas.insert(k.into(), text(&v[1]))),
            None => drop(self.replicas.remove(k)),
        });
        apply(&mut ids.quotas, quotas, |k, v| match v {
            Some(v) => drop(self.quotas.insert(k.into(), text(&v[1]))),
            None => drop(self.quotas.remove(k)),
        });
        self.seq = g.change_seq();
        Ok(true)
    }

    /// Whether the maps have arrived; see the field.
    pub fn arrived(&self) -> bool {
        self.arrived
    }

    /// The node `name`'s tenants are replicated to, if any.
    pub fn standby(&self, name: &str) -> Option<&str> {
        self.pairs.get(name).map(String::as_str)
    }

    /// Whether `name` is some node's standby: its tenants follow that
    /// node's, so a tenant is never placed or moved there -- it would open
    /// as a replica of one the other node does not have.
    pub fn is_standby(&self, name: &str) -> bool {
        self.pairs.values().any(|s| s == name)
    }

    /// Records (or clears) the node a node's tenants are replicated to.
    pub fn set_standby(&mut self, node: &str, standby: Option<&str>) -> Result<()> {
        match standby {
            None => {
                self.run("del pairs where node = $1", &[Value::Text(node.into())])?;
                self.pairs.remove(node);
            }
            Some(s) => {
                let params = [Value::Text(node.into()), Value::Text(s.into())];
                if self.pairs.contains_key(node) {
                    self.run("set pairs {standby: $2} where node = $1", &params)?;
                } else {
                    self.run("put pairs {node: $1, standby: $2}", &params)?;
                }
                self.pairs.insert(node.into(), s.into());
            }
        }
        Ok(())
    }

    /// The node holding a tenant's replica of its own, if it has one.
    pub fn replica(&self, tenant: &str) -> Option<&str> {
        self.replicas.get(tenant).map(String::as_str)
    }

    /// The tenants whose replica `node` holds, sorted.
    pub fn replicas_on(&self, node: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .replicas
            .iter()
            .filter(|(_, n)| n.as_str() == node)
            .map(|(t, _)| t.clone())
            .collect();
        out.sort();
        out
    }

    /// The replicas of `primary`'s tenants on each node that holds any.
    pub fn replicas_from(&self, primary: &str) -> BTreeMap<&str, usize> {
        let mut by = BTreeMap::new();
        for (t, n) in &self.replicas {
            if self.tenants.get(t).is_some_and(|p| p.node == primary) {
                *by.entry(n.as_str()).or_default() += 1;
            }
        }
        by
    }

    /// The replicas on each node, every node named.
    pub fn replicas_by_node(&self) -> BTreeMap<&str, usize> {
        let mut by: BTreeMap<&str, usize> = self.nodes.keys().map(|n| (n.as_str(), 0)).collect();
        for n in self.replicas.values() {
            *by.entry(n.as_str()).or_default() += 1;
        }
        by
    }

    /// Records (or clears) the node holding a tenant's replica.
    pub fn set_replica(&mut self, tenant: &str, node: Option<&str>) -> Result<()> {
        match node {
            None if self.replicas.contains_key(tenant) => {
                self.run(
                    "del replicas where tenant = $1",
                    &[Value::Text(tenant.into())],
                )?;
                self.replicas.remove(tenant);
            }
            None => {}
            Some(n) => {
                let params = [Value::Text(tenant.into()), Value::Text(n.into())];
                if self.replicas.contains_key(tenant) {
                    self.run("set replicas {node: $2} where tenant = $1", &params)?;
                } else {
                    self.run("put replicas {tenant: $1, node: $2}", &params)?;
                }
                self.replicas.insert(tenant.into(), n.into());
            }
        }
        Ok(())
    }

    /// The quota set for a tenant over its node's, as the JSON a node is
    /// sent (`PUT /_admin/tenants/<t>/quota`), where one is set.
    pub fn quota(&self, tenant: &str) -> Option<&str> {
        self.quotas.get(tenant).map(String::as_str)
    }

    /// Records (or clears) the quota set for a tenant.
    pub fn set_quota(&mut self, tenant: &str, quota: Option<&str>) -> Result<()> {
        match quota {
            None if self.quotas.contains_key(tenant) => {
                self.run(
                    "del quotas where tenant = $1",
                    &[Value::Text(tenant.into())],
                )?;
                self.quotas.remove(tenant);
            }
            None => {}
            Some(q) => {
                let params = [Value::Text(tenant.into()), Value::Text(q.into())];
                if self.quotas.contains_key(tenant) {
                    self.run("set quotas {quota: $2} where tenant = $1", &params)?;
                } else {
                    self.run("put quotas {tenant: $1, quota: $2}", &params)?;
                }
                self.quotas.insert(tenant.into(), q.into());
            }
        }
        Ok(())
    }

    pub fn nodes(&self) -> &BTreeMap<String, Node> {
        &self.nodes
    }

    pub fn node(&self, name: &str) -> Option<&Node> {
        self.nodes.get(name)
    }

    /// The region of the node `name`; the unnamed one for a node it does
    /// not know.
    pub fn region_of(&self, name: &str) -> &str {
        self.nodes.get(name).map_or("", |n| n.region.as_str())
    }

    /// The region a tenant lives in: its node's, or the region keeping its
    /// own directory it is at home in.
    pub fn tenant_region(&self, tenant: &str) -> Option<&str> {
        match self.tenants.get(tenant) {
            Some(p) => Some(self.region_of(&p.node)),
            None => self.home(tenant),
        }
    }

    /// The region a tenant lives in where that region keeps its own
    /// directory: the global directory's home for it.
    pub fn home(&self, tenant: &str) -> Option<&str> {
        self.homes.get(tenant).map(String::as_str)
    }

    /// Whether the directory holds `tenant` at all: placed, or at home in a
    /// region keeping its own directory.
    pub fn exists(&self, tenant: &str) -> bool {
        self.tenants.contains_key(tenant) || self.homes.contains_key(tenant)
    }

    /// `(tenant, region)` for each tenant at home in a region keeping its
    /// own directory, sorted by name.
    pub fn homes(&self) -> Vec<(String, String)> {
        let mut out: Vec<_> = self
            .homes
            .iter()
            .map(|(t, r)| (t.clone(), r.clone()))
            .collect();
        out.sort();
        out
    }

    /// The regions keeping their own directory, and their routers' URLs.
    pub fn regions(&self) -> &BTreeMap<String, Vec<String>> {
        &self.regions
    }

    /// The routers of `region`, where it keeps its own directory: the one
    /// keeping it first.
    pub fn routers(&self, region: &str) -> Option<&[String]> {
        self.regions.get(region).map(Vec::as_slice)
    }

    /// Records (or clears) a region keeping its own directory.
    pub fn set_region(&mut self, region: &str, routers: Option<&[String]>) -> Result<()> {
        match routers {
            None => {
                self.run("del regions where name = $1", &[Value::Text(region.into())])?;
                self.regions.remove(region);
            }
            Some(urls) => {
                let params = [Value::Text(region.into()), Value::Text(urls.join(","))];
                if self.regions.contains_key(region) {
                    self.run("set regions {routers: $2} where name = $1", &params)?;
                } else {
                    self.run("put regions {name: $1, routers: $2}", &params)?;
                }
                self.regions.insert(region.into(), urls.to_vec());
            }
        }
        Ok(())
    }

    /// The region this directory holds, where it is a region's own.
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    /// Checks that this directory is the one a router keeping `region`'s --
    /// or, `None`, the global one -- opens, and marks a new one as
    /// `region`'s. A directory that follows another is not checked here:
    /// its rows arrive later, the scope among them.
    pub fn settle_scope(&mut self, region: Option<&str>) -> std::result::Result<(), String> {
        if self.following() {
            return Ok(());
        }
        match (region, self.scope.clone()) {
            (None, None) => Ok(()),
            (Some(r), Some(s)) if r == s => Ok(()),
            (None, Some(s)) => Err(format!(
                "this directory is region `{s}`'s own: start the router with --region {s}"
            )),
            (Some(r), Some(s)) => Err(format!("this directory is region `{s}`'s own, not `{r}`'s")),
            (Some(r), None)
                if self.nodes.is_empty() && self.tenants.is_empty() && self.homes.is_empty() =>
            {
                self.run("put scope {region: $1}", &[Value::Text(r.into())])
                    .map_err(|e| e.to_string())?;
                self.scope = Some(r.into());
                Ok(())
            }
            (Some(r), None) => Err(format!(
                "this directory holds nodes or tenants and names no region: it is a global \
                 directory, which --region {r} does not open; give the region a file of its own"
            )),
        }
    }

    /// Whether the nodes `a` and `b` are known to be in one zone: both
    /// zones named, and the same. A zone not named is not known to be any.
    pub fn same_zone(&self, a: &str, b: &str) -> bool {
        match (self.nodes.get(a), self.nodes.get(b)) {
            (Some(a), Some(b)) => !a.zone.is_empty() && a.zone == b.zone,
            _ => false,
        }
    }

    /// Whether the node `name` holds what a region is promised to: a
    /// tenant, a tenant's replica, or a place in a pair. Its region is fixed
    /// while it does -- a tenant's residency would change under it, and a
    /// copy would sit in another region than its primary.
    pub fn holds(&self, name: &str) -> bool {
        self.tenants.values().any(|p| p.node == name)
            || self.replicas.values().any(|n| n == name)
            || self.pairs.contains_key(name)
            || self.is_standby(name)
            || self.readers.values().flatten().any(|r| r.node == name)
    }

    /// A tenant's read replicas on this directory's nodes.
    pub fn readers(&self, tenant: &str) -> &[Reader] {
        self.readers.get(tenant).map_or(&[], Vec::as_slice)
    }

    /// A tenant's read replica on a node of `region`, if it has one here.
    pub fn reader_in(&self, tenant: &str, region: &str) -> Option<&Reader> {
        self.readers(tenant)
            .iter()
            .find(|r| self.region_of(&r.node) == region)
    }

    /// `(tenant, reader)` for every read replica this directory keeps,
    /// sorted: what the router keeps following its tenants' primaries.
    pub fn all_readers(&self) -> Vec<(String, Reader)> {
        let mut out: Vec<(String, Reader)> = self
            .readers
            .iter()
            .flat_map(|(t, rs)| rs.iter().map(move |r| (t.clone(), r.clone())))
            .collect();
        out.sort_by(|a, b| (&a.0, &a.1.node).cmp(&(&b.0, &b.1.node)));
        out
    }

    /// The read replicas on each node, every node named.
    pub fn readers_by_node(&self) -> BTreeMap<&str, usize> {
        let mut by: BTreeMap<&str, usize> = self.nodes.keys().map(|n| (n.as_str(), 0)).collect();
        for r in self.readers.values().flatten() {
            *by.entry(r.node.as_str()).or_default() += 1;
        }
        by
    }

    /// Records a tenant's read replica on `node`, following `follows`, a
    /// copy of the tenant of `lineage`, told it is one where `marked`.
    pub fn set_reader(
        &mut self,
        tenant: &str,
        node: &str,
        follows: &str,
        lineage: Option<&str>,
        marked: bool,
    ) -> Result<()> {
        let params = [
            Value::Text(format!("{tenant}/{node}")),
            Value::Text(tenant.into()),
            Value::Text(node.into()),
            Value::Text(follows.into()),
            lineage.map_or(Value::Null, |l| Value::Text(l.into())),
            match marked {
                true => Value::Text("1".into()),
                false => Value::Null,
            },
        ];
        if self.readers(tenant).iter().any(|r| r.node == node) {
            self.run(
                "set readers {follows: $4, lineage: $5, marked: $6} where key = $1",
                &params,
            )?;
        } else {
            self.run(
                "put readers {key: $1, tenant: $2, node: $3, follows: $4, lineage: $5, \
                 marked: $6}",
                &params,
            )?;
        }
        put_reader(&mut self.readers, &params);
        Ok(())
    }

    /// `tenant`'s lineage, as its node said (`lineages`).
    pub fn lineage(&self, tenant: &str) -> Option<String> {
        self.lineages.get(tenant).map(|l| l.now.clone())
    }

    /// The lineages `tenant`'s succeeded ([`Directory::succeed_lineage`]),
    /// oldest first.
    pub fn former_lineages(&self, tenant: &str) -> &[String] {
        self.lineages.get(tenant).map_or(&[], |l| &l.was[..])
    }

    /// The history `tenant`'s primary forked at its last failover, as
    /// the promotion answered it: the copy promoted at the next must hold
    /// it among its own.
    pub fn history(&self, tenant: &str) -> Option<String> {
        self.lineages.get(tenant).and_then(|l| l.history.clone())
    }

    /// Records `tenant`'s lineage, or that it has none known: a tenant
    /// made, or its image taken in, which no lineage before it is.
    pub fn set_lineage(&mut self, tenant: &str, lineage: Option<&str>) -> Result<()> {
        let fresh = lineage.map(|l| Lineage {
            now: l.to_string(),
            ..Lineage::default()
        });
        self.put_lineage(tenant, fresh)
    }

    /// Records the history `tenant`'s primary forked as it was promoted,
    /// where its lineage is known: what the copy promoted then held of the
    /// tenant says nothing of the copy promoted at the next failover.
    pub fn set_history(&mut self, tenant: &str, history: &str) -> Result<()> {
        match self.history_change(tenant, history) {
            None => Ok(()),
            Some(stmt) => self.write_block(&[stmt]),
        }
        .map(|_| self.history_noted(tenant, history))
    }

    /// Records `tenant` placed on `node` as a promotion there left it, the
    /// node `from` it was failed over off (`failed_from`, [`FailedOver`]),
    /// and what the promotion said beside it ([`Promoted`]): the identity
    /// it minted, the lineage the promoted file is of where it is another
    /// ([`Self::succeed_lineage`]) and the history it forked
    /// ([`Self::set_history`]). One block, one sync -- the history a
    /// statement of its own was a second fsync for every tenant a failover
    /// promotes, under the router's write lock, and another lineage synced
    /// before the placement, a crash between the two left the lineage
    /// naming the promoted file and the placement the node it was promoted
    /// off. `from` goes in the placement's own statement, so a router
    /// following the directory reads the two together or neither.
    pub fn place_promoted(
        &mut self,
        tenant: &str,
        node: &str,
        from: Option<&str>,
        said: Promoted<'_>,
    ) -> Result<()> {
        if said.instance.is_some() && !self.made("files") {
            self.run(FILES, &[])?;
        }
        let kept = self.keeps_failed_from();
        let place = match (self.exists(tenant), kept) {
            (true, true) => "set tenants {node: $2, state: $3, failed_from: $4} where name = $1",
            (false, true) => "put tenants {name: $1, node: $2, state: $3, failed_from: $4}",
            (true, false) => "set tenants {node: $2, state: $3} where name = $1",
            (false, false) => "put tenants {name: $1, node: $2, state: $3}",
        };
        let mut params = vec![
            Value::Text(tenant.into()),
            Value::Text(node.into()),
            Value::Text(State::Active.as_str().into()),
        ];
        if kept {
            params.push(from.map_or(Value::Null, |f| Value::Text(f.into())));
        }
        let mut stmts = Vec::with_capacity(5);
        if let Some(id) = said.instance {
            stmts.extend(files_rows(tenant, node, id));
        }
        stmts.push((place, params.clone()));
        // Another lineage is a record of its own, the history forked in it.
        let succeeded = (said.lineage)
            .and_then(|l| self.succeeded(tenant, l))
            .map(|l| Lineage {
                history: said.history.map(str::to_string),
                ..l
            });
        match &succeeded {
            Some(l) => stmts.extend(self.lineage_rows(tenant, Some(l))),
            None => stmts.extend(said.history.and_then(|h| self.history_change(tenant, h))),
        }
        self.write_block(&stmts)?;
        put_tenant(&mut self.tenants, &mut self.homes, tenant.into(), &params);
        match (succeeded, said.history) {
            (Some(l), _) => drop(self.lineages.insert(tenant.into(), l)),
            (None, Some(h)) => self.history_noted(tenant, h),
            (None, None) => {}
        }
        Ok(())
    }

    /// The statement recording `history` as `tenant`'s, where its lineage
    /// is known, the history is another and the collection has the field
    /// -- a standby router promoted where it stood, over a directory a
    /// router from before it wrote, never added it.
    fn history_change(&self, tenant: &str, history: &str) -> Option<Stmt> {
        let l = self.lineages.get(tenant)?;
        if l.history.as_deref() == Some(history) || lineage_fields(&read(&self.db)).len() <= 3 {
            return None;
        }
        Some((
            "set lineages {history: $2} where tenant = $1",
            vec![Value::Text(tenant.into()), Value::Text(history.into())],
        ))
    }

    /// `history` as `tenant`'s in the maps, where its lineage is known.
    fn history_noted(&mut self, tenant: &str, history: &str) {
        if let Some(l) = self.lineages.get_mut(tenant) {
            l.history = Some(history.to_string());
        }
    }

    /// Records that `tenant`'s primary is of `lineage` now, the one it was
    /// of kept among those it was: the same tenant, its primary promoted
    /// from an older file of it, or an older file of it put in its place.
    pub fn succeed_lineage(&mut self, tenant: &str, lineage: &str) -> Result<()> {
        match self.succeeded(tenant, lineage) {
            None => Ok(()),
            Some(l) => self.put_lineage(tenant, Some(l)),
        }
    }

    /// `tenant`'s lineage record once its primary is of `lineage`
    /// ([`Self::succeed_lineage`]): `None` where it is already.
    fn succeeded(&self, tenant: &str, lineage: &str) -> Option<Lineage> {
        let mut l = self.lineages.get(tenant).cloned().unwrap_or_default();
        if l.now == lineage {
            return None;
        }
        if !l.now.is_empty() && !l.was.contains(&l.now) {
            l.was.push(std::mem::take(&mut l.now));
        }
        l.was.retain(|w| w != lineage);
        l.now = lineage.to_string();
        // Another file's: the history the one before forked is not in it.
        l.history = None;
        Some(l)
    }

    /// `tenant`'s lineage record replaced, its old row and the new one in
    /// one block: two statements synced apart, a crash between them left
    /// the tenant with none, and a promotion then sent its node none to
    /// hold the copy to.
    fn put_lineage(&mut self, tenant: &str, lineage: Option<Lineage>) -> Result<()> {
        let stmts = self.lineage_rows(tenant, lineage.as_ref());
        self.write_block(&stmts)?;
        match lineage {
            Some(l) => self.lineages.insert(tenant.into(), l),
            None => self.lineages.remove(tenant),
        };
        Ok(())
    }

    /// The statements recording `lineage` as `tenant`'s, or that it has
    /// none known: its row dropped, and the new one put.
    fn lineage_rows(&self, tenant: &str, lineage: Option<&Lineage>) -> Vec<Stmt> {
        let key = Value::Text(tenant.into());
        let mut out = vec![("del lineages where tenant = $1", vec![key.clone()])];
        let Some(l) = lineage else {
            return out;
        };
        let was = match l.was.is_empty() {
            true => Value::Null,
            false => Value::Text(l.was.join(" ")),
        };
        let mut params = vec![key, Value::Text(l.now.clone()), was];
        // Written where the collection has the field: a standby router
        // promoted where it stood, over a directory a router from before
        // it wrote, never added it.
        let kept = lineage_fields(&read(&self.db)).len() > 3;
        let sql = match &l.history {
            Some(h) if kept => {
                params.push(Value::Text(h.clone()));
                "put lineages {tenant: $1, lineage: $2, was: $3, history: $4}"
            }
            _ => "put lineages {tenant: $1, lineage: $2, was: $3}",
        };
        out.push((sql, params));
        out
    }

    /// The regions a read replica of `tenant`'s name may be kept in
    /// (`traces`), sorted.
    pub fn traced_in(&self, tenant: &str) -> Result<Vec<String>> {
        let g = read(&self.db);
        let stmt = fennec_ql::parse_one("get traces select region where tenant = $1")?;
        let mut out = match g.query(&stmt, &[Value::Text(tenant.into())]) {
            Ok(Response::Rows(rs)) => rs.rows.into_iter().map(|r| text(&r.values[0])).collect(),
            Ok(_) | Err(Error::NotFound(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Notes that `region` may keep a read replica of `tenant`'s name.
    pub fn set_trace(&mut self, tenant: &str, region: &str) -> Result<()> {
        if self.traced_in(tenant)?.iter().any(|r| r == region) {
            return Ok(());
        }
        let params = [
            Value::Text(format!("{tenant}/{region}")),
            Value::Text(tenant.into()),
            Value::Text(region.into()),
        ];
        self.run("put traces {key: $1, tenant: $2, region: $3}", &params)
    }

    /// Notes that `region` keeps no read replica of `tenant`'s name.
    pub fn remove_trace(&mut self, tenant: &str, region: &str) -> Result<()> {
        let key = Value::Text(format!("{tenant}/{region}"));
        self.run("del traces where key = $1", &[key])
    }

    /// Every file a router noted as left on a node ([`Leftover`]), by key.
    pub fn leftovers(&self) -> Result<Vec<Leftover>> {
        self.leftovers_at(None)
    }

    /// [`Self::leftovers`], or the one at `key` alone, by its hash: a
    /// repair and a delete ask file by file.
    fn leftovers_at(&self, key: Option<String>) -> Result<Vec<Leftover>> {
        let g = read(&self.db);
        // `instances` where the collection has it: a standby's, following a
        // primary from before it, has not.
        let instances = match g
            .collection("leftovers")
            .is_ok_and(|c| c.schema.field_pos("instances").is_some())
        {
            true => ", instances",
            false => "",
        };
        let at = key.as_ref().map_or("", |_| " where key = $1");
        let sql = format!("get leftovers select tenant, node, why, noted{instances}{at} order key");
        let params: Vec<Value> = key.into_iter().map(Value::Text).collect();
        let found = rows_with(&g, "leftovers", &sql, &params)?;
        Ok(found
            .into_iter()
            .map(|(_, row)| Leftover {
                tenant: text(&row[0]),
                node: text(&row[1]),
                why: text(&row[2]),
                noted: match row[3] {
                    Value::Int(n) => n,
                    _ => 0,
                },
                // A text this router cannot read names none: a file kept.
                instances: row.get(4).map_or(Vec::new(), |v| {
                    let ids: Option<Vec<u64>> = text(v)
                        .split_whitespace()
                        .map(fennec_http::instance::parse)
                        .collect();
                    ids.unwrap_or_default()
                }),
            })
            .collect())
    }

    /// The identity `tenant`'s file on `node` carried as this router placed
    /// or changed it (`files`): none where it learned none, or where the
    /// directory -- a standby's following a primary from before it -- keeps
    /// no such record.
    pub fn placed_instance(&self, tenant: &str, node: &str) -> Option<u64> {
        self.placed_file(tenant, node)?
    }

    /// Whether this directory names a file of `tenant` on `node`, and the
    /// identity it does by ([`Self::placed_instance`]): `Some(None)` for one
    /// its node, from before identities, answered none of.
    pub fn placed_file(&self, tenant: &str, node: &str) -> Option<Option<u64>> {
        let named = self.file_at(tenant, node, "get files select instance where key = $1")?;
        Some(fennec_http::instance::parse(&named))
    }

    /// What `sql` selects of `tenant`'s row on `node` in `files`, where it
    /// has one: empty where the row holds none. A directory from before
    /// `files`, or before the field, has none.
    fn file_at(&self, tenant: &str, node: &str, sql: &str) -> Option<String> {
        let key = Value::Text(format!("{tenant}/{node}"));
        let found = rows_with(&read(&self.db), "files", sql, &[key]).ok()?;
        Some(text(&found.first()?.1[0]))
    }

    /// The identity `tenant`'s file on `node` carried as this router made
    /// it a copy of the file this directory has the tenant served from, on
    /// `primary`, still, and that file's own. None for an old primary's, nor
    /// for a copy made before a failover or a move since: either may hold
    /// writes that file never did, which a copy of it, taking none of its
    /// own, cannot. The primary's row may be an older file's all the same,
    /// so its node is asked which it holds (`Router::take_back_copies`).
    pub fn copy_following(&self, tenant: &str, node: &str, primary: &str) -> Option<(u64, u64)> {
        let of = self.file_at(tenant, node, "get files select follows where key = $1")?;
        let of = fennec_http::instance::parse(&of)?;
        let id = self.placed_instance(tenant, node)?;
        (self.placed_instance(tenant, primary) == Some(of)).then_some((id, of))
    }

    /// Records the identity `tenant`'s file on `node` carries, as its node
    /// answered the call that made or changed it -- `None` where it named
    /// none -- unsynced: the write at once after it -- a replica's record, a
    /// release's block -- syncs it, and lost, the file is reported, never
    /// followed ([`FILES`]). `follows`, for a copy, is the identity its
    /// primary's file carries ([`Self::copy_following`]). A placement writes
    /// its file's in its own block ([`Self::place_with`],
    /// [`Self::place_promoted`]).
    pub fn note_placed(
        &mut self,
        tenant: &str,
        node: &str,
        id: Option<u64>,
        follows: Option<u64>,
    ) -> Result<()> {
        if !self.made("files") {
            self.run(FILES, &[])?;
        }
        // A standby router promoted where it stood, over a directory from
        // before the field, has not added it.
        let kept = (read(&self.db).collection("files")?.schema)
            .field_pos(FILE_FIELDS[0])
            .is_some();
        if follows.is_some() && !kept {
            self.run("alter collection files add field follows text", &[])?;
        }
        let [del, mut put] = files_rows(tenant, node, id);
        if let Some(of) = follows {
            put.0 = "put files {key: $1, tenant: $2, node: $3, instance: $4, follows: $5}";
            put.1.push(Value::Text(fennec_http::instance::text(of)));
        }
        self.write_block_as(&[del, put], false)
    }

    /// Records `id` as the identity of `tenant`'s file on `node`, a move's
    /// source its node has just frozen, on disk before this returns: where
    /// this directory named it by another or by none, the file put there by a
    /// `fennec restore` or by hand. A router promoted in the middle of the
    /// move holds it frozen by that alone (`Router::hold_source`), and is
    /// sent what is on disk. Named so already, nothing is written.
    pub fn note_source(&mut self, tenant: &str, node: &str, id: u64) -> Result<()> {
        if self.placed_instance(tenant, node) == Some(id) {
            return Ok(());
        }
        self.note_placed(tenant, node, Some(id), None)?;
        write(&self.db).sync()
    }

    /// Forgets `tenant`'s file on `node`, whose node said it holds none,
    /// unsynced: lost, a delete of the tenant asks that node again. Nothing
    /// is written where no row names it.
    pub fn forget_placed(&mut self, tenant: &str, node: &str) -> Result<()> {
        if self.placed_file(tenant, node).is_none() {
            return Ok(());
        }
        let [del, _] = files_rows(tenant, node, None);
        self.write_block_as(&[del], false)
    }

    /// What the directory knows of `tenant`'s webhook secrets: `None` where
    /// it sets none, or the directory -- a standby's following a primary
    /// from before it -- keeps no such record.
    pub fn hook_set(&self, tenant: &str) -> Option<HookSet> {
        self.hook_sets(Some(tenant)).pop().map(|(_, s)| s)
    }

    /// The [`HookSet`]s the directory keeps, `tenant`'s alone where named:
    /// read where asked, the one reader of them.
    pub fn hook_sets(&self, tenant: Option<&str>) -> Vec<(String, HookSet)> {
        let g = read(&self.db);
        if g.collection("hook_sets").is_err() {
            return Vec::new();
        }
        let (sql, params) = match tenant {
            Some(t) => (" where tenant = $1", vec![Value::Text(t.into())]),
            None => ("", Vec::new()),
        };
        let sql = format!("get hook_sets select tenant, names, version, behind{sql}");
        let rows = fennec_ql::parse_one(&sql)
            .ok()
            .and_then(|stmt| match g.query(&stmt, &params) {
                Ok(Response::Rows(rs)) => Some(rs.rows),
                _ => None,
            });
        (rows.unwrap_or_default().iter())
            .map(|r| (text(&r.values[0]), hook_set_of(&r.values[1..])))
            .collect()
    }

    /// How many tenants have a copy lacking their set's version:
    /// `fennec_router_tenants_hooks_behind`.
    pub fn hooks_behind(&self) -> usize {
        self.hook_sets(None)
            .iter()
            .filter(|(_, s)| !s.behind.is_empty())
            .count()
    }

    /// Records what `tenant`'s webhook secrets are -- or forgets them,
    /// `None`, and where its set has no hook and no copy lacks it.
    pub fn set_hook_set(&mut self, tenant: &str, set: Option<&HookSet>) -> Result<()> {
        let set = set.filter(|s| !s.names.is_empty() || !s.behind.is_empty());
        if !self.made("hook_sets") {
            if set.is_none() {
                return Ok(());
            }
            self.run(HOOK_SETS, &[])?;
        }
        self.write_block(&hook_set_rows(tenant, set))
    }

    /// `tenant`'s file on `node`, where it is noted as left there.
    pub fn leftover(&self, tenant: &str, node: &str) -> Result<Option<Leftover>> {
        let at = self.leftovers_at(Some(format!("{tenant}/{node}")))?;
        Ok(at.into_iter().next())
    }

    /// How many files a router noted as left on nodes:
    /// `fennec_router_files_left`.
    pub fn files_left(&self) -> usize {
        self.leftovers().map_or(0, |l| l.len())
    }

    /// Notes `tenant`'s file on `node` as left there, why, and the
    /// identities it may carry ([`Leftover`]): noted again, at the change it
    /// is noted at now, so a look begun before forgets nothing of it, and
    /// under these identities alone -- a file noted again is the one the
    /// router's latest call left. A directory from before `leftovers`, or
    /// before `instances`, led now by a router that keeps them -- the
    /// standby of an older primary, promoted -- is given them first.
    pub fn note_leftover(
        &mut self,
        tenant: &str,
        node: &str,
        why: &str,
        instances: &[u64],
    ) -> Result<()> {
        self.make_leftovers()?;
        let left = Left {
            node,
            why,
            instances,
        };
        self.write_block(&self.leftover_rows(tenant, left))
    }

    /// `leftovers` made, with `instances`, where the directory -- one from
    /// before them, led now by a router that keeps them -- has not.
    fn make_leftovers(&mut self) -> Result<()> {
        if read(&self.db).collection("leftovers").is_err() {
            self.run(LEFTOVERS, &[])?;
        }
        if read(&self.db)
            .collection("leftovers")?
            .schema
            .field_pos("instances")
            .is_none()
        {
            self.run("alter collection leftovers add field instances text", &[])?;
        }
        Ok(())
    }

    /// The statements noting `left` as `tenant`'s file left on its node, at
    /// the change the directory stands at ([`Self::note_leftover`]).
    fn leftover_rows(&self, tenant: &str, left: Left<'_>) -> [Stmt; 2] {
        let key = Value::Text(format!("{tenant}/{}", left.node));
        let ids: Vec<String> = (left.instances.iter())
            .map(|&id| fennec_http::instance::text(id))
            .collect();
        let row = vec![
            key.clone(),
            Value::Text(tenant.into()),
            Value::Text(left.node.into()),
            Value::Text(left.why.into()),
            Value::Int(read(&self.db).change_seq().min(i64::MAX as u64) as i64),
            match ids.is_empty() {
                true => Value::Null,
                false => Value::Text(ids.join(" ")),
            },
        ];
        [
            ("del leftovers where key = $1", vec![key]),
            (
                "put leftovers {key: $1, tenant: $2, node: $3, why: $4, noted: $5, \
                 instances: $6}",
                row,
            ),
        ]
    }

    /// Records `m`, a move across regions about to begin, in one block --
    /// before its source is frozen, so a router stopped at any step after
    /// finds it ([`Move`]) -- `moves` made first, apart, where the
    /// directory has none.
    pub fn note_move(&mut self, m: &Move) -> Result<()> {
        if !self.made("moves") {
            self.run(MOVES, &[])?;
        }
        let key = Value::Text(m.tenant.clone());
        let row = vec![
            key.clone(),
            Value::Text(m.source.clone()),
            Value::Text(m.region.clone()),
            m.node.clone().map_or(Value::Null, Value::Text),
        ];
        self.write_block(&[
            ("del moves where tenant = $1", vec![key]),
            (
                "put moves {tenant: $1, source: $2, region: $3, node: $4, landed: false}",
                row,
            ),
        ])
    }

    /// Records that `tenant`'s move has its image on its node, and what its
    /// flip records beside the placement ([`Move::landed`]): one statement.
    pub fn move_landed(&mut self, tenant: &str, landed: &Landed) -> Result<()> {
        let text = |v: &Option<String>| v.clone().map_or(Value::Null, Value::Text);
        let hooks = landed.hooks.as_ref();
        let params = vec![
            Value::Text(tenant.into()),
            text(&landed.lineage),
            text(&landed.quota),
            Value::Text(hooks.map_or(String::new(), |h| h.names.join(" "))),
            Value::Text(hooks.map_or(String::new(), |h| h.version.clone())),
        ];
        self.run(
            "set moves {landed: true, lineage: $2, quota: $3, names: $4, version: $5} \
             where tenant = $1",
            &params,
        )
    }

    /// The moves across regions begun and not recorded done, by tenant.
    pub fn moves(&self) -> Vec<Move> {
        let g = read(&self.db);
        let sql = "get moves select tenant, source, region, node, landed, lineage, quota, \
                   names, version order tenant";
        let Ok(found) = rows(&g, "moves", sql) else {
            return Vec::new();
        };
        let opt = |v: &Value| match v {
            Value::Text(t) => Some(t.clone()),
            _ => None,
        };
        (found.into_iter())
            .map(|(_, r)| Move {
                tenant: text(&r[0]),
                source: text(&r[1]),
                region: text(&r[2]),
                node: opt(&r[3]),
                landed: matches!(r[4], Value::Bool(true)).then(|| Landed {
                    lineage: opt(&r[5]),
                    quota: opt(&r[6]),
                    hooks: Some(hook_set_of(&r[7..9])).filter(|s| !s.names.is_empty()),
                }),
            })
            .collect()
    }

    /// `tenant`'s move across regions, begun and not recorded done.
    pub fn move_of(&self, tenant: &str) -> Option<Move> {
        if !self.made("moves") {
            return None;
        }
        self.moves().into_iter().find(|m| m.tenant == tenant)
    }

    /// Records that `tenant`'s move is being undone after it landed, before
    /// anything of it is ([`Move::landed`] none again): a finish then takes
    /// it back, never forward onto a copy the undoing deleted. One
    /// statement.
    pub fn move_unlanded(&mut self, tenant: &str) -> Result<()> {
        self.run(
            "set moves {landed: false} where tenant = $1",
            &[Value::Text(tenant.into())],
        )
    }

    /// Forgets `tenant`'s move: undone, or found done.
    pub fn forget_move(&mut self, tenant: &str) -> Result<()> {
        if !self.made("moves") {
            return Ok(());
        }
        self.run("del moves where tenant = $1", &[Value::Text(tenant.into())])
    }

    /// The node `tenant` was last failed over off (`failed_from`), where its
    /// placement names one.
    pub fn failed_from(&self, tenant: &str) -> Option<String> {
        self.beside(tenant, "failed_from")
    }

    /// Records `tenant` placed on `from` as moving inside this directory,
    /// `id` its move, and its target `to` until all of the move is undone
    /// but the source's thaw ([`OwnMove`]): written before the source is
    /// frozen, so a router stopped at any step after finds it.
    pub fn place_moving(
        &mut self,
        tenant: &str,
        from: &str,
        id: u64,
        to: Option<&str>,
    ) -> Result<()> {
        // A standby router promoted where it stood, over a directory from
        // before the fields, has not added them.
        for f in TENANT_FIELDS {
            let has = (read(&self.db).collection("tenants")?.schema)
                .field_pos(f)
                .is_some();
            if !has {
                self.run(&format!("alter collection tenants add field {f} text"), &[])?;
            }
        }
        let mut mark = format!(
            "{} {:016x}",
            fennec_http::instance::text(id),
            read(&self.db).history().current()
        );
        if let Some(to) = to {
            mark.push(' ');
            mark.push_str(to);
        }
        let ((sql, mut params), row) = self.placing(tenant, from, State::Moving);
        // A move is a placed tenant's, so its row is there to mark.
        if let Some(moving_to) = params.get_mut(4) {
            *moving_to = Value::Text(mark);
        }
        self.run(sql, &params)?;
        put_tenant(&mut self.tenants, &mut self.homes, tenant.into(), &row);
        Ok(())
    }

    /// `tenant`'s move inside this directory, begun and not recorded done:
    /// none for a tenant a move across regions marked moving, nor for one a
    /// router from before `moving_to` did.
    pub fn own_move(&self, tenant: &str) -> Option<OwnMove> {
        let p = self.tenants.get(tenant)?;
        if p.state != State::Moving {
            return None;
        }
        let mark = self.beside(tenant, "moving_to")?;
        let mut parts = mark.splitn(3, ' ');
        let id = fennec_http::instance::parse(parts.next()?)?;
        let history = u64::from_str_radix(parts.next()?, 16).ok()?;
        Some(OwnMove {
            tenant: tenant.into(),
            from: p.node.clone(),
            id,
            to: parts.next().map(str::to_string),
            ours: self.begun_here(history),
        })
    }

    /// Whether what was written on `history` was written to this file: its
    /// current one, or the one an open that found it not stopped clean
    /// forked from, and nothing since -- a flip is on disk before a request
    /// goes by it ([`Self::run`]), so a killed router's own file has it.
    /// Taken for a promotion, a kill left the source frozen for as long as
    /// the move's target was down too. A copy of the file taken while the
    /// move was under way, opened in its place, forks as that file does and
    /// is not told from it here: the move may have been done after it, its
    /// source then deleted (`Router::thaw_source`).
    fn begun_here(&self, history: u64) -> bool {
        let db = read(&self.db);
        let now = db.history().current();
        now == history
            || (db.forked_on_open() == Some(now) && db.history_found().current() == history)
    }

    /// Every [`Self::own_move`], by tenant.
    pub fn own_moves(&self) -> Vec<OwnMove> {
        let mut moving: Vec<&String> = (self.tenants.iter())
            .filter(|(_, p)| p.state == State::Moving)
            .map(|(t, _)| t)
            .collect();
        moving.sort_unstable();
        moving
            .into_iter()
            .filter_map(|t| self.own_move(t))
            .collect()
    }

    /// The text `field` of `tenant`'s placement holds, where it holds one:
    /// read from the database, as nothing maps it.
    fn beside(&self, tenant: &str, field: &str) -> Option<String> {
        let g = read(&self.db);
        if !g
            .collection("tenants")
            .is_ok_and(|c| c.schema.field_pos(field).is_some())
        {
            return None;
        }
        let sql = format!("get tenants select {field} where name = $1");
        let stmt = fennec_ql::parse_one(&sql).ok()?;
        match g.query(&stmt, &[Value::Text(tenant.into())]) {
            Ok(Response::Rows(rs)) => rs.rows.into_iter().find_map(|r| match &r.values[0] {
                Value::Text(n) if !n.is_empty() => Some(n.clone()),
                _ => None,
            }),
            _ => None,
        }
    }

    /// Forgets `tenant`'s file on `node` as left there -- gone, or the
    /// tenant's own copy now -- where it is noted, and, given `noted`, only
    /// where it was noted then and not again since: a look that began
    /// before a file was noted again may have missed it. Whether one went.
    pub fn forget_leftover(
        &mut self,
        tenant: &str,
        node: &str,
        noted: Option<i64>,
    ) -> Result<bool> {
        match self.leftover(tenant, node)? {
            Some(l) if noted.is_none_or(|n| n == l.noted) => {
                let key = Value::Text(format!("{tenant}/{node}"));
                self.run("del leftovers where key = $1", &[key])?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Forgets a tenant's read replica on `node`.
    pub fn remove_reader(&mut self, tenant: &str, node: &str) -> Result<()> {
        let key = format!("{tenant}/{node}");
        self.run("del readers where key = $1", &[Value::Text(key.clone())])?;
        drop_reader(&mut self.readers, &key);
        Ok(())
    }

    /// The node holding the copy a failover of `tenant` promotes -- its
    /// replica of its own, or its node's standby -- if it has one.
    pub fn copy_of(&self, tenant: &str) -> Option<&str> {
        self.replica(tenant).or_else(|| {
            let p = self.tenants.get(tenant)?;
            self.standby(&p.node)
        })
    }

    /// Per region, the tenants whose copy is known to be in their primary's
    /// zone -- a datacenter lost takes both -- every region a node names:
    /// what a scrape reports, counted in one pass.
    pub fn same_zone_copies(&self) -> BTreeMap<&str, usize> {
        let mut by: BTreeMap<&str, usize> = self
            .nodes
            .values()
            .map(|n| (n.region.as_str(), 0))
            .collect();
        for (t, p) in &self.tenants {
            if self.copy_of(t).is_some_and(|c| self.same_zone(&p.node, c)) {
                *by.entry(self.region_of(&p.node)).or_default() += 1;
            }
        }
        by
    }

    /// Per region, the tenants with no copy a failover could promote -- no
    /// replica of their own and no standby on their node -- every region a
    /// node names: what a scrape reports with `--replicas`, counted in one
    /// pass. A tenant whose replica's attach failed is among them until a
    /// repair's try lands, and so is one whose replica's node was failed
    /// over, and one its region has no other node for.
    pub fn uncopied(&self) -> BTreeMap<&str, usize> {
        // Put in a region at a time: collected, the map was a stable sort
        // of its own, 3.8 KB of the router's code.
        let mut by: BTreeMap<&str, usize> = BTreeMap::new();
        for n in self.nodes.values() {
            by.entry(n.region.as_str()).or_insert(0);
        }
        for (t, p) in &self.tenants {
            if self.copy_of(t).is_none() {
                *by.entry(self.region_of(&p.node)).or_default() += 1;
            }
        }
        by
    }

    pub fn placement(&self, tenant: &str) -> Option<&Placement> {
        self.tenants.get(tenant)
    }

    /// The tenants on each node, every node named, and how many are in a
    /// move: what a scrape reports, counted without the copy
    /// [`Directory::tenants`] makes of 100 000 names.
    pub fn load_by_node(&self) -> (BTreeMap<&str, usize>, usize) {
        let mut by: BTreeMap<&str, usize> = self.nodes.keys().map(|n| (n.as_str(), 0)).collect();
        let mut moving = 0;
        for p in self.tenants.values() {
            *by.entry(p.node.as_str()).or_default() += 1;
            moving += (p.state == State::Moving) as usize;
        }
        (by, moving)
    }

    /// The tenants each node holds the primary of, sorted, every node named:
    /// what a node's lease names under automatic failover. One pass, not a
    /// [`Directory::tenants`] copy a node.
    pub fn primaries(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> =
            self.nodes.keys().map(|n| (n.clone(), Vec::new())).collect();
        for (t, p) in &self.tenants {
            if let Some(list) = out.get_mut(&p.node) {
                list.push(t.clone());
            }
        }
        for list in out.values_mut() {
            list.sort_unstable();
        }
        out
    }

    /// `(tenant, placement)`, sorted by name.
    pub fn tenants(&self) -> Vec<(String, Placement)> {
        let mut out: Vec<_> = self
            .tenants
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Adds a node or changes its address, token, region and zone.
    pub fn set_node(&mut self, name: &str, node: Node) -> Result<()> {
        // The unnamed region and zone are null, as a node written before
        // the fields reads them.
        let named = |s: &str| match s {
            "" => Value::Null,
            s => Value::Text(s.into()),
        };
        let params = [
            Value::Text(name.into()),
            Value::Text(node.addr.clone()),
            Value::Text(node.token.as_str().into()),
            named(&node.region),
            named(&node.zone),
        ];
        if self.nodes.contains_key(name) {
            self.run(
                "set nodes {addr: $2, token: $3, region: $4, zone: $5} where name = $1",
                &params,
            )?;
        } else {
            self.run(
                "put nodes {name: $1, addr: $2, token: $3, region: $4, zone: $5}",
                &params,
            )?;
        }
        self.nodes.insert(name.into(), node);
        Ok(())
    }

    /// Refused while a tenant is placed on it: the directory would point
    /// at a node it no longer knows how to reach.
    pub fn remove_node(&mut self, name: &str) -> Result<()> {
        if let Some((t, _)) = self.tenants.iter().find(|(_, p)| p.node == name) {
            return Err(Error::Query(format!(
                "node `{name}` still holds tenant `{t}`: move or delete its tenants first"
            )));
        }
        // A read replica's record let go of with its node left its copy
        // following its primary with nothing to stop it, should the node
        // come back: each is taken off first, or forgotten for a node gone.
        if let Some((t, _)) = self
            .readers
            .iter()
            .find(|(_, rs)| rs.iter().any(|r| r.node == name))
        {
            return Err(Error::Query(format!(
                "node `{name}` still holds a read replica of `{t}`: DELETE \
                 /_shard/tenants/{t}/read-replicas/<region> first, with ?forget for a node \
                 gone for good"
            )));
        }
        self.run("del nodes where name = $1", &[Value::Text(name.into())])?;
        self.nodes.remove(name);
        // The pairs it was on either side of go with it.
        self.set_standby(name, None)?;
        let holders: Vec<String> = self
            .pairs
            .iter()
            .filter(|(_, s)| s.as_str() == name)
            .map(|(n, _)| n.clone())
            .collect();
        for n in holders {
            self.set_standby(&n, None)?;
        }
        // And the replicas on it: those tenants have none until a repair.
        for t in self.replicas_on(name) {
            self.set_replica(&t, None)?;
        }
        Ok(())
    }

    /// Records where a tenant lives, and in what state: on a node, or with
    /// `node` [`HOME`] and a region, at home in a region keeping its own
    /// directory. One statement either way, so a tenant leaving for such a
    /// region, or coming back, is never in neither.
    ///
    /// No failover: `failed_from` is cleared, so a router following the
    /// directory reads this placement as the move or the create it is, not
    /// as the failover an earlier placement of the row was. Nor a move
    /// inside this directory, `moving_to` cleared with it
    /// ([`Self::place_moving`]).
    pub fn place(&mut self, tenant: &str, node: &str, state: State) -> Result<()> {
        let ((sql, params), row) = self.placing(tenant, node, state);
        self.run(sql, &params)?;
        put_tenant(&mut self.tenants, &mut self.homes, tenant.into(), &row);
        Ok(())
    }

    /// The statement [`Self::place`] writes, and the row the maps take of
    /// it ([`put_tenant`]).
    fn placing(&self, tenant: &str, node: &str, state: State) -> (Stmt, [Value; 5]) {
        let row = [
            Value::Text(tenant.into()),
            Value::Text(node.into()),
            Value::Text(state.as_str().into()),
            Value::Null,
            Value::Null,
        ];
        let stmt = match (self.exists(tenant), tenant_fields(&read(&self.db)).len()) {
            (true, 5..) => (
                "set tenants {node: $2, state: $3, failed_from: $4, moving_to: $5} \
                 where name = $1",
                row.to_vec(),
            ),
            (true, 4) => (
                "set tenants {node: $2, state: $3, failed_from: $4} where name = $1",
                row[..4].to_vec(),
            ),
            (true, _) => (
                "set tenants {node: $2, state: $3} where name = $1",
                row[..3].to_vec(),
            ),
            (false, _) => (
                "put tenants {name: $1, node: $2, state: $3}",
                row[..3].to_vec(),
            ),
        };
        (stmt, row)
    }

    /// [`Self::place`], and what `with` names beside the placement -- its
    /// file's identity, its lineage, its quota, its hook set, its replica
    /// dropped -- in one block, one sync: a create, a move's flip, a tenant
    /// taken in from another region or moved to one. Written a statement
    /// at a time, each synced, a crash or a refused write between two left
    /// the placement without what goes with it: a move across regions
    /// flipped, answered 500 and kept the copies of the region it left, its
    /// lineage dropped; a move within one flipped with no hook set
    /// recorded, which no copy made after it was then sent; a create placed
    /// a tenant whose file it took back. One record, a router following
    /// the directory reads all of it or none. `files` and `hook_sets`,
    /// which a router from before them never made, are made first, apart,
    /// where the block writes a row of one.
    pub fn place_with(
        &mut self,
        tenant: &str,
        node: &str,
        state: State,
        with: Beside<'_>,
    ) -> Result<()> {
        let hooks = (with.hooks).map(|s| s.filter(|s| !s.names.is_empty() || !s.behind.is_empty()));
        if with.instance.is_some() && !self.made("files") {
            self.run(FILES, &[])?;
        }
        if matches!(hooks, Some(Some(_))) && !self.made("hook_sets") {
            self.run(HOOK_SETS, &[])?;
        }
        if with.left.is_some() {
            self.make_leftovers()?;
        }
        let mut stmts = Vec::with_capacity(12);
        if let Some(l) = with.left {
            stmts.extend(self.leftover_rows(tenant, l));
        }
        if with.moved && self.made("moves") {
            let key = vec![Value::Text(tenant.into())];
            stmts.push(("del moves where tenant = $1", key));
        }
        if let Some(id) = with.instance {
            stmts.extend(files_rows(tenant, node, id));
        }
        let (place, row) = self.placing(tenant, node, state);
        stmts.push(place);
        let lineage = (with.lineage).map(|l| {
            l.map(|now| Lineage {
                now: now.to_string(),
                ..Lineage::default()
            })
        });
        if let Some(l) = &lineage {
            stmts.extend(self.lineage_rows(tenant, l.as_ref()));
        }
        // A quota's row and a replica's dropped where the maps, read from
        // the file, know one, as `set_quota` and `set_replica` drop them: a
        // statement deleting nothing is parsed and run all the same, a
        // microsecond each of a create that pays for none.
        if let Some(q) = with.quota {
            stmts.extend(quota_rows(tenant, q, self.quotas.contains_key(tenant)));
        }
        if let Some(s) = hooks.filter(|s| s.is_some() || self.made("hook_sets")) {
            stmts.extend(hook_set_rows(tenant, s));
        }
        if with.no_replica && self.replicas.contains_key(tenant) {
            let key = vec![Value::Text(tenant.into())];
            stmts.push(("del replicas where tenant = $1", key));
        }
        self.write_block(&stmts)?;
        put_tenant(&mut self.tenants, &mut self.homes, tenant.into(), &row);
        match lineage {
            Some(Some(l)) => drop(self.lineages.insert(tenant.into(), l)),
            Some(None) => drop(self.lineages.remove(tenant)),
            None => {}
        }
        match with.quota {
            Some(Some(q)) => drop(self.quotas.insert(tenant.into(), q.into())),
            Some(None) => drop(self.quotas.remove(tenant)),
            None => {}
        }
        if with.no_replica {
            self.replicas.remove(tenant);
        }
        Ok(())
    }

    /// Whether the directory holds collection `name`.
    fn made(&self, name: &str) -> bool {
        read(&self.db).collection(name).is_ok()
    }

    /// Whether `tenants` has `failed_from`: a standby router promoted
    /// where it stood, over a directory a router from before it wrote,
    /// never added it.
    fn keeps_failed_from(&self) -> bool {
        tenant_fields(&read(&self.db)).len() > 3
    }

    /// Records `tenant` at home in `region`, which keeps its own directory.
    pub fn place_home(&mut self, tenant: &str, region: &str) -> Result<()> {
        self.place(tenant, &format!("{HOME}{region}"), State::Active)
    }

    /// Forgets a tenant -- its placement or home, its files' identities,
    /// its lineage, its quota, its hook set and its replica -- in one
    /// block, one sync. Each a statement synced on its own, a crash after
    /// the placement went left the rest under the name: a tenant made again
    /// there had the old quota sent to its standby and its replica, its
    /// hooks counted behind for good, and an old copy among those a
    /// failover could promote. Not its read replicas, whose files the
    /// router takes off their nodes with them: a tenant leaving this
    /// directory for a region keeping its own keeps the ones here, which
    /// follow it there.
    pub fn remove_tenant(&mut self, tenant: &str) -> Result<()> {
        self.remove_tenant_with(tenant, &[])
    }

    /// [`Self::remove_tenant`], and each of `left` noted as a file of the
    /// tenant left on its node in the same block: a move's frozen source,
    /// which a tenant released into another region leaves placed by nothing
    /// ([`Beside::left`]), and a deleted tenant's files that stayed.
    pub fn remove_tenant_with(&mut self, tenant: &str, left: &[Left<'_>]) -> Result<()> {
        if !left.is_empty() {
            self.make_leftovers()?;
        }
        // Noted first, in the block: read before the guard below, as the
        // change it is noted at is read under a guard of its own.
        let mut stmts: Vec<Stmt> = left
            .iter()
            .flat_map(|l| self.leftover_rows(tenant, *l))
            .collect();
        {
            let g = read(&self.db);
            stmts.extend(
                [
                    ("files", "del files where tenant = $1"),
                    ("tenants", "del tenants where name = $1"),
                    ("lineages", "del lineages where tenant = $1"),
                    ("quotas", "del quotas where tenant = $1"),
                    ("hook_sets", "del hook_sets where tenant = $1"),
                    ("replicas", "del replicas where tenant = $1"),
                ]
                .into_iter()
                .filter(|(c, _)| g.collection(c).is_ok())
                .map(|(_, sql)| (sql, vec![Value::Text(tenant.into())])),
            );
        }
        self.write_block(&stmts)?;
        self.tenants.remove(tenant);
        self.homes.remove(tenant);
        self.lineages.remove(tenant);
        self.quotas.remove(tenant);
        self.replicas.remove(tenant);
        Ok(())
    }

    /// The longest lease a router leasing from this directory recorded
    /// (`leasing`): `None` where none did -- no router has leased from it
    /// yet, or only routers from before the record.
    pub fn lease_record(&self) -> Option<std::time::Duration> {
        let g = read(&self.db);
        let ms = rows(&g, "leasing", "get leasing select ms").ok()?;
        let ms = ms.iter().filter_map(|(_, row)| match row.first() {
            Some(Value::Int(ms)) if *ms > 0 => Some(*ms as u64),
            _ => None,
        });
        ms.max().map(std::time::Duration::from_millis)
    }

    /// Records `lease` as the longest a router leasing from this directory
    /// may have granted that can still run ([`Self::lease_record`]).
    pub fn record_lease(&mut self, lease: std::time::Duration) -> Result<()> {
        let ms = vec![Value::Int(lease.as_millis().min(i64::MAX as u128) as i64)];
        let held = !rows(&read(&self.db), "leasing", "get leasing select ms")?.is_empty();
        match held {
            true => self.run("set leasing {ms: $1}", &ms),
            false => self.run("put leasing {ms: $1}", &ms),
        }
    }

    /// One statement, then a sync: a directory change the router has
    /// acknowledged is on disk.
    fn run(&mut self, sql: &str, params: &[Value]) -> Result<()> {
        let stmt = fennec_ql::parse_one(sql)?;
        let mut g = write(&self.db);
        g.execute_with(&stmt, params)?;
        g.sync()?;
        // The maps are updated by the caller, not their ids; the counter
        // moved here.
        self.seq = g.change_seq();
        self.adopted = g.adoptions();
        self.ids.kept = false;
        Ok(())
    }

    /// Statements as one block, then one sync, as [`Self::run`] runs one.
    fn write_block(&mut self, stmts: &[(&str, Vec<Value>)]) -> Result<()> {
        self.write_block_as(stmts, true)
    }

    /// [`Self::write_block`], synced or not: unsynced only where a synced
    /// write follows at once ([`Self::note_placed`]).
    fn write_block_as(&mut self, stmts: &[(&str, Vec<Value>)], synced: bool) -> Result<()> {
        let parsed = stmts
            .iter()
            .map(|(sql, _)| fennec_ql::parse_one(sql))
            .collect::<Result<Vec<_>>>()?;
        let block: Vec<(&Statement, &[Value])> = parsed
            .iter()
            .zip(stmts)
            .map(|(s, (_, params))| (s, &params[..]))
            .collect();
        let mut g = write(&self.db);
        g.execute_block(&block).map_err(|(_, e)| e)?;
        if synced {
            g.sync()?;
        }
        // The maps are updated by the caller, not their ids; the counter
        // moved here.
        self.seq = g.change_seq();
        self.adopted = g.adoptions();
        self.ids.kept = false;
        Ok(())
    }
}

fn read(db: &Arc<RwLock<Database>>) -> std::sync::RwLockReadGuard<'_, Database> {
    db.read().unwrap_or_else(|e| e.into_inner())
}

fn write(db: &Arc<RwLock<Database>>) -> std::sync::RwLockWriteGuard<'_, Database> {
    db.write().unwrap_or_else(|e| e.into_inner())
}

/// One collection's changes into its map, through `edit`: a key and the
/// values to put under it, or none to take it out. A deletion takes out
/// the entry its id was behind, and a put the one its document had under
/// another key before it goes in under its own.
fn apply(
    ids: &mut HashMap<DocId, String>,
    batch: ChangeBatch,
    mut edit: impl FnMut(&str, Option<&mut [Value]>),
) {
    for id in batch.dels {
        if let Some(k) = ids.remove(&id) {
            edit(&k, None);
        }
    }
    for mut row in batch.puts.rows {
        let key = text(&row.values[0]);
        if let Some(old) = ids.insert(row.id, key.clone()) {
            if old != key {
                edit(&old, None);
            }
        }
        edit(&key, Some(&mut row.values));
    }
}

/// The fields a node is read by: its region and zone where the collection
/// has them -- a standby's, following a primary from before them, has not.
fn node_fields(db: &Database) -> Vec<&'static str> {
    let mut fields = vec!["name", "addr", "token"];
    if let Ok(c) = db.collection("nodes") {
        fields.extend(
            NODE_FIELDS
                .iter()
                .filter(|f| c.schema.field_pos(f).is_some()),
        );
    }
    fields
}

/// The fields a tenant is read by: `failed_from` and `moving_to` where the
/// collection has them, in the order they came -- a standby's, following a
/// primary from before them, has not.
fn tenant_fields(db: &Database) -> Vec<&'static str> {
    let mut fields = vec!["name", "node", "state"];
    if let Ok(c) = db.collection("tenants") {
        fields.extend(
            TENANT_FIELDS
                .iter()
                .filter(|f| c.schema.field_pos(f).is_some()),
        );
    }
    fields
}

/// A node from its row, its token taken out of the row rather than copied:
/// the text the engine read is the node's [`Secret`](fennec_http::crypto::Secret)
/// then, wiped as it is let go, and the row is freed holding none of it --
/// a standby router reads its nodes' rows at every write its primary makes
/// to them.
fn node_of(row: &mut [Value]) -> Node {
    let token = match row.get_mut(2) {
        Some(Value::Text(t)) => std::mem::take(t),
        _ => String::new(),
    };
    Node {
        addr: text(&row[1]),
        token: token.into(),
        region: row.get(3).map(text).unwrap_or_default(),
        zone: row.get(4).map(text).unwrap_or_default(),
    }
}

fn placement_of(row: &[Value]) -> Placement {
    Placement {
        node: text(&row[1]),
        state: State::parse(&text(&row[2])),
    }
}

/// A row of `tenants` (`name, node, state`) into the map it belongs in: a
/// placement, or a home in a region keeping its own directory -- and out
/// of the other, where it was there before.
fn put_tenant(
    tenants: &mut HashMap<String, Placement>,
    homes: &mut HashMap<String, String>,
    name: String,
    row: &[Value],
) {
    let p = placement_of(row);
    match p.node.strip_prefix(HOME) {
        Some(region) => {
            tenants.remove(&name);
            homes.insert(name, region.to_string());
        }
        None => {
            homes.remove(&name);
            tenants.insert(name, p);
        }
    }
}

/// A row of `readers` (`key, tenant, node, follows`) into the map, in the
/// place of the one of its node.
fn put_reader(readers: &mut HashMap<String, Vec<Reader>>, row: &[Value]) {
    let (tenant, node) = (text(&row[1]), text(&row[2]));
    let list = readers.entry(tenant).or_default();
    list.retain(|r| r.node != node);
    list.push(Reader {
        node,
        follows: text(&row[3]),
        lineage: match row.get(4) {
            Some(Value::Text(l)) => Some(l.clone()),
            _ => None,
        },
        marked: matches!(row.get(5), Some(Value::Text(_))),
    });
    list.sort_by(|a, b| a.node.cmp(&b.node));
}

/// The read replica of `key` (`<tenant>/<node>`) out of the map.
fn drop_reader(readers: &mut HashMap<String, Vec<Reader>>, key: &str) {
    let Some((tenant, node)) = key.split_once('/') else {
        return;
    };
    if let Some(list) = readers.get_mut(tenant) {
        list.retain(|r| r.node != node);
        if list.is_empty() {
            readers.remove(tenant);
        }
    }
}

/// A region's routers as `regions` keeps them, comma-separated.
fn routers_of(v: &Value) -> Vec<String> {
    text(v)
        .split(',')
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(str::to_string)
        .collect()
}

fn rows(db: &Database, coll: &str, sql: &str) -> Result<Vec<(DocId, Vec<Value>)>> {
    rows_with(db, coll, sql, &[])
}

/// [`rows`] of a statement and its parameters.
fn rows_with(
    db: &Database,
    coll: &str,
    sql: &str,
    params: &[Value],
) -> Result<Vec<(DocId, Vec<Value>)>> {
    match db.query(&fennec_ql::parse_one(sql)?, params) {
        Ok(Response::Rows(rs)) => Ok(rs.rows.into_iter().map(|r| (r.id, r.values)).collect()),
        Ok(_) => Ok(Vec::new()),
        // A standby's collections arrive with the primary's first writes:
        // until they do the directory is empty, not broken. A collection
        // that is there and answers not found -- a field it lacks -- is
        // the error it is: read as empty, it forgot every row.
        Err(Error::NotFound(_)) if db.collection(coll).is_err() => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The fields of `readers` a select names: those the collection has, a
/// standby's following a primary from before `lineage` among them.
fn lineage_fields(db: &Database) -> Vec<&'static str> {
    let mut fields = vec!["tenant", "lineage", "was"];
    if let Ok(c) = db.collection("lineages") {
        fields.extend(
            LINEAGE_FIELDS
                .iter()
                .filter(|f| c.schema.field_pos(f).is_some()),
        );
    }
    fields
}

fn reader_fields(db: &Database) -> Vec<&'static str> {
    let mut fields = vec!["key", "tenant", "node", "follows"];
    if let Ok(c) = db.collection("readers") {
        fields.extend(
            READER_FIELDS
                .iter()
                .filter(|f| c.schema.field_pos(f).is_some()),
        );
    }
    fields
}

fn text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.clone(),
        _ => String::new(),
    }
}

/// The statements recording the identity `tenant`'s file on `node`
/// carries, or that none is known ([`Directory::note_placed`]).
fn files_rows(tenant: &str, node: &str, id: Option<u64>) -> [Stmt; 2] {
    let key = Value::Text(format!("{tenant}/{node}"));
    let row = vec![
        key.clone(),
        Value::Text(tenant.into()),
        Value::Text(node.into()),
        id.map_or(Value::Null, |id| {
            Value::Text(fennec_http::instance::text(id))
        }),
    ];
    [
        ("del files where key = $1", vec![key]),
        (
            "put files {key: $1, tenant: $2, node: $3, instance: $4}",
            row,
        ),
    ]
}

/// The statements recording `quota` as `tenant`'s, or that it has none:
/// its row dropped first where it has one (`kept`).
fn quota_rows(tenant: &str, quota: Option<&str>, kept: bool) -> Vec<Stmt> {
    let key = Value::Text(tenant.into());
    let mut out = Vec::with_capacity(2);
    if kept {
        out.push(("del quotas where tenant = $1", vec![key.clone()]));
    }
    if let Some(q) = quota {
        let row = vec![key, Value::Text(q.into())];
        out.push(("put quotas {tenant: $1, quota: $2}", row));
    }
    out
}

/// The statements recording `set` as `tenant`'s hook set, or that it has
/// none ([`Directory::set_hook_set`]): over a directory holding
/// [`HOOK_SETS`].
fn hook_set_rows(tenant: &str, set: Option<&HookSet>) -> Vec<Stmt> {
    let key = Value::Text(tenant.into());
    let mut out = vec![("del hook_sets where tenant = $1", vec![key.clone()])];
    if let Some(s) = set {
        let row = vec![
            key,
            Value::Text(s.names.join(" ")),
            Value::Text(s.version.clone()),
            Value::Text(s.behind.join(" ")),
        ];
        out.push((
            "put hook_sets {tenant: $1, names: $2, version: $3, behind: $4}",
            row,
        ));
    }
    out
}

/// A [`HookSet`] from its row's `names`, `version` and `behind`.
fn hook_set_of(values: &[Value]) -> HookSet {
    let words = |v: Option<&Value>| -> Vec<String> {
        v.map(text)
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(str::to_string)
            .collect()
    };
    HookSet {
        names: words(values.first()),
        version: values.get(1).map(text).unwrap_or_default(),
        behind: words(values.get(2)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node's token is taken out of the row the engine read, never
    /// copied: the block the engine decoded it into is the node's `Secret`,
    /// and the row keeps an empty text.
    #[test]
    fn a_nodes_token_is_moved_out_of_its_row() {
        let token = String::from("a node's admin token, of thirty-two bytes and more");
        let at = token.as_ptr();
        let mut row = vec![
            Value::Text("n1".into()),
            Value::Text("http://127.0.0.1:1".into()),
            Value::Text(token),
        ];
        let node = node_of(&mut row);
        assert_eq!(node.token.as_ptr(), at);
        assert!(matches!(&row[2], Value::Text(t) if t.is_empty()));
        assert_eq!(node.addr, "http://127.0.0.1:1");
    }

    /// A database whose `readers` is the one an earlier build wrote, with
    /// no `lineage`, holding one replica's record.
    fn old_readers() -> Database {
        let mut db = Database::new();
        for sql in [
            "create collection readers \
             (key text @hash, tenant text @hash, node text @hash, follows text)",
            r#"put readers {key: "acme/u1", tenant: "acme", node: "u1", follows: "http://e1"}"#,
        ] {
            db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        }
        db
    }

    /// A directory whose `readers` has no `lineage` keeps its records: the
    /// field is added as an alter, and a standby's, following a primary
    /// from before it, selects the fields it has. Asked of it, the select
    /// failed with the field not found, read as an empty directory: every
    /// read replica record forgotten.
    #[test]
    fn a_directory_from_before_readers_kept_lineage_keeps_its_records() {
        let mut d = Directory::load(Arc::new(RwLock::new(old_readers()))).unwrap();
        assert_eq!(d.readers("acme").len(), 1, "the record kept");
        assert_eq!(d.readers("acme")[0].lineage, None);
        assert!(
            !d.readers("acme")[0].marked,
            "placed by a router from before"
        );
        d.set_reader("acme", "u1", "http://e2", Some("aaaaaaaa"), true)
            .unwrap();
        d.reload().unwrap();
        assert_eq!(d.readers("acme")[0].lineage.as_deref(), Some("aaaaaaaa"));
        assert!(d.readers("acme")[0].marked, "marked as it was told again");

        let mut db = old_readers();
        db.follow(Vec::new()).unwrap();
        let standby = Directory::load(Arc::new(RwLock::new(db))).unwrap();
        assert_eq!(standby.readers("acme").len(), 1, "a standby's kept too");
    }

    /// A field not found in a collection that is there is the error it is,
    /// never an empty collection; only a collection not there yet -- a
    /// standby's, before the primary's first writes -- reads as empty.
    #[test]
    fn a_field_not_found_is_not_an_empty_directory() {
        let db = old_readers();
        let missing = rows(&db, "readers", "get readers select key, lineage");
        assert!(missing.is_err(), "{missing:?}");
        let none = rows(&db, "scope", "get scope select region").unwrap();
        assert!(none.is_empty());
    }

    /// A lineage succeeded keeps the one before among those the tenant was,
    /// reloaded alike; a lineage recorded afresh -- a tenant made again --
    /// keeps none.
    #[test]
    fn a_lineage_succeeded_keeps_the_one_before() {
        let mut d = Directory::in_memory();
        d.set_lineage("acme", Some("aaaaaaaa")).unwrap();
        d.succeed_lineage("acme", "bbbbbbbb").unwrap();
        d.succeed_lineage("acme", "bbbbbbbb").unwrap();
        d.succeed_lineage("acme", "cccccccc").unwrap();
        assert_eq!(d.lineage("acme").as_deref(), Some("cccccccc"));
        assert_eq!(d.former_lineages("acme"), ["aaaaaaaa", "bbbbbbbb"]);
        d.reload().unwrap();
        assert_eq!(d.former_lineages("acme"), ["aaaaaaaa", "bbbbbbbb"]);
        // Back to one it was: that one is no longer among them.
        d.succeed_lineage("acme", "aaaaaaaa").unwrap();
        assert_eq!(d.former_lineages("acme"), ["bbbbbbbb", "cccccccc"]);
        d.set_lineage("acme", Some("dddddddd")).unwrap();
        assert!(d.former_lineages("acme").is_empty());
    }

    /// Lineages are kept in the maps and follow the change ring, as
    /// placements do: a standby's catch up, a tenant gone takes its own.
    #[test]
    fn lineages_follow_the_change_ring() {
        let path =
            std::env::temp_dir().join(format!("fennec-dir-lin-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut d = Directory::open(&path).unwrap();
        d.set_node("n1", node("127.0.0.1:1")).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        d.set_lineage("acme", Some("aaaaaaaa")).unwrap();
        assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
        d.reload().unwrap();
        assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
        // A row written behind the maps, as a standby's follower writes
        // the primary's: caught up from the ring.
        {
            let mut g = write(&d.db);
            g.execute(
                &fennec_ql::parse_one(r#"put lineages {tenant: "beta", lineage: "bbbbbbbb"}"#)
                    .unwrap(),
            )
            .unwrap();
        }
        d.ids.kept = true;
        d.refresh().unwrap();
        assert_eq!(d.lineage("beta").as_deref(), Some("bbbbbbbb"));
        d.remove_tenant("acme").unwrap();
        assert_eq!(d.lineage("acme"), None);
        drop(d);
        let _ = std::fs::remove_file(&path);
    }

    /// The history a tenant's primary forked at its last failover is kept
    /// beside its lineage -- reloaded, and caught up from the ring as a
    /// standby catches up -- and goes where the lineage is succeeded by
    /// another file's, which does not hold it; with no lineage known it is
    /// not kept. A directory whose `lineages` has no `history`, a router's
    /// from before it, takes the field as an alter and keeps its rows.
    #[test]
    fn a_tenant_s_last_failover_history_is_kept_beside_its_lineage() {
        let mut d = Directory::in_memory();
        d.set_history("acme", "00000000000000aa").unwrap();
        assert_eq!(d.history("acme"), None, "kept with no lineage known");
        d.set_lineage("acme", Some("aaaaaaaa")).unwrap();
        d.set_history("acme", "aaaaaaaa000000bb").unwrap();
        assert_eq!(d.history("acme").as_deref(), Some("aaaaaaaa000000bb"));
        d.reload().unwrap();
        assert_eq!(d.history("acme").as_deref(), Some("aaaaaaaa000000bb"));
        assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
        // A promotion's placement and history, in one block.
        let forked = Promoted {
            history: Some("aaaaaaaa000000ff"),
            ..Promoted::default()
        };
        d.place_promoted("acme", "n2", Some("n1"), forked).unwrap();
        d.reload().unwrap();
        assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n2"));
        assert_eq!(d.history("acme").as_deref(), Some("aaaaaaaa000000ff"));
        {
            let mut g = write(&d.db);
            g.execute(
                &fennec_ql::parse_one(
                    r#"put lineages {tenant: "beta", lineage: "bbbbbbbb", history: "bbbbbbbb000000cc"}"#,
                )
                .unwrap(),
            )
            .unwrap();
        }
        d.ids.kept = true;
        d.refresh().unwrap();
        assert_eq!(d.history("beta").as_deref(), Some("bbbbbbbb000000cc"));
        d.succeed_lineage("acme", "dddddddd").unwrap();
        assert_eq!(d.history("acme"), None, "kept past another file's lineage");
        d.reload().unwrap();
        assert_eq!(d.history("acme"), None);

        let mut db = Database::new();
        for sql in [
            "create collection lineages (tenant text @hash, lineage text, was text)",
            r#"put lineages {tenant: "acme", lineage: "aaaaaaaa"}"#,
        ] {
            db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        }
        let mut d = Directory::load(Arc::new(RwLock::new(db))).unwrap();
        assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
        d.set_history("acme", "aaaaaaaa000000ee").unwrap();
        d.reload().unwrap();
        assert_eq!(d.history("acme").as_deref(), Some("aaaaaaaa000000ee"));
    }

    fn node(addr: &str) -> Node {
        Node {
            addr: addr.into(),
            token: "t".into(),
            ..Node::default()
        }
    }

    #[test]
    fn a_placement_survives_reopening() {
        let path = std::env::temp_dir().join(format!("fennec-dir-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut d = Directory::open(&path).unwrap();
            d.set_node("n1", node("127.0.0.1:1")).unwrap();
            d.set_node("n2", node("127.0.0.1:2")).unwrap();
            d.place("acme", "n1", State::Active).unwrap();
            d.place("acme", "n2", State::Moving).unwrap();
            d.place("beta", "n1", State::Active).unwrap();
            d.remove_tenant("beta").unwrap();
        }
        let d = Directory::open(&path).unwrap();
        assert_eq!(d.nodes().len(), 2);
        assert_eq!(
            d.placement("acme"),
            Some(&Placement {
                node: "n2".into(),
                state: State::Moving
            })
        );
        assert_eq!(d.placement("beta"), None);
        let _ = std::fs::remove_file(&path);
    }

    /// A tenant's replica is kept with the directory, and goes with the
    /// tenant, or with the node that held it.
    #[test]
    fn a_replica_is_kept_and_goes_with_its_tenant_or_node() {
        let path = std::env::temp_dir().join(format!("fennec-dir-r-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut d = Directory::open(&path).unwrap();
            for n in ["n1", "n2", "n3"] {
                d.set_node(n, node(n)).unwrap();
            }
            d.place("acme", "n1", State::Active).unwrap();
            d.place("beta", "n2", State::Active).unwrap();
            d.place("gamma", "n1", State::Active).unwrap();
            d.set_replica("acme", Some("n2")).unwrap();
            d.set_replica("beta", Some("n3")).unwrap();
            d.set_replica("gamma", Some("n3")).unwrap();
            d.set_replica("acme", Some("n3")).unwrap();
        }
        let mut d = Directory::open(&path).unwrap();
        assert_eq!(d.replica("acme"), Some("n3"));
        assert_eq!(d.replicas_on("n3"), ["acme", "beta", "gamma"]);
        assert_eq!(d.replicas_by_node()["n2"], 0);
        d.remove_tenant("gamma").unwrap();
        assert_eq!(d.replica("gamma"), None);
        d.remove_tenant("beta").unwrap();
        d.remove_node("n3").unwrap();
        assert_eq!(d.replica("acme"), None);
        let d = Directory::open(&path).unwrap();
        assert_eq!(d.replica("acme"), None);
        assert!(d.replicas_on("n3").is_empty());
        let _ = std::fs::remove_file(&path);
    }

    /// Writes made underneath the directory, as a standby's arrive from its
    /// primary.
    fn underneath(d: &Directory, sql: &str) {
        let mut g = d.db().write().unwrap();
        g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }

    /// The maps, in an order that does not depend on hashing.
    fn maps(d: &Directory) -> String {
        let mut pairs: Vec<String> = d.pairs.iter().map(|(k, v)| format!("{k}>{v}")).collect();
        pairs.sort();
        let mut replicas: Vec<String> =
            d.replicas.iter().map(|(k, v)| format!("{k}@{v}")).collect();
        replicas.sort();
        format!(
            "{:?} {:?} {pairs:?} {replicas:?} {:?} {:?} {:?} {:?}",
            d.nodes(),
            d.tenants(),
            d.homes(),
            d.regions(),
            d.scope(),
            d.all_readers()
        )
    }

    /// Catching up from the change ring leaves the maps a read of them
    /// gives, through puts, changes, a key that changes and deletions in
    /// each collection -- and a write of the router's own, or a ring the
    /// changes outran, reads them again.
    #[test]
    fn catching_up_gives_the_maps_a_reading_gives() {
        let mut d = Directory::in_memory();
        underneath(&d, r#"put nodes {name: "n1", addr: "a1", token: "t"}"#);
        underneath(
            &d,
            r#"put tenants {name: "acme", node: "n1", state: "active"}"#,
        );
        d.refresh().unwrap();
        for sql in [
            r#"put nodes {name: "n2", addr: "a2", token: "t"}"#,
            r#"put tenants {name: "beta", node: "n1", state: "active"}"#,
            r#"put tenants {name: "gamma", node: "n2", state: "moving"}"#,
            r#"set tenants {node: "n2", state: "moving"} where name = "acme""#,
            r#"set tenants {name: "beta2"} where name = "beta""#,
            r#"del tenants where name = "gamma""#,
            r#"put pairs {node: "n1", standby: "n2"}"#,
            r#"set nodes {addr: "a1b"} where name = "n1""#,
            r#"put nodes {name: "n3", addr: "a3", token: "t"}"#,
            r#"del nodes where name = "n3""#,
            r#"put replicas {tenant: "acme", node: "n1"}"#,
            r#"put replicas {tenant: "beta2", node: "n2"}"#,
            r#"set replicas {node: "n2"} where tenant = "acme""#,
            r#"del replicas where tenant = "beta2""#,
            r#"set nodes {region: "eu", zone: "eu-a"} where name = "n1""#,
            r#"put nodes {name: "n4", addr: "a4", token: "t", region: "us"}"#,
            r#"set nodes {zone: null} where name = "n1""#,
            // A tenant leaving for a region keeping its own directory, one
            // made there, and one coming back.
            r#"put regions {name: "us", routers: "http://a:1,http://b:2"}"#,
            r#"set tenants {node: "@us"} where name = "acme""#,
            r#"put tenants {name: "zeta", node: "@us", state: "active"}"#,
            r#"set regions {routers: "http://b:2"} where name = "us""#,
            r#"set tenants {node: "n1"} where name = "zeta""#,
            r#"del tenants where name = "acme""#,
            r#"put scope {region: "us"}"#,
            r#"del scope where region = "us""#,
            r#"del regions where name = "us""#,
            // Read replicas: two of one tenant, one re-pointed, one gone.
            r#"put readers {key: "zeta/n4", tenant: "zeta", node: "n4", follows: "http://a1"}"#,
            r#"put readers {key: "zeta/n2", tenant: "zeta", node: "n2", follows: "http://a1"}"#,
            r#"set readers {follows: "http://a2"} where key = "zeta/n4""#,
            r#"del readers where key = "zeta/n2""#,
        ] {
            underneath(&d, sql);
            assert!(d.stale());
            assert!(d.catch_up().unwrap(), "{sql}");
            let read = Directory::load(Arc::clone(d.db())).unwrap();
            assert_eq!(maps(&d), maps(&read), "{sql}");
        }

        // A write of the router's own keeps the maps, not their ids.
        d.place("delta", "n1", State::Active).unwrap();
        underneath(&d, r#"del tenants where name = "delta""#);
        assert!(!d.catch_up().unwrap());
        d.refresh().unwrap();
        assert_eq!(d.placement("delta"), None);

        // Changes past the ring's reach.
        d.db().write().unwrap().set_change_capacity(2);
        for i in 0..5 {
            underneath(
                &d,
                &format!(r#"put tenants {{name: "t{i}", node: "n2", state: "active"}}"#),
            );
        }
        assert!(!d.catch_up().unwrap());
        d.refresh().unwrap();
        let read = Directory::load(Arc::clone(d.db())).unwrap();
        assert_eq!(maps(&d), maps(&read));
    }

    /// What the changes since the maps were read show failed over off the
    /// node the maps placed a tenant on: a promotion's placement, naming
    /// the node it left (`failed_from`). Not a move, nor a failover off a
    /// node the maps had not placed the tenant on -- a move took it there
    /// in the same changes, and that move's source still answers -- nor
    /// one the same changes moved on from, nor a later change of a row a
    /// failover wrote. Told the same from the change ring and from reading
    /// the maps again, and the node's address is the one the maps had,
    /// though the same changes took the node out.
    #[test]
    fn a_failover_is_told_from_a_move() {
        let base = [
            r#"put nodes {name: "n1", addr: "a1", token: "t"}"#,
            r#"put nodes {name: "n2", addr: "a2", token: "t"}"#,
            r#"put nodes {name: "n3", addr: "a3", token: "t"}"#,
            r#"put tenants {name: "acme", node: "n1", state: "active"}"#,
        ];
        let failover = |from: &str, to: &str| {
            format!(
                r#"set tenants {{node: "{to}", state: "active", failed_from: "{from}"}} where name = "acme""#
            )
        };
        let moved = |to: &str| {
            [
                r#"set tenants {state: "moving"} where name = "acme""#.to_string(),
                format!(
                    r#"set tenants {{node: "{to}", state: "active", failed_from: null}} where name = "acme""#
                ),
            ]
        };
        let told = vec![FailedOver {
            tenant: "acme".into(),
            node: "n1".into(),
            addr: "a1".into(),
        }];
        let cases: Vec<(&str, Vec<String>, Vec<FailedOver>)> = vec![
            ("a failover", vec![failover("n1", "n2")], told.clone()),
            ("a move", moved("n2").to_vec(), vec![]),
            (
                "a move, then a failover",
                {
                    let mut c = moved("n2").to_vec();
                    c.push(failover("n2", "n3"));
                    c
                },
                vec![],
            ),
            (
                "a failover, then a move",
                {
                    let mut c = vec![failover("n1", "n2")];
                    c.extend(moved("n3"));
                    c
                },
                vec![],
            ),
            (
                "a failover, its node taken out",
                vec![
                    failover("n1", "n2"),
                    r#"del nodes where name = "n1""#.to_string(),
                ],
                told.clone(),
            ),
        ];
        for (what, changes, want) in cases {
            for reread in [false, true] {
                let mut d = Directory::in_memory();
                for sql in base {
                    underneath(&d, sql);
                }
                assert_eq!(d.refresh().unwrap(), vec![], "{what}: the base");
                for sql in &changes {
                    underneath(&d, sql);
                }
                // Read again: as an image adopted or a ring outrun has it.
                if reread {
                    d.ids.kept = false;
                }
                assert_eq!(d.refresh().unwrap(), want, "{what}, read again: {reread}");
                assert_eq!(d.refresh().unwrap(), vec![], "{what}: told once");
            }
        }
        // A row a failover wrote, changed again for another reason: no
        // failover of this change's.
        let mut d = Directory::in_memory();
        for sql in base {
            underneath(&d, sql);
        }
        d.refresh().unwrap();
        underneath(&d, &failover("n1", "n2"));
        assert_eq!(d.refresh().unwrap(), told);
        underneath(&d, r#"set tenants {state: "moving"} where name = "acme""#);
        assert_eq!(d.refresh().unwrap(), vec![]);
    }

    /// A promotion's placement names the node it left, and every other
    /// placement clears it; a directory from before the field takes it as
    /// it opens.
    #[test]
    fn a_promotion_names_the_node_it_left_and_a_move_clears_it() {
        let left = |d: &Directory| {
            let g = read(&d.db);
            let stmt =
                fennec_ql::parse_one(r#"get tenants select failed_from where name = "acme""#);
            match g.query(&stmt.unwrap(), &[]).unwrap() {
                Response::Rows(rs) => rs.rows[0].values[0].clone(),
                other => panic!("{other:?}"),
            }
        };
        let mut d = Directory::in_memory();
        d.place("acme", "n1", State::Active).unwrap();
        assert_eq!(left(&d), Value::Null);
        d.place_promoted("acme", "n2", Some("n1"), Promoted::default())
            .unwrap();
        assert_eq!(left(&d), Value::Text("n1".into()));
        assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n2"));
        d.place("acme", "n3", State::Moving).unwrap();
        assert_eq!(left(&d), Value::Null);

        let mut db = Database::new();
        for sql in [
            "create collection tenants (name text @hash, node text @hash, state text)",
            r#"put tenants {name: "acme", node: "n1", state: "active"}"#,
        ] {
            db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        }
        let mut d = Directory::load(Arc::new(RwLock::new(db))).unwrap();
        assert!(d.keeps_failed_from());
        assert_eq!(left(&d), Value::Null);
        d.place_promoted("acme", "n2", Some("n1"), Promoted::default())
            .unwrap();
        assert_eq!(left(&d), Value::Text("n1".into()));
    }

    /// A directory written before nodes had a region and a zone takes the
    /// fields as it opens: its nodes read the unnamed region and zone, and
    /// keep what they are given from then on.
    #[test]
    fn a_directory_from_before_regions_takes_them() {
        let path =
            std::env::temp_dir().join(format!("fennec-dir-old-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut db = fennec_core::fs::open(&path).unwrap();
            for sql in [
                "create collection nodes (name text @hash, addr text, token text)",
                r#"put nodes {name: "n1", addr: "a1", token: "t"}"#,
            ] {
                db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
            }
            db.sync().unwrap();
        }
        {
            let mut d = Directory::open(&path).unwrap();
            assert_eq!(d.node("n1"), Some(&node("a1")));
            assert_eq!(d.region_of("n1"), "");
            let mut n2 = node("a2");
            n2.region = "eu".into();
            n2.zone = "eu-b".into();
            d.set_node("n2", n2.clone()).unwrap();
            d.place("acme", "n2", State::Active).unwrap();
            assert_eq!(d.tenant_region("acme"), Some("eu"));
        }
        let d = Directory::open(&path).unwrap();
        assert_eq!(d.node("n1"), Some(&node("a1")));
        assert_eq!(
            d.node("n2").map(|n| (n.region.as_str(), n.zone.as_str())),
            Some(("eu", "eu-b"))
        );
        let _ = std::fs::remove_file(&path);
    }

    /// The copies in their primary's zone, by region: only where both zones
    /// are named and the same.
    #[test]
    fn a_copy_is_in_its_primarys_zone_only_where_both_are_named() {
        let mut d = Directory::in_memory();
        for (name, region, zone) in [
            ("e1", "eu", "a"),
            ("e2", "eu", "a"),
            ("e3", "eu", "b"),
            ("u1", "us", ""),
            ("u2", "us", ""),
        ] {
            let mut n = node(name);
            n.region = region.into();
            n.zone = zone.into();
            d.set_node(name, n).unwrap();
        }
        d.place("t1", "e1", State::Active).unwrap();
        d.place("t2", "e1", State::Active).unwrap();
        d.place("t3", "u1", State::Active).unwrap();
        d.set_replica("t1", Some("e2")).unwrap();
        d.set_replica("t2", Some("e3")).unwrap();
        d.set_replica("t3", Some("u2")).unwrap();
        let by = d.same_zone_copies();
        assert_eq!((by["eu"], by["us"]), (1, 0));
        // A pair's standby is a copy too.
        d.place("t4", "e3", State::Active).unwrap();
        d.set_node("e4", {
            let mut n = node("e4");
            n.region = "eu".into();
            n.zone = "b".into();
            n
        })
        .unwrap();
        d.set_standby("e3", Some("e4")).unwrap();
        assert_eq!(d.copy_of("t4"), Some("e4"));
        assert_eq!(d.same_zone_copies()["eu"], 2);
        // A tenant, a replica, either side of a pair: each holds its node's
        // region in place.
        for held in ["e1", "e2", "e3", "e4"] {
            assert!(d.holds(held), "{held}");
        }
        d.set_node("e5", node("e5")).unwrap();
        assert!(!d.holds("e5"));
    }

    /// The tenants with no copy a failover could promote, by region: a
    /// replica of its own is one, and so is its node's standby; every region
    /// a node names is there, at 0 or not, so an alert over it sees a count
    /// fall to nothing rather than vanish.
    #[test]
    fn a_tenant_without_a_copy_is_counted_in_its_region() {
        let mut d = Directory::in_memory();
        for (name, region) in [("e1", "eu"), ("e2", "eu"), ("e3", "eu"), ("u1", "us")] {
            let mut n = node(name);
            n.region = region.into();
            d.set_node(name, n).unwrap();
        }
        assert_eq!(
            d.uncopied().into_iter().collect::<Vec<_>>(),
            [("eu", 0), ("us", 0)]
        );
        d.place("t1", "e1", State::Active).unwrap();
        d.place("t2", "e1", State::Active).unwrap();
        d.place("t3", "u1", State::Active).unwrap();
        d.place("t4", "e3", State::Moving).unwrap();
        assert_eq!((d.uncopied()["eu"], d.uncopied()["us"]), (3, 1));
        d.set_replica("t1", Some("e2")).unwrap();
        assert_eq!(d.uncopied()["eu"], 2);
        // A pair's standby is t4's copy.
        let mut e4 = node("e4");
        e4.region = "eu".into();
        d.set_node("e4", e4).unwrap();
        d.set_standby("e3", Some("e4")).unwrap();
        assert_eq!((d.uncopied()["eu"], d.uncopied()["us"]), (1, 1));
        // A replica's node failed over: the tenant it kept a copy of has
        // none now, until a repair.
        d.set_replica("t1", None).unwrap();
        assert_eq!(d.uncopied()["eu"], 2);
    }

    /// A file a router left on a node is noted once by its tenant and node,
    /// with why and the change it was noted at, noted again at a later
    /// change; forgotten by the two, and, given the change a look read it
    /// at, only where it was not noted again since; kept across an open.
    /// A directory without the collection -- an older primary's, which a
    /// standby promoted now leads -- takes it as the first is noted, and
    /// forgets none it never had.
    #[test]
    fn a_file_left_on_a_node_is_noted_by_its_tenant_and_node() {
        let path =
            std::env::temp_dir().join(format!("fennec-dir-left-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let whys = |d: &Directory| -> Vec<(String, String, String)> {
            d.leftovers()
                .unwrap()
                .into_iter()
                .map(|l| (l.tenant, l.node, l.why))
                .collect()
        };
        let owned = |t: &str, n: &str, w: &str| (t.to_string(), n.to_string(), w.to_string());
        {
            let mut d = Directory::open(&path).unwrap();
            assert_eq!(d.leftovers().unwrap(), []);
            assert_eq!(d.files_left(), 0);
            d.note_leftover("acme", "n1", "a create taken back", &[0xa1, 0xa2])
                .unwrap();
            d.note_leftover("acme", "n2", "a move undone", &[0xb])
                .unwrap();
            d.note_leftover("beta", "n1", "first", &[0xc]).unwrap();
            let first = d.leftovers().unwrap()[2].noted;
            // Noted again: under the identities of the latest call alone.
            d.note_leftover("beta", "n1", "again", &[]).unwrap();
            let ids: Vec<Vec<u64>> = d
                .leftovers()
                .unwrap()
                .into_iter()
                .map(|l| l.instances)
                .collect();
            assert_eq!(ids, [vec![0xa1, 0xa2], vec![0xb], vec![]]);
            assert_eq!(
                d.leftover("acme", "n2").unwrap().map(|l| l.instances),
                Some(vec![0xb])
            );
            assert_eq!(
                whys(&d),
                [
                    owned("acme", "n1", "a create taken back"),
                    owned("acme", "n2", "a move undone"),
                    owned("beta", "n1", "again"),
                ]
            );
            assert_eq!(d.files_left(), 3);
            // Read before it was noted again: not forgotten by that look.
            assert!(!d.forget_leftover("beta", "n1", Some(first)).unwrap());
            let now = d.leftovers().unwrap()[2].noted;
            assert!(now > first);
            assert!(d.forget_leftover("beta", "n1", Some(now)).unwrap());
            assert!(d.forget_leftover("acme", "n1", None).unwrap());
            assert!(!d.forget_leftover("acme", "n1", None).unwrap());
            assert_eq!(whys(&d), [owned("acme", "n2", "a move undone")]);
        }
        {
            let mut d = Directory::open(&path).unwrap();
            assert_eq!(whys(&d), [owned("acme", "n2", "a move undone")]);
            d.db()
                .write()
                .unwrap()
                .execute(&fennec_ql::parse_one("drop collection leftovers").unwrap())
                .unwrap();
            assert_eq!(d.leftovers().unwrap(), []);
            assert!(!d.forget_leftover("acme", "n2", None).unwrap());
            d.note_leftover("gamma", "n3", "why", &[0xd]).unwrap();
            assert_eq!(whys(&d), [owned("gamma", "n3", "why")]);
            // A collection from before `instances`, a row an older router
            // noted: read with none, and given the field as one is noted.
            let old = [
                "drop collection leftovers",
                "create collection leftovers (key text @hash, tenant text, node text, why text, \
                 noted int)",
                "put leftovers {key: 'old/n1', tenant: 'old', node: 'n1', why: 'w', noted: 1}",
            ];
            for sql in old {
                let stmt = fennec_ql::parse_one(sql).unwrap();
                d.db().write().unwrap().execute(&stmt).unwrap();
            }
            let had = d.leftovers().unwrap();
            assert_eq!(had.len(), 1);
            assert_eq!(had[0].instances, Vec::<u64>::new());
            d.note_leftover("delta", "n1", "why", &[0xe]).unwrap();
            let ids: Vec<Vec<u64>> = d
                .leftovers()
                .unwrap()
                .into_iter()
                .map(|l| l.instances)
                .collect();
            assert_eq!(ids, [vec![0xe], vec![]]);
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A region's own directory names its region, and opens for that
    /// region's router alone; the global directory, holding nodes and
    /// naming none, for no region's router.
    #[test]
    fn a_directory_opens_for_the_router_of_what_it_holds() {
        let mut fresh = Directory::in_memory();
        fresh.settle_scope(Some("us")).unwrap();
        assert_eq!(fresh.scope(), Some("us"));
        fresh.settle_scope(Some("us")).unwrap();
        let other = fresh.settle_scope(Some("eu")).unwrap_err();
        assert!(other.contains("region `us`'s own"), "{other}");
        let global = fresh.settle_scope(None).unwrap_err();
        assert!(global.contains("--region us"), "{global}");

        let mut global = Directory::in_memory();
        global.settle_scope(None).unwrap();
        global.set_node("n1", node("a")).unwrap();
        let refused = global.settle_scope(Some("us")).unwrap_err();
        assert!(refused.contains("global directory"), "{refused}");
        assert_eq!(global.scope(), None);

        // A home is a tenant of the directory, and no placement.
        global.place_home("acme", "us").unwrap();
        assert!(global.exists("acme") && global.placement("acme").is_none());
        assert_eq!(global.tenant_region("acme"), Some("us"));
        assert!(global.primaries()["n1"].is_empty());
        global.place("acme", "n1", State::Active).unwrap();
        assert_eq!(global.home("acme"), None);
        assert_eq!(global.primaries()["n1"], ["acme"]);
    }

    /// A tenant's read replicas are kept with the directory, one a node,
    /// and go with the node that held them; a node holding one holds its
    /// region in place.
    #[test]
    fn a_read_replica_is_kept_and_goes_with_its_node() {
        let path =
            std::env::temp_dir().join(format!("fennec-dir-rr-{}.fennec", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let mut d = Directory::open(&path).unwrap();
            for (n, region) in [("e1", "eu"), ("u1", "us"), ("a1", "ap")] {
                let mut nd = node(n);
                nd.region = region.into();
                d.set_node(n, nd).unwrap();
            }
            d.place("acme", "e1", State::Active).unwrap();
            d.place("beta", "e1", State::Active).unwrap();
            d.set_reader("acme", "u1", "http://e1", Some("aaaaaaaa"), true)
                .unwrap();
            d.set_reader("acme", "a1", "http://e1", None, true).unwrap();
            d.set_reader("beta", "u1", "http://e1", None, true).unwrap();
            d.set_reader("acme", "u1", "http://e2", Some("aaaaaaaa"), true)
                .unwrap();
            assert!(d.holds("u1") && d.holds("a1"));
        }
        let mut d = Directory::open(&path).unwrap();
        assert_eq!(
            d.reader_in("acme", "us"),
            Some(&Reader {
                node: "u1".into(),
                follows: "http://e2".into(),
                lineage: Some("aaaaaaaa".into()),
                marked: true,
            })
        );
        assert_eq!(d.readers("acme").len(), 2);
        assert_eq!(d.reader_in("acme", "eu"), None);
        assert_eq!(d.readers_by_node()["u1"], 2);
        // A tenant forgotten keeps them -- the router takes them off with
        // their files -- and a node holding one is not removed until it is
        // taken off, or a copy would follow on unrecorded.
        d.remove_tenant("beta").unwrap();
        assert_eq!(d.readers("beta").len(), 1);
        d.remove_reader("beta", "u1").unwrap();
        assert!(d.readers("beta").is_empty());
        let refused = d.remove_node("a1").unwrap_err().to_string();
        assert!(refused.contains("read replica of `acme`"), "{refused}");
        assert!(d.node("a1").is_some());
        d.remove_reader("acme", "a1").unwrap();
        d.remove_node("a1").unwrap();
        assert_eq!(d.reader_in("acme", "ap"), None);
        d.remove_reader("acme", "u1").unwrap();
        assert!(!d.holds("u1"));
        let d = Directory::open(&path).unwrap();
        assert!(d.all_readers().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_node_holding_tenants_is_not_removed() {
        let mut d = Directory::in_memory();
        d.set_node("n1", node("a")).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        assert!(d.remove_node("n1").is_err());
        d.remove_tenant("acme").unwrap();
        d.remove_node("n1").unwrap();
        assert!(d.nodes().is_empty());
    }

    /// A standby router's comparison holds every collection its directory
    /// holds -- the digest walks a file's by name, one made on demand
    /// (`hook_sets`) too -- and the design file, saying what that is for a
    /// router (`docs/design/replication.md`, *A router's directory*), names
    /// each: a collection the directory gains is named there with it.
    #[test]
    fn the_design_names_every_collection_a_directory_compares() {
        const DESIGN: &str = include_str!("../../../docs/design/replication.md");
        let said = DESIGN
            .split_once("What it holds for a router is its file")
            .and_then(|(_, rest)| rest.split("\n\n").next())
            .expect("replication.md says what a router's comparison holds");
        let mut d = Directory::in_memory();
        let set = HookSet {
            names: vec!["paid".into()],
            version: "0123456789abcdef".into(),
            behind: Vec::new(),
        };
        d.set_hook_set("acme", Some(&set)).unwrap();
        let db = read(&d.db);
        let compared: Vec<String> = db.digest().unwrap().into_iter().map(|(n, _)| n).collect();
        assert_eq!(compared, db.collection_names());
        assert!(compared.iter().any(|n| n == "hook_sets"), "{compared:?}");
        for name in &compared {
            assert!(
                said.contains(&format!("`{name}`")),
                "replication.md leaves `{name}` out of what a router's comparison holds"
            );
        }
    }

    /// Refuses, as a failing disk would, every write to collection `.0`
    /// -- a row put or one deleted -- while `.1` holds.
    struct Refuse(&'static str, Arc<std::sync::atomic::AtomicBool>);

    impl Refuse {
        fn refusing(&self, coll: &str) -> Result<()> {
            match coll == self.0 && self.1.load(std::sync::atomic::Ordering::SeqCst) {
                true => Err(Error::Io("the directory's disk is gone".into())),
                false => Ok(()),
            }
        }
    }

    impl Hook for Refuse {
        fn name(&self) -> &str {
            "refuse"
        }
        fn rewrites(&self) -> bool {
            false
        }
        fn before_write(&self, schema: &Schema, _: WriteOp, _: &mut Document) -> Result<()> {
            self.refusing(&schema.name)
        }
        fn after_write(&self, coll: &str, op: WriteOp, _: &Document) -> Result<()> {
            match op {
                WriteOp::Delete => self.refusing(coll),
                _ => Ok(()),
            }
        }
    }

    impl Plugin for Refuse {
        fn name(&self) -> &str {
            "refuse"
        }
        fn init(&self, reg: &mut Registry) -> Result<()> {
            reg.register_hook(Arc::new(Refuse(self.0, Arc::clone(&self.1))));
            Ok(())
        }
    }

    /// `coll`'s write of `tenant` refused, on `d`, until the switch
    /// returned is turned off.
    fn refuse(d: &Directory, coll: &'static str) -> Arc<std::sync::atomic::AtomicBool> {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let plugin = Refuse(coll, Arc::clone(&on));
        d.db().write().unwrap().install_plugin(&plugin).unwrap();
        on
    }

    /// The rows of `tenant` in each collection a placement writes beside
    /// it: its file's identity, its placement, lineage, quota, hook set
    /// and replica.
    fn rows_of(d: &Directory, tenant: &str) -> Vec<usize> {
        let g = read(&d.db);
        [
            ("files", "tenant"),
            ("tenants", "name"),
            ("lineages", "tenant"),
            ("quotas", "tenant"),
            ("hook_sets", "tenant"),
            ("replicas", "tenant"),
        ]
        .iter()
        .map(|(coll, key)| {
            let sql = format!("get {coll} where {key} = '{tenant}'");
            rows(&g, coll, &sql).unwrap().len()
        })
        .collect()
    }

    fn a_set() -> HookSet {
        HookSet {
            names: vec!["stripe".into()],
            version: "00000000000000a1".into(),
            behind: Vec::new(),
        }
    }

    /// A tenant is forgotten in one block: the placement, its file's
    /// identity, lineage, quota, hook set and replica go together or none
    /// does -- a refusal of the last leaves every row, and the maps read
    /// again from the file say what they said. Each synced apart, a crash
    /// after the placement left the quota, hook set and replica under the
    /// name, for a tenant made again there to inherit.
    #[test]
    fn a_tenant_is_forgotten_whole_or_not_at_all() {
        let mut d = Directory::in_memory();
        d.set_node("n1", node("n1")).unwrap();
        d.set_node("n2", node("n2")).unwrap();
        let set = a_set();
        let beside = Beside {
            instance: Some(Some(0xa1)),
            lineage: Some(Some("aaaaaaaa")),
            quota: Some(Some(r#"{"rows":5}"#)),
            hooks: Some(Some(&set)),
            ..Beside::default()
        };
        d.place_with("acme", "n1", State::Active, beside).unwrap();
        d.set_replica("acme", Some("n2")).unwrap();
        assert_eq!(rows_of(&d, "acme"), [1; 6]);

        let refusing = refuse(&d, "replicas");
        let refused = d.remove_tenant("acme");
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        assert_eq!(
            rows_of(&d, "acme"),
            [1; 6],
            "a refused removal left every row"
        );
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n1"));
            assert_eq!(d.quota("acme"), Some(r#"{"rows":5}"#));
            assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
            assert_eq!(d.replica("acme"), Some("n2"));
            assert_eq!(d.hook_set("acme"), Some(a_set()));
            assert_eq!(d.placed_instance("acme", "n1"), Some(0xa1));
        }

        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.remove_tenant("acme").unwrap();
        assert_eq!(rows_of(&d, "acme"), [0; 6]);
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert!(!d.exists("acme"));
            assert_eq!(d.quota("acme"), None);
            assert_eq!(d.lineage("acme"), None);
            assert_eq!(d.replica("acme"), None);
            assert_eq!(d.hook_set("acme"), None);
        }
    }

    /// A placement and what goes beside it are one block: a refusal of the
    /// hook set, its last statement, leaves the tenant where it was --
    /// placement, file's identity, lineage and quota -- and the maps as
    /// they were; `hook_sets`, made on demand, is made for the first set a
    /// placement writes. Each synced apart, a move's flip landed and its
    /// set went unrecorded, or a move across regions flipped with its
    /// lineage refused, answered 500 for a move that had happened.
    #[test]
    fn a_placement_lands_with_what_goes_beside_it_or_not_at_all() {
        let mut d = Directory::in_memory();
        for n in ["n1", "n2", "n3"] {
            d.set_node(n, node(n)).unwrap();
        }
        let made = Beside {
            instance: Some(Some(0xa1)),
            lineage: Some(Some("aaaaaaaa")),
            ..Beside::default()
        };
        d.place_with("acme", "n1", State::Active, made).unwrap();
        d.set_replica("acme", Some("n3")).unwrap();
        assert!(read(&d.db).collection("hook_sets").is_err());
        assert_eq!(rows_of(&d, "acme"), [1, 1, 1, 0, 0, 1]);

        let set = a_set();
        let moved = Beside {
            instance: Some(Some(0xb2)),
            lineage: Some(Some("bbbbbbbb")),
            quota: Some(Some(r#"{"rows":5}"#)),
            hooks: Some(Some(&set)),
            no_replica: true,
            ..Beside::default()
        };
        let refusing = refuse(&d, "hook_sets");
        let refused = d.place_with("acme", "n2", State::Active, moved);
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n1"));
            assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
            assert_eq!(d.quota("acme"), None);
            assert_eq!(d.replica("acme"), Some("n3"));
            assert_eq!(d.hook_set("acme"), None);
            assert_eq!(d.placed_instance("acme", "n2"), None);
        }

        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.place_with("acme", "n2", State::Active, moved).unwrap();
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n2"));
            assert_eq!(d.lineage("acme").as_deref(), Some("bbbbbbbb"));
            assert_eq!(d.quota("acme"), Some(r#"{"rows":5}"#));
            assert_eq!(d.replica("acme"), None);
            assert_eq!(d.hook_set("acme"), Some(a_set()));
            assert_eq!(d.placed_instance("acme", "n2"), Some(0xb2));
        }

        // Home in another region: every record here dropped beside it.
        let left = Beside {
            lineage: Some(None),
            quota: Some(None),
            hooks: Some(None),
            no_replica: true,
            ..Beside::default()
        };
        d.place_with("acme", &format!("{HOME}us"), State::Active, left)
            .unwrap();
        assert_eq!(d.home("acme"), Some("us"));
        assert_eq!(rows_of(&d, "acme")[1..], [1, 0, 0, 0, 0]);
    }

    /// A copy is named by the file it was made to follow, for as long as its
    /// tenant is served from that file: an old primary's is no copy, nor is
    /// one from before a failover, whose new primary may lack what it holds.
    /// A directory from before `follows` is given it by the first copy
    /// recorded, and a copy recorded there before it is told from nothing.
    #[test]
    fn a_copy_is_named_while_its_tenant_is_served_from_the_file_it_follows() {
        let mut d = Directory::in_memory();
        for sql in [
            "drop collection files",
            "create collection files (key text @hash, tenant text, node text, instance text)",
            "put files {key: 'acme/n4', tenant: 'acme', node: 'n4', instance: '00000000000000d4'}",
        ] {
            let stmt = fennec_ql::parse_one(sql).unwrap();
            write(&d.db).execute(&stmt).unwrap();
        }
        let made = Beside {
            instance: Some(Some(0xa1)),
            ..Beside::default()
        };
        d.place_with("acme", "n1", State::Active, made).unwrap();
        assert_eq!(d.copy_following("acme", "n4", "n1"), None);
        d.note_placed("acme", "n2", Some(0xb2), Some(0xa1)).unwrap();
        d.note_placed("acme", "n3", Some(0xc3), Some(0xa1)).unwrap();
        d.note_placed("beta", "n2", Some(0xe5), None).unwrap();
        assert_eq!(d.copy_following("acme", "n2", "n1"), Some((0xb2, 0xa1)));
        assert_eq!(d.copy_following("acme", "n4", "n1"), None);
        assert_eq!(d.copy_following("acme", "n1", "n1"), None);
        assert_eq!(d.copy_following("beta", "n2", "n1"), None);

        let promoted = Promoted {
            instance: Some(Some(0xc4)),
            ..Promoted::default()
        };
        d.place_promoted("acme", "n3", Some("n1"), promoted)
            .unwrap();
        for node in ["n1", "n2", "n3"] {
            assert_eq!(d.copy_following("acme", node, "n3"), None, "{node}");
        }
        // A file its node named none of is a file there all the same, until
        // the node says there is none.
        d.note_placed("acme", "n2", None, None).unwrap();
        assert_eq!(d.placed_file("acme", "n2"), Some(None));
        d.forget_placed("acme", "n2").unwrap();
        assert_eq!(d.placed_file("acme", "n2"), None);
        let at = read(&d.db).change_seq();
        d.forget_placed("acme", "n2").unwrap();
        assert_eq!(read(&d.db).change_seq(), at);
        d.remove_tenant("acme").unwrap();
        assert_eq!(d.placed_file("acme", "n3"), None);
    }

    /// A promotion lands whole: its placement, the identity it minted, the
    /// lineage its node says the promoted file is of and the history it
    /// forked, one block -- a refused placement leaves the tenant on the
    /// node it was promoted off, of the lineage it had. Another lineage
    /// synced before the placement, as a promotion by force wrote it, a
    /// crash between the two left the lineage naming the promoted file and
    /// the placement the node it was promoted off.
    #[test]
    fn a_promotion_lands_with_its_lineage_or_not_at_all() {
        let mut d = Directory::in_memory();
        for n in ["n1", "n2"] {
            d.set_node(n, node(n)).unwrap();
        }
        let made = Beside {
            instance: Some(Some(0xa1)),
            lineage: Some(Some("aaaaaaaa")),
            ..Beside::default()
        };
        d.place_with("acme", "n1", State::Active, made).unwrap();
        let promoted = Promoted {
            instance: Some(Some(0xb2)),
            lineage: Some("bbbbbbbb"),
            history: Some("bbbbbbbb000000ff"),
        };
        let refusing = refuse(&d, "tenants");
        let refused = d.place_promoted("acme", "n2", Some("n1"), promoted);
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n1"));
            assert_eq!(d.lineage("acme").as_deref(), Some("aaaaaaaa"));
            assert!(d.former_lineages("acme").is_empty());
            assert_eq!(d.history("acme"), None);
            assert_eq!(d.placed_instance("acme", "n2"), None);
        }

        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.place_promoted("acme", "n2", Some("n1"), promoted)
            .unwrap();
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n2"));
            assert_eq!(d.lineage("acme").as_deref(), Some("bbbbbbbb"));
            assert_eq!(d.former_lineages("acme"), ["aaaaaaaa"]);
            assert_eq!(d.history("acme").as_deref(), Some("bbbbbbbb000000ff"));
            assert_eq!(d.placed_instance("acme", "n2"), Some(0xb2));
        }
        // The same lineage said again: no record of it written, the history
        // the promotion forked set on it.
        let again = Promoted {
            lineage: Some("bbbbbbbb"),
            history: Some("bbbbbbbb000000fe"),
            ..Promoted::default()
        };
        d.place_promoted("acme", "n1", Some("n2"), again).unwrap();
        for d in [&d, &Directory::load(Arc::clone(d.db())).unwrap()] {
            assert_eq!(d.former_lineages("acme"), ["aaaaaaaa"]);
            assert_eq!(d.history("acme").as_deref(), Some("bbbbbbbb000000fe"));
        }
    }

    /// A move inside the directory is named beside its placement by what
    /// undoes it -- its id, its target, whether the directory is on the
    /// history it was begun on -- read again after a restart, and by every
    /// other placement no longer: a move across regions, whose source is
    /// not this router's to thaw, among them. A row from before the field
    /// names none, and the field is added where it is first written.
    #[test]
    fn a_move_inside_the_directory_is_named_by_what_undoes_it() {
        let mut d = Directory::in_memory();
        d.place("acme", "n1", State::Active).unwrap();
        assert_eq!(d.own_move("acme"), None);
        d.place_moving("acme", "n1", 0xa1, Some("a node")).unwrap();
        let begun = OwnMove {
            tenant: "acme".into(),
            from: "n1".into(),
            id: 0xa1,
            to: Some("a node".into()),
            ours: true,
        };
        assert_eq!(d.own_move("acme"), Some(begun.clone()));
        assert_eq!(d.placement("acme").unwrap().state, State::Moving);
        let again = Directory::load(Arc::clone(&d.db)).unwrap();
        assert_eq!(again.own_moves(), std::slice::from_ref(&begun));
        // A router promoted over it is on a history of its own.
        write(&d.db).fork(7).unwrap();
        assert!(!d.own_move("acme").unwrap().ours);
        d.place_moving("acme", "n1", 0xa1, None).unwrap();
        let undone = OwnMove { to: None, ..begun };
        assert_eq!(d.own_move("acme"), Some(undone));
        // An export's mark, another move's.
        d.place("acme", "n1", State::Moving).unwrap();
        assert_eq!(d.own_move("acme"), None);
        assert!(d.own_moves().is_empty());

        // The same file opened after a kill, which forks it: not a router
        // promoted, whose fork is another.
        let dir = std::env::temp_dir().join(format!("fennec-own-move-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let db = fennec_core::fs::open(path("shard.fennec")).unwrap();
        let mut d = Directory::load(Arc::new(RwLock::new(db))).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        d.place_moving("acme", "n1", 0xa1, Some("n2")).unwrap();
        std::fs::copy(path("shard.fennec"), path("killed.fennec")).unwrap();
        let db = fennec_core::fs::open(path("killed.fennec")).unwrap();
        assert!(db.forked_on_open().is_some());
        let killed = Directory::load(Arc::new(RwLock::new(db))).unwrap();
        assert!(killed.own_move("acme").unwrap().ours);
        write(&killed.db).fork(8).unwrap();
        assert!(!killed.own_move("acme").unwrap().ours);
        drop((d, killed));
        let _ = std::fs::remove_dir_all(&dir);

        // A directory from before the fields, followed until now.
        let mut old = Database::new();
        for sql in [
            "create collection tenants (name text @hash, node text @hash, state text)",
            "put tenants {name: 'acme', node: 'n1', state: 'moving'}",
        ] {
            old.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        }
        let lineage = old.history().lineage.clone();
        old.follow(lineage).unwrap();
        let mut d = Directory::load(Arc::new(RwLock::new(old))).unwrap();
        assert_eq!(d.own_move("acme"), None);
        write(&d.db).fork(9).unwrap();
        d.place_moving("acme", "n1", 0xb2, Some("n2")).unwrap();
        assert_eq!(
            d.own_move("acme").map(|m| (m.id, m.ours)),
            Some((0xb2, true))
        );
        assert_eq!(d.failed_from("acme"), None);
    }

    /// A move's flip notes the source it leaves as a file left there, in
    /// its block, and a release forgets the tenant with that note: a
    /// refusal of either leaves no note and the tenant where it was. Noted
    /// after the source's `DELETE` failed, a router stopped between the
    /// flip and the `DELETE` left the frozen source unnoted on its node.
    #[test]
    fn a_flip_and_a_release_note_the_source_they_leave_in_their_block() {
        let mut d = Directory::in_memory();
        for n in ["n1", "n2"] {
            d.set_node(n, node(n)).unwrap();
        }
        d.place("acme", "n1", State::Moving).unwrap();
        let ids = [0xa1];
        let source = Left {
            node: "n1",
            why: "a move's frozen source",
            instances: &ids,
        };
        let flip = Beside {
            instance: Some(Some(0xb2)),
            left: Some(source),
            ..Beside::default()
        };
        let refusing = refuse(&d, "tenants");
        let refused = d.place_with("acme", "n2", State::Active, flip);
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        assert_eq!(d.leftovers().unwrap(), []);
        assert_eq!(d.placement("acme").map(|p| p.node.as_str()), Some("n1"));

        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.place_with("acme", "n2", State::Active, flip).unwrap();
        let noted = d.leftover("acme", "n1").unwrap().unwrap();
        assert_eq!(
            (noted.why.as_str(), noted.instances),
            ("a move's frozen source", vec![0xa1])
        );
        assert!(d.forget_leftover("acme", "n1", Some(noted.noted)).unwrap());

        refusing.store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = d.remove_tenant_with(
            "acme",
            &[Left {
                node: "n2",
                ..source
            }],
        );
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        assert_eq!(d.leftovers().unwrap(), []);
        assert!(d.exists("acme"));
        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.remove_tenant_with(
            "acme",
            &[Left {
                node: "n2",
                ..source
            }],
        )
        .unwrap();
        assert!(!d.exists("acme"));
        assert_eq!(d.leftover("acme", "n2").unwrap().unwrap().instances, [0xa1]);
    }

    /// A move across regions is noted before it begins, landed once its
    /// image is on its node, and dropped in its flip's block: a flip
    /// refused keeps it for a router to finish, and a directory reopened
    /// reads it as written.
    #[test]
    fn a_move_across_regions_is_noted_until_its_flip_lands() {
        let mut d = Directory::in_memory();
        d.set_node("n1", node("n1")).unwrap();
        assert_eq!(d.move_of("acme"), None);
        assert!(d.forget_move("acme").is_ok());
        let m = Move {
            tenant: "acme".into(),
            source: "us".into(),
            region: "eu".into(),
            node: Some("n1".into()),
            landed: None,
        };
        d.note_move(&m).unwrap();
        assert_eq!(d.move_of("acme"), Some(m.clone()));
        let landed = Landed {
            lineage: Some("aaaaaaaa".into()),
            quota: None,
            hooks: Some(a_set()),
        };
        d.move_landed("acme", &landed).unwrap();
        let reopened = Directory::load(Arc::clone(d.db())).unwrap();
        let want = Move {
            landed: Some(landed),
            ..m.clone()
        };
        assert_eq!(reopened.moves(), std::slice::from_ref(&want));
        // Unlanded as it is undone, and landed again by the next try.
        d.move_unlanded("acme").unwrap();
        assert_eq!(d.move_of("acme"), Some(m.clone()));
        d.move_landed("acme", &want.landed.clone().unwrap())
            .unwrap();
        assert_eq!(d.move_of("acme"), Some(want.clone()));

        let flip = Beside {
            moved: true,
            ..Beside::default()
        };
        let refusing = refuse(&d, "tenants");
        let refused = d.place_with("acme", "n1", State::Active, flip);
        assert!(matches!(refused, Err(Error::Io(_))), "{refused:?}");
        assert_eq!(d.move_of("acme"), Some(want));
        refusing.store(false, std::sync::atomic::Ordering::SeqCst);
        d.place_with("acme", "n1", State::Active, flip).unwrap();
        assert_eq!(d.moves(), []);
    }
}
