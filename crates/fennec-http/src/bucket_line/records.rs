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
/// whether its objects are sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineRecord {
    pub archive: Id,
    pub created: u64,
    pub sealed: bool,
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
/// at, and the history the generation is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub change: u64,
    pub time: u64,
    pub history: u64,
}

/// `gen/<g>.end`: where a generation stopped, on a handover or a shutdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub change: u64,
    pub time: u64,
}

const LINE_HEAD: &str = "fennec line 1";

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

impl LineRecord {
    pub fn encode(&self) -> Vec<u8> {
        format!(
            "{LINE_HEAD}\narchive {}\ncreated {}\nsealed {}\n",
            hex16(&self.archive),
            self.created,
            if self.sealed { "yes" } else { "no" }
        )
        .into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<LineRecord, String> {
        let [a, c, s] = fields(bytes, Some(LINE_HEAD), ["archive", "created", "sealed"])?;
        Ok(LineRecord {
            archive: id("archive", needs("archive", a)?)?,
            created: decimal("created", needs("created", c)?, TIME_MOST)?,
            sealed: match needs("sealed", s)? {
                "yes" => true,
                "no" => false,
                _ => return Err("`sealed` is neither yes nor no".into()),
            },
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
            "change {}\ntime {}\nhistory {:016x}\n",
            self.change, self.time, self.history
        )
        .into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Result<Start, String> {
        let [c, t, h] = fields(bytes, None, ["change", "time", "history"])?;
        Ok(Start {
            change: decimal("change", needs("change", c)?, u64::MAX)?,
            time: decimal("time", needs("time", t)?, TIME_MOST)?,
            history: history("history", needs("history", h)?)?,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_reads_back_as_written() {
        let l = LineRecord {
            archive: [0xab; 16],
            created: 1_765_000_000_000,
            sealed: true,
        };
        assert_eq!(LineRecord::parse(&l.encode()), Ok(l));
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
        };
        assert_eq!(Start::parse(&s.encode()), Ok(s));
        let e = End { change: 0, time: 0 };
        assert_eq!(End::parse(&e.encode()), Ok(e));
    }

    #[test]
    fn a_record_out_of_its_shape_is_refused_by_what_is_wrong() {
        let cases: &[(&[u8], &str)] = &[
            (b"change 1\ntime 2\n", "no `history`"),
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
