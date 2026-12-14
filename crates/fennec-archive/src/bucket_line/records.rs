//! The records of a line in a bucket: plain `key value` lines, a kilobyte
//! at most, each key known and said once, each number held to its range
//! (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! A record is a bucket's bytes, read by this strict parser alone: a line
//! is `key value\n`, the value printable ASCII; a number is decimal digits
//! with no sign and no leading zero, read as written or refused naming its
//! key, never clamped; an id is 32 lowercase hex digits, a history 16. A
//! `.start` and an `.end` steer a restore, and are sealed where the line is
//! (`Line::open_record`); the others say who holds what, and are plain.
//!
//! A node's root (`bucket_line::root`) adds three: a tenant's line record
//! ([`TenantLine`], `.node/lines/<t>.<n>`), a presence note ([`Note`],
//! `presence-<n>.g<g>` in a tenant's line) and the manifest of a clean
//! stop ([`Ends`], `.node/ends/<g>`), a line a tenant and so held to a
//! bound of its own ([`ENDS_MOST`]) rather than a record's kilobyte.

#![deny(clippy::arithmetic_side_effects)]

use super::names::{NUMBER_MOST, TIME_MOST};

/// The most bytes a record holds.
pub const RECORD_MOST: usize = 1024;
/// The longest a host's label or a version may be.
pub const LABEL_MOST: usize = 64;
/// The longest lease a claim may say: an hour.
pub const LEASE_MS_MOST: u64 = 3_600_000;

/// An id: a holder's, a line's.
pub type Id = [u8; 16];

/// `fennec-line`: the line's id, made by its first writer, when, and
/// whether its objects are sealed -- and what kind of line it is, which
/// every writer holds it to before it writes (`Line::open_or_make`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRecord {
    pub archive: Id,
    pub created: u64,
    pub sealed: bool,
    pub kind: LineKind,
}

/// What a line is: one database's (no `kind` line, as every line before
/// the root), a node's root (`kind node`), or one tenant's line under a
/// root (`kind tenant`, `tenant <t>`, `node <the root's id>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineKind {
    Database,
    Node,
    Tenant { tenant: String, node: Id },
}

/// Who claims a generation: a server, or `fennec archive`'s archiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Server,
    Archiver,
}

/// `gen/<g>.claim`: a generation's claim, slot 0 of its lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub holder: Id,
    pub kind: Kind,
    pub host: String,
    pub lease_ms: u64,
    pub version: String,
}

/// `lease/<g>/<…>`: a renewal slot -- the holder's, or a candidate's that
/// took it to end the generation, for the one after (`taken_for`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub holder: Id,
    pub taken_for: Option<u64>,
}

/// `gen/<g>.want`: a starting server asks the holder to hand over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub by: Id,
}

/// `gen/<g>.start`: where a generation's writes begin -- the line's end
/// as its claim read it -- the latest time a write through it is archived
/// at, the history the generation is on, and the generation at the head
/// of the line's chain in that same read, whose range it ends (`after`, 0
/// where none began the line): a reader follows the chain down from the
/// newest `.start` (`read::View::range`), so one that lands late, after a
/// later generation read past it, is off the chain and cuts no range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub change: u64,
    pub time: u64,
    pub history: u64,
    pub after: u64,
}

/// `gen/<g>.end`: where a generation stopped, on a handover or a shutdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub change: u64,
    pub time: u64,
}

const LINE_HEAD: &str = "fennec line 1";
const ENDS_HEAD: &str = "fennec ends 1";

/// The most bytes a manifest holds: a line a tenant, about a hundred
/// bytes each with a short lineage, 100 KB at 1 001 tenants.
pub const ENDS_MOST: usize = 16 << 20;
/// The most bytes of a history's encoding a manifest's line carries.
pub const LINEAGE_MOST: usize = 4096;
/// The most a line's number under a root may be: six digits.
pub const LINE_MOST: u64 = 999_999;

/// `.node/lines/<t>.<n>`: tenant `t`'s `n`-th line under a root, recorded
/// once before the line's own `fennec-line`: when it was made, by which
/// generation of the root, on which history it began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantLine {
    pub tenant: String,
    pub made: u64,
    pub gen: u64,
    pub history: u64,
}

/// `presence-<n>.g<g>` in a tenant's line: the node's word, `gone <ms>` or
/// `back <ms>`, by its clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub gone: bool,
    pub at: u64,
}

/// What a tenant's line's last note standing says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    None,
    Gone,
    Back,
}

/// One line of a manifest: where a tenant's followed line stood as its
/// generation stopped -- its number, its end and time, its history whole,
/// whether it holds an image, the generation its chain ends with, its last
/// note's number and word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub tenant: String,
    pub n: u64,
    pub end: u64,
    pub time: u64,
    pub image: bool,
    pub head: u64,
    pub note: u64,
    pub word: Word,
    /// `History::encode`'s bytes.
    pub history: Vec<u8>,
}

/// `.node/ends/<g>`: every followed line's place as generation `g`
/// stopped cleanly, put after every put of it returned and before the
/// root's `.end`: the next holder's takeover reads it, one GET, rather
/// than every line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ends {
    pub lines: Vec<Ended>,
}

fn hex16(id: &Id) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// `n` as a record says it: decimal digits, no sign, no leading zero.
fn decimal(key: &str, v: &str, most: u64) -> Result<u64, String> {
    let digits = !v.is_empty() && v.len() <= 20 && v.bytes().all(|b| b.is_ascii_digit());
    if !digits || (v.len() > 1 && v.starts_with('0')) {
        return Err(format!("`{key}` is not a number"));
    }
    match v.parse::<u64>() {
        Ok(n) if n <= most => Ok(n),
        _ => Err(format!("`{key}` is past {most}")),
    }
}

fn id(key: &str, v: &str) -> Result<Id, String> {
    let mut out = [0u8; 16];
    if v.len() != 32 {
        return Err(format!("`{key}` is not an id"));
    }
    for (k, pair) in v.as_bytes().chunks(2).enumerate() {
        let hi = nibble(pair[0]).ok_or_else(|| format!("`{key}` is not an id"))?;
        let lo = nibble(pair[1]).ok_or_else(|| format!("`{key}` is not an id"))?;
        out[k] = hi << 4 | lo;
    }
    Ok(out)
}

fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => b.checked_sub(b'0'),
        b'a'..=b'f' => b.checked_sub(b'a' - 10),
        _ => None,
    }
}

fn history(key: &str, v: &str) -> Result<u64, String> {
    if v.len() != 16 || !v.bytes().all(|b| nibble(b).is_some()) {
        return Err(format!("`{key}` is not a history"));
    }
    u64::from_str_radix(v, 16).map_err(|_| format!("`{key}` is not a history"))
}

fn label(key: &str, v: &str) -> Result<String, String> {
    let ok = !v.is_empty()
        && v.len() <= LABEL_MOST
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+:".contains(&b));
    match ok {
        true => Ok(v.to_string()),
        false => Err(format!("`{key}` is not a label")),
    }
}

/// The values of `keys` in `bytes`, each `Some` where its line is there:
/// the record's lines read strictly -- `key value\n` each, after `head`
/// where one is asked for -- a key not among `keys`, or said twice,
/// refused.
/// One body for every record's keys, not one a count of them: the
/// generic made six copies of it, 6 KB of a server that links the line.
fn fields<'a, const N: usize>(
    bytes: &'a [u8],
    head: Option<&str>,
    keys: [&str; N],
) -> Result<[Option<&'a str>; N], String> {
    let mut out = [None; N];
    fields_into(bytes, head, &keys, &mut out)?;
    Ok(out)
}

fn fields_into<'a>(
    bytes: &'a [u8],
    head: Option<&str>,
    keys: &[&str],
    out: &mut [Option<&'a str>],
) -> Result<(), String> {
    if bytes.len() > RECORD_MOST {
        return Err(format!("past {RECORD_MOST} bytes"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_string())?;
    if !text
        .bytes()
        .all(|b| b == b'\n' || (b' '..=b'~').contains(&b))
    {
        return Err("a byte that is not printable".into());
    }
    let body = text
        .strip_suffix('\n')
        .ok_or_else(|| "its last line does not end".to_string())?;
    let mut lines = body.split('\n');
    if let Some(head) = head {
        if lines.next() != Some(head) {
            return Err(format!("its first line is not `{head}`"));
        }
    }
    for line in lines {
        let (k, v) = line
            .split_once(' ')
            .ok_or_else(|| "a line with no value".to_string())?;
        let at = keys
            .iter()
            .position(|&key| key == k)
            .ok_or_else(|| format!("an unknown key `{}`", k.escape_debug()))?;
        if v.is_empty() || v.starts_with(' ') || v.ends_with(' ') {
            return Err(format!("`{k}` has no value"));
        }
        if out[at].replace(v).is_some() {
            return Err(format!("`{k}` said twice"));
        }
    }
    Ok(())
}

fn needs<'a>(key: &str, v: Option<&'a str>) -> Result<&'a str, String> {
    v.ok_or_else(|| format!("no `{key}`"))
}

/// A tenant's name as a record or a key under a root says it: shaped as a
/// node holds one, never a Windows device's.
pub fn tenant_name(key: &str, v: &str) -> Result<String, String> {
    match fennec_http::tenants::shaped(v) && !fennec_http::tenants::a_device(v) {
        true => Ok(v.to_string()),
        false => Err(format!("`{key}` is not a tenant's name")),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(key: &str, v: &str, most: usize) -> Result<Vec<u8>, String> {
    if !v.len().is_multiple_of(2) || v.len() / 2 > most {
        return Err(format!("`{key}` is not a history's bytes"));
    }
    v.as_bytes()
        .chunks(2)
        .map(|p| match (nibble(p[0]), nibble(p[1])) {
            (Some(hi), Some(lo)) => Ok(hi << 4 | lo),
            _ => Err(format!("`{key}` is not a history's bytes")),
        })
        .collect()
}

impl LineRecord {
    pub fn encode(&self) -> Vec<u8> {
        let mut s = format!(
            "{LINE_HEAD}\narchive {}\ncreated {}\nsealed {}\n",
            hex16(&self.archive),
            self.created,
            if self.sealed { "yes" } else { "no" }
        );
        match &self.kind {
            LineKind::Database => {}
            LineKind::Node => s.push_str("kind node\n"),
            LineKind::Tenant { tenant, node } => s.push_str(&format!(
                "kind tenant\ntenant {tenant}\nnode {}\n",
                hex16(node)
            )),
        }
        s.into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<LineRecord, String> {
        let [a, c, s, k, t, n] = fields(
            bytes,
            Some(LINE_HEAD),
            ["archive", "created", "sealed", "kind", "tenant", "node"],
        )?;
        let kind = match (k, t, n) {
            (None, None, None) => LineKind::Database,
            (Some("node"), None, None) => LineKind::Node,
            (Some("tenant"), Some(t), Some(n)) => LineKind::Tenant {
                tenant: tenant_name("tenant", t)?,
                node: id("node", n)?,
            },
            (Some("tenant"), _, _) => {
                return Err("a tenant's line names its tenant and node".into())
            }
            (Some("node"), _, _) | (None, _, _) => {
                return Err("`tenant` and `node` belong to a tenant's line".into())
            }
            (Some(_), _, _) => return Err("`kind` is neither node nor tenant".into()),
        };
        Ok(LineRecord {
            archive: id("archive", needs("archive", a)?)?,
            created: decimal("created", needs("created", c)?, TIME_MOST)?,
            sealed: match needs("sealed", s)? {
                "yes" => true,
                "no" => false,
                _ => return Err("`sealed` is neither yes nor no".into()),
            },
            kind,
        })
    }
}

impl Claim {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "holder {}\nkind {}\nhost {}\nlease-ms {}\nversion {}\n",
            hex16(&self.holder),
            match self.kind {
                Kind::Server => "server",
                Kind::Archiver => "archiver",
            },
            self.host,
            self.lease_ms,
            self.version
        )
        .into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Claim, String> {
        let [h, k, o, l, v] = fields(
            bytes,
            None,
            ["holder", "kind", "host", "lease-ms", "version"],
        )?;
        Ok(Claim {
            holder: id("holder", needs("holder", h)?)?,
            kind: match needs("kind", k)? {
                "server" => Kind::Server,
                "archiver" => Kind::Archiver,
                _ => return Err("`kind` is neither server nor archiver".into()),
            },
            host: label("host", needs("host", o)?)?,
            lease_ms: decimal("lease-ms", needs("lease-ms", l)?, LEASE_MS_MOST).and_then(|n| {
                match n {
                    0 => Err("`lease-ms` is 0".into()),
                    n => Ok(n),
                }
            })?,
            version: label("version", needs("version", v)?)?,
        })
    }
}

impl Slot {
    pub fn encode(&self) -> Vec<u8> {
        let mut s = format!("holder {}\n", hex16(&self.holder));
        if let Some(g) = self.taken_for {
            s.push_str(&format!("taken-for {g}\n"));
        }
        s.into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Slot, String> {
        let [h, t] = fields(bytes, None, ["holder", "taken-for"])?;
        Ok(Slot {
            holder: id("holder", needs("holder", h)?)?,
            taken_for: match t {
                Some(t) => match decimal("taken-for", t, NUMBER_MOST)? {
                    0 => return Err("`taken-for` is 0".into()),
                    g => Some(g),
                },
                None => None,
            },
        })
    }
}

impl Want {
    pub fn encode(&self) -> Vec<u8> {
        format!("by {}\n", hex16(&self.by)).into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Want, String> {
        let [b] = fields(bytes, None, ["by"])?;
        Ok(Want {
            by: id("by", needs("by", b)?)?,
        })
    }
}

impl Start {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "change {}\ntime {}\nhistory {:016x}\nafter {}\n",
            self.change, self.time, self.history, self.after
        )
        .into_bytes()
    }

    /// Every field required, `after` among them: a `.start` without it is
    /// damage, as every record missing a field is.
    pub fn parse(bytes: &[u8]) -> Result<Start, String> {
        let [c, t, h, a] = fields(bytes, None, ["change", "time", "history", "after"])?;
        Ok(Start {
            change: decimal("change", needs("change", c)?, u64::MAX)?,
            time: decimal("time", needs("time", t)?, TIME_MOST)?,
            history: history("history", needs("history", h)?)?,
            after: decimal("after", needs("after", a)?, NUMBER_MOST)?,
        })
    }
}

impl End {
    pub fn encode(&self) -> Vec<u8> {
        format!("change {}\ntime {}\n", self.change, self.time).into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<End, String> {
        let [c, t] = fields(bytes, None, ["change", "time"])?;
        Ok(End {
            change: decimal("change", needs("change", c)?, u64::MAX)?,
            time: decimal("time", needs("time", t)?, TIME_MOST)?,
        })
    }
}

impl TenantLine {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "tenant {}\nmade {}\ngen {}\nhistory {:016x}\n",
            self.tenant, self.made, self.gen, self.history
        )
        .into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<TenantLine, String> {
        let [t, m, g, h] = fields(bytes, None, ["tenant", "made", "gen", "history"])?;
        Ok(TenantLine {
            tenant: tenant_name("tenant", needs("tenant", t)?)?,
            made: decimal("made", needs("made", m)?, TIME_MOST)?,
            gen: match decimal("gen", needs("gen", g)?, NUMBER_MOST)? {
                0 => return Err("`gen` is 0".into()),
                g => g,
            },
            history: history("history", needs("history", h)?)?,
        })
    }
}

impl Note {
    pub fn encode(&self) -> Vec<u8> {
        let word = if self.gone { "gone" } else { "back" };
        format!("{word} {}\n", self.at).into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Note, String> {
        let [g, b] = fields(bytes, None, ["gone", "back"])?;
        match (g, b) {
            (Some(at), None) => Ok(Note {
                gone: true,
                at: decimal("gone", at, TIME_MOST)?,
            }),
            (None, Some(at)) => Ok(Note {
                gone: false,
                at: decimal("back", at, TIME_MOST)?,
            }),
            _ => Err("a note says gone or back, one of them".into()),
        }
    }
}

impl Word {
    fn name(self) -> &'static str {
        match self {
            Word::None => "none",
            Word::Gone => "gone",
            Word::Back => "back",
        }
    }
}

impl Ends {
    /// A line a tenant, its fields in a fixed order after the head:
    /// `<tenant> <n> <end> <time> <image> <head> <note> <word> <history>`.
    pub fn encode(&self) -> Vec<u8> {
        let mut s = format!("{ENDS_HEAD}\n");
        for e in &self.lines {
            s.push_str(&format!(
                "{} {} {} {} {} {} {} {} {}\n",
                e.tenant,
                e.n,
                e.end,
                e.time,
                u8::from(e.image),
                e.head,
                e.note,
                e.word.name(),
                hex(&e.history)
            ));
        }
        s.into_bytes()
    }

    /// Read strictly: the head, then a line a tenant, the tenants in
    /// ascending order -- none said twice -- each field in its range, a
    /// line's number from 1, a note's word `none` exactly where its number
    /// is 0, the history's bytes a history.
    pub fn parse(bytes: &[u8]) -> Result<Ends, String> {
        if bytes.len() > ENDS_MOST {
            return Err(format!("past {ENDS_MOST} bytes"));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_string())?;
        if !text
            .bytes()
            .all(|b| b == b'\n' || (b' '..=b'~').contains(&b))
        {
            return Err("a byte that is not printable".into());
        }
        let body = text
            .strip_suffix('\n')
            .ok_or_else(|| "its last line does not end".to_string())?;
        let mut rows = body.split('\n');
        if rows.next() != Some(ENDS_HEAD) {
            return Err(format!("its first line is not `{ENDS_HEAD}`"));
        }
        let mut lines: Vec<Ended> = Vec::new();
        for row in rows {
            let f: Vec<&str> = row.split(' ').collect();
            let [t, n, end, time, image, head, note, word, h] = f[..] else {
                return Err("a line of the manifest is not nine fields".into());
            };
            let tenant = tenant_name("tenant", t)?;
            if lines.last().is_some_and(|l| l.tenant >= tenant) {
                return Err(format!("tenant `{tenant}` is out of order, or said twice"));
            }
            let note = decimal("note", note, NUMBER_MOST)?;
            let word = match (word, note) {
                ("none", 0) => Word::None,
                ("gone", 1..) => Word::Gone,
                ("back", 1..) => Word::Back,
                _ => {
                    return Err(format!(
                        "tenant `{tenant}`: its note's word and number disagree"
                    ))
                }
            };
            let history = unhex("history", h, LINEAGE_MOST)?;
            fennec_core::history::History::decode(&history)
                .map_err(|_| format!("tenant `{tenant}`: its history does not read"))?;
            lines.push(Ended {
                tenant,
                n: match decimal("n", n, LINE_MOST)? {
                    0 => return Err("a line's number is 0".into()),
                    n => n,
                },
                end: decimal("end", end, u64::MAX)?,
                time: decimal("time", time, TIME_MOST)?,
                image: match image {
                    "0" => false,
                    "1" => true,
                    _ => return Err("`image` is neither 0 nor 1".into()),
                },
                head: decimal("head", head, NUMBER_MOST)?,
                note,
                word,
                history,
            });
        }
        Ok(Ends { lines })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_reads_back_as_written() {
        for kind in [
            LineKind::Database,
            LineKind::Node,
            LineKind::Tenant {
                tenant: "acme-eu".into(),
                node: [0xcd; 16],
            },
        ] {
            let l = LineRecord {
                archive: [0xab; 16],
                created: 1_765_000_000_000,
                sealed: true,
                kind,
            };
            assert_eq!(LineRecord::parse(&l.encode()), Ok(l));
        }
        let c = Claim {
            holder: [1; 16],
            kind: Kind::Archiver,
            host: "web-5c9f".into(),
            lease_ms: 30_000,
            version: "0.2.0".into(),
        };
        assert_eq!(Claim::parse(&c.encode()), Ok(c));
        for taken_for in [None, Some(NUMBER_MOST)] {
            let s = Slot {
                holder: [2; 16],
                taken_for,
            };
            assert_eq!(Slot::parse(&s.encode()), Ok(s));
        }
        let w = Want { by: [3; 16] };
        assert_eq!(Want::parse(&w.encode()), Ok(w));
        let s = Start {
            change: u64::MAX,
            time: TIME_MOST,
            history: u64::MAX,
            after: NUMBER_MOST,
        };
        assert_eq!(Start::parse(&s.encode()), Ok(s));
        let e = End { change: 0, time: 0 };
        assert_eq!(End::parse(&e.encode()), Ok(e));
        let t = TenantLine {
            tenant: "a_1".into(),
            made: TIME_MOST,
            gen: NUMBER_MOST,
            history: 7,
        };
        assert_eq!(TenantLine::parse(&t.encode()), Ok(t));
        for n in [
            Note { gone: true, at: 0 },
            Note {
                gone: false,
                at: TIME_MOST,
            },
        ] {
            assert_eq!(Note::parse(&n.encode()), Ok(n));
        }
        let h = fennec_core::history::History {
            lineage: vec![(5, 0), (9, 40)],
            following: false,
        };
        let ends = Ends {
            lines: vec![
                Ended {
                    tenant: "a".into(),
                    n: 1,
                    end: u64::MAX,
                    time: TIME_MOST,
                    image: true,
                    head: NUMBER_MOST,
                    note: 0,
                    word: Word::None,
                    history: h.encode(),
                },
                Ended {
                    tenant: "acme".into(),
                    n: LINE_MOST,
                    end: 0,
                    time: 0,
                    image: false,
                    head: 0,
                    note: 3,
                    word: Word::Gone,
                    history: fennec_core::history::History::default().encode(),
                },
            ],
        };
        assert_eq!(Ends::parse(&ends.encode()), Ok(ends));
    }

    /// A tenant's line names its tenant and root; `kind` belongs to the
    /// new kinds alone, and a start without `after` is damage.
    #[test]
    fn the_roots_records_are_refused_by_what_is_wrong() {
        let head =
            "fennec line 1\narchive 01010101010101010101010101010101\ncreated 1\nsealed no\n";
        for (tail, why) in [
            ("kind tenant\n", "names its tenant"),
            ("kind tenant\ntenant acme\n", "names its tenant"),
            (
                "tenant acme\nnode 01010101010101010101010101010101\n",
                "belong to",
            ),
            ("kind node\ntenant acme\n", "belong to"),
            ("kind server\n", "neither node nor tenant"),
            (
                "kind tenant\ntenant Acme\nnode 01010101010101010101010101010101\n",
                "not a tenant's name",
            ),
            (
                "kind tenant\ntenant con\nnode 01010101010101010101010101010101\n",
                "not a tenant's name",
            ),
        ] {
            let e = LineRecord::parse(format!("{head}{tail}").as_bytes()).unwrap_err();
            assert!(e.contains(why), "{e}: {tail}");
        }
        let e = Start::parse(b"change 1\ntime 2\nhistory 0000000000000001\n").unwrap_err();
        assert!(e.contains("no `after`"), "{e}");
        assert!(
            Start::parse(b"change 1\ntime 2\nhistory 0000000000000001\nafter 10000000000\n")
                .unwrap_err()
                .contains("past")
        );
        assert!(Note::parse(b"gone 1\nback 2\n").is_err());
        assert!(Note::parse(b"\n").is_err());
        assert!(TenantLine::parse(b"tenant a\nmade 1\ngen 0\nhistory 0000000000000001\n").is_err());
        let ok = Ends::default().encode();
        assert_eq!(Ends::parse(&ok), Ok(Ends::default()));
        let h = hex(&fennec_core::history::History::default().encode());
        for (rows, why) in [
            (
                format!("b 1 0 0 0 0 0 none {h}\na 1 0 0 0 0 0 none {h}\n"),
                "out of order",
            ),
            (
                format!("a 1 0 0 0 0 0 none {h}\na 1 0 0 0 0 0 none {h}\n"),
                "out of order",
            ),
            (format!("a 0 0 0 0 0 0 none {h}\n"), "number is 0"),
            (format!("a 1 0 0 0 0 1 none {h}\n"), "disagree"),
            (format!("a 1 0 0 0 0 0 gone {h}\n"), "disagree"),
            (format!("a 1 0 0 2 0 0 none {h}\n"), "neither 0 nor 1"),
            ("a 1 0 0 0 0 0 none zz\n".to_string(), "history"),
            ("a 1 0 0 0 0 0 none 0\n".to_string(), "history"),
            (format!("a 1 0 0 0 0 0 none {h} x\n"), "nine fields"),
        ] {
            let e = Ends::parse(format!("{ENDS_HEAD}\n{rows}").as_bytes()).unwrap_err();
            assert!(e.contains(why), "{e}: {rows}");
        }
    }

    #[test]
    fn a_record_out_of_its_shape_is_refused_by_what_is_wrong() {
        let cases: &[(&[u8], &str)] = &[
            (b"change 1\ntime 2\nafter 0\n", "no `history`"),
            (
                b"change 1\ntime 2\nhistory 0000000000000001",
                "does not end",
            ),
            (
                b"change 01\ntime 2\nhistory 0000000000000001\n",
                "not a number",
            ),
            (
                b"change 18446744073709551616\ntime 2\nhistory 0000000000000001\n",
                "past",
            ),
            (
                b"change 1\ntime 10000000000000\nhistory 0000000000000001\n",
                "past",
            ),
            (
                b"change 1\nchange 1\ntime 2\nhistory 0000000000000001\n",
                "twice",
            ),
            (
                b"change 1\ntime 2\nhistory 0000000000000001\nwho x\n",
                "unknown key",
            ),
            (
                b"change -1\ntime 2\nhistory 0000000000000001\n",
                "not a number",
            ),
            (b"change  1\ntime 2\nhistory 0000000000000001\n", "no value"),
            (
                b"change 1\ntime 2\nhistory 000000000000000G\n",
                "not a history",
            ),
            (
                b"change 1\r\ntime 2\nhistory 0000000000000001\n",
                "printable",
            ),
        ];
        for (bytes, why) in cases {
            let e = Start::parse(bytes).unwrap_err();
            assert!(e.contains(why), "{e}: {}", String::from_utf8_lossy(bytes));
        }
        assert!(Slot::parse(b"holder 0101\n").is_err());
        assert!(Slot::parse(b"holder 0101010101010101010101010101010A\n").is_err());
        assert!(Slot::parse(b"holder 01010101010101010101010101010101\ntaken-for 0\n").is_err());
        assert!(Claim::parse(&vec![b'a'; RECORD_MOST + 1])
            .unwrap_err()
            .contains("past"));
        assert!(LineRecord::parse(b"fennec line 2\n").is_err());
        let mut c = Claim {
            holder: [1; 16],
            kind: Kind::Server,
            host: "a b".into(),
            lease_ms: 1,
            version: "1".into(),
        }
        .encode();
        assert!(Claim::parse(&c).is_err());
        c.clear();
        assert!(Claim::parse(&c).is_err());
    }
}
