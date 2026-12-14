//! The network between the app and its server: requests up, answers down
//! and a stream's bytes down, each a link of its own. A message is delayed
//! by milliseconds, or seconds where the seed's faults say; a partition
//! fails what is sent fast; a clogged link holds what it carries until it
//! is unclogged -- FoundationDB's swizzle-clogging, links clogged one by
//! one and unclogged in another order, which the plan draws. Within a
//! stream bytes keep their order, as TCP keeps them; across connections
//! nothing does.

use crate::{Choice, Draws, Key};

/// A direction of the network a message takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    /// The app's requests to the server.
    Up,
    /// The server's answers to them.
    Down,
    /// The change stream's bytes, and its opening.
    Stream,
}

pub const LINKS: [Link; 3] = [Link::Up, Link::Down, Link::Stream];

impl Link {
    pub fn word(self) -> &'static str {
        match self {
            Link::Up => "up",
            Link::Down => "down",
            Link::Stream => "stream",
        }
    }
    pub fn from_word(w: &str) -> Option<Link> {
        LINKS.into_iter().find(|l| l.word() == w)
    }
    fn at(self) -> usize {
        self as usize
    }
}

/// The network's state: a partition, and each link's clog.
#[derive(Debug, Default)]
pub struct Net {
    pub partitioned: bool,
    /// When each link is unclogged, 0 for a link that is not clogged.
    clogged: [u64; 3],
}

impl Net {
    /// When a message sent on `link`, due at `at`, is delivered: held until
    /// its link is unclogged.
    pub fn deliver(&self, link: Link, at: u64) -> u64 {
        at.max(self.clogged[link.at()])
    }

    /// `link` clogged until `until`, or longer where it was already.
    pub fn clog(&mut self, link: Link, until: u64) {
        let c = &mut self.clogged[link.at()];
        *c = (*c).max(until);
    }

    /// Every partition and clog over, from `now` on.
    pub fn heal(&mut self) {
        self.partitioned = false;
        self.clogged = [0; 3];
    }

    /// A message's delay: 1 to 200 ms, or 1 to 6 s `long` times in 1 000,
    /// keyed by the message (`a`, `b`) and its leg (`c`).
    pub fn delay(draws: &mut Draws, long: u64, a: u64, b: u64, c: u64) -> u64 {
        match draws.fault(Key::new(Choice::LongDelay, a, b, c), long) {
            true => 1000 + draws.below(Key::new(Choice::Delay, a, b, c), 5000),
            false => 1 + draws.below(Key::new(Choice::Delay, a, b, c), 200),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clogged link holds what it carries until its clog ends; the
    /// others deliver as they would; a heal ends every clog.
    #[test]
    fn a_clog_holds_its_link_alone() {
        let mut n = Net::default();
        n.clog(Link::Down, 500);
        n.clog(Link::Down, 300);
        assert_eq!(n.deliver(Link::Down, 10), 500);
        assert_eq!(n.deliver(Link::Down, 900), 900);
        assert_eq!(n.deliver(Link::Up, 10), 10);
        n.heal();
        assert_eq!(n.deliver(Link::Down, 10), 10);
    }
}
