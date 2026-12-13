//! A run's plan: its top-level events with their times, drawn from the
//! seed before the run starts, and the fault overrides a shrinker set. The
//! plan is what a shrinker deletes from and what `PLAN=<file>` replays;
//! its text is a line an entry.

use crate::net::Link;
use crate::Key;

/// Which node an entry is the event of, and so whose clocks it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    App,
    Server,
}

impl Node {
    pub fn word(self) -> &'static str {
        match self {
            Node::App => "app",
            Node::Server => "server",
        }
    }
    fn from_word(w: &str) -> Option<Node> {
        [Node::App, Node::Server]
            .into_iter()
            .find(|n| n.word() == w)
    }
}

/// A top-level event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Top {
    /// The app writes: which write, which of its rows and with what, from
    /// the three draws, as the replica stands when it runs.
    App([u64; 3]),
    /// Another client writes the server's rows, the same way.
    Other([u64; 3]),
    /// The network partitioned for this many milliseconds.
    Partition(u64),
    /// The app's process ends: with a power loss, or alone.
    Crash { power: bool },
    /// The server drops every stream.
    Drop,
    /// A node's wall clock steps by this many milliseconds.
    Clock { node: Node, by: i64 },
    /// The app is told the network went, and that it came back.
    Flap,
    /// An index made (true) or dropped on the server: a change that says
    /// `schema`.
    Schema(bool),
    /// The server compacts its file.
    Compact,
    /// The server stops cleanly and starts again from its file, its
    /// change ring gone.
    Restart,
    /// A link clogged for this many milliseconds.
    Clog { link: Link, ms: u64 },
}

/// An entry of the plan: its id (its place in the plan the seed drew,
/// which its own faults are keyed by, so they stay its own whatever else
/// is deleted), its time and its event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub at: u64,
    pub top: Top,
}

/// A plan: the seed it was drawn from (whose fault set and keyed draws a
/// replay takes too), the scheduler time its fault phase ends at, its
/// entries and its overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub subject: String,
    pub seed: u64,
    /// Where the fault phase ends; `None` for a seed's own plan, whose run
    /// ends it after its count of events.
    pub until: Option<u64>,
    pub entries: Vec<Entry>,
    pub off: Vec<Key>,
}

impl Top {
    pub fn text(&self) -> String {
        match self {
            Top::App([a, b, c]) => format!("app {a} {b} {c}"),
            Top::Other([a, b, c]) => format!("other {a} {b} {c}"),
            Top::Partition(ms) => format!("partition {ms}"),
            Top::Crash { power } => format!("crash {}", if *power { "power" } else { "process" }),
            Top::Drop => "drop".into(),
            Top::Clock { node, by } => format!("clock {} {by}", node.word()),
            Top::Flap => "flap".into(),
            Top::Schema(make) => format!("schema {}", if *make { "create" } else { "drop" }),
            Top::Compact => "compact".into(),
            Top::Restart => "restart".into(),
            Top::Clog { link, ms } => format!("clog {} {ms}", link.word()),
        }
    }

    fn parse(w: &[&str]) -> Option<Top> {
        let n = |i: usize| w.get(i).and_then(|s| s.parse::<u64>().ok());
        Some(match *w.first()? {
            "app" => Top::App([n(1)?, n(2)?, n(3)?]),
            "other" => Top::Other([n(1)?, n(2)?, n(3)?]),
            "partition" => Top::Partition(n(1)?),
            "crash" => Top::Crash {
                power: *w.get(1)? == "power",
            },
            "drop" => Top::Drop,
            "clock" => Top::Clock {
                node: Node::from_word(w.get(1)?)?,
                by: w.get(2)?.parse().ok()?,
            },
            "flap" => Top::Flap,
            "schema" => Top::Schema(*w.get(1)? == "create"),
            "compact" => Top::Compact,
            "restart" => Top::Restart,
            "clog" => Top::Clog {
                link: Link::from_word(w.get(1)?)?,
                ms: n(2)?,
            },
            _ => return None,
        })
    }
}

impl Plan {
    /// The plan as text: `make sim PLAN=<file>` reads it back.
    pub fn text(&self) -> String {
        let mut out = format!(
            "# fennec-sim's plan: `make sim PLAN=<this file>` replays it\nsubject {}\nseed {}\n",
            self.subject, self.seed
        );
        if let Some(u) = self.until {
            out += &format!("until {u}\n");
        }
        for e in &self.entries {
            out += &format!("entry {} {} {}\n", e.id, e.at, e.top.text());
        }
        for k in &self.off {
            out += &format!("off {}\n", k.text());
        }
        out
    }

    pub fn parse(text: &str) -> Result<Plan, String> {
        let mut p = Plan {
            subject: "sync".into(),
            ..Plan::default()
        };
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let w: Vec<&str> = line.split_whitespace().collect();
            let bad = || format!("line {}: `{line}` is no line of a plan", i + 1);
            match w[0] {
                "subject" => p.subject = w.get(1).ok_or_else(bad)?.to_string(),
                "seed" => p.seed = w.get(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?,
                "until" => p.until = Some(w.get(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?),
                "entry" => {
                    let id = w.get(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
                    let at = w.get(2).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
                    let top = Top::parse(w.get(3..).unwrap_or(&[])).ok_or_else(bad)?;
                    p.entries.push(Entry { id, at, top });
                }
                "off" => p.off.push(Key::parse(&w[1..]).ok_or_else(bad)?),
                _ => return Err(bad()),
            }
        }
        if p.until.is_none() {
            return Err("a plan names the time its fault phase ends (`until`)".into());
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Choice;

    #[test]
    fn a_plan_reads_back_as_written() {
        let p = Plan {
            subject: "sync".into(),
            seed: 17,
            until: Some(90_000),
            entries: vec![
                Entry {
                    id: 0,
                    at: 1,
                    top: Top::App([1, 2, 3]),
                },
                Entry {
                    id: 4,
                    at: 50,
                    top: Top::Clock {
                        node: Node::Server,
                        by: -3_600_000,
                    },
                },
                Entry {
                    id: 9,
                    at: 70,
                    top: Top::Clog {
                        link: Link::Down,
                        ms: 300,
                    },
                },
                Entry {
                    id: 11,
                    at: 80,
                    top: Top::Crash { power: true },
                },
                Entry {
                    id: 12,
                    at: 81,
                    top: Top::Schema(false),
                },
            ],
            off: vec![Key::new(Choice::AnswerLost, 0, 12, 0)],
        };
        assert_eq!(Plan::parse(&p.text()), Ok(p));
        assert!(Plan::parse("seed 1\nentry 0 1 app 1 2\nuntil 5").is_err());
    }
}
