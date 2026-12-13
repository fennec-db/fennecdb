//! Each node's clocks: a wall clock with an offset, a drift and the steps
//! the plan makes, and a monotonic clock that drifts with it and never
//! steps -- the two apart, as a follower reads both (`now_ms` for its lag,
//! `Instant` for contact and silence). Handed to the thread before each of
//! the node's events through `fennec_core::time::sim`, which
//! `time::now_ms` and `time::instant` read in place of the system's.

/// Where every node's wall clock starts: 2027-01-15, ahead of any real
/// clock a build of today reads, so a read the seams missed stamps a time
/// the run's own never is.
pub const EPOCH_MS: i64 = 1_800_000_000_000;

/// A node's clocks, as functions of the scheduler's time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    /// Where its wall clock stands against the run's, in milliseconds.
    pub offset: i64,
    /// How fast both of its clocks run against the scheduler's, in
    /// millionths.
    pub drift_ppm: i64,
    /// What the steps so far moved its wall clock by.
    pub stepped: i64,
}

impl Clock {
    /// Its monotonic milliseconds at scheduler time `t`: the drift alone.
    pub fn monotonic(&self, t: u64) -> u64 {
        let t = t as i64;
        (t + t / 1_000_000 * self.drift_ppm + (t % 1_000_000) * self.drift_ppm / 1_000_000).max(0)
            as u64
    }
    /// Its wall clock at scheduler time `t`, in epoch milliseconds.
    pub fn wall(&self, t: u64) -> i64 {
        EPOCH_MS + self.offset + self.stepped + self.monotonic(t) as i64
    }
    /// Hands this thread the clocks, as the node's event runs.
    pub fn hand(&self, t: u64) {
        fennec_core::time::sim::set(self.wall(t), self.monotonic(t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wall clock steps, the monotonic one does not; both drift; the
    /// thread reads what it was handed.
    #[test]
    fn a_step_moves_the_wall_clock_alone() {
        let mut c = Clock {
            offset: 5,
            drift_ppm: 100,
            stepped: 0,
        };
        assert_eq!(c.monotonic(1_000_000), 1_000_100);
        let before = (c.wall(10), c.monotonic(10));
        c.stepped = -3_600_000;
        assert_eq!(c.monotonic(10), before.1);
        assert_eq!(c.wall(10), before.0 - 3_600_000);
        c.hand(10);
        assert_eq!(fennec_core::time::now_ms().unwrap(), c.wall(10));
        fennec_core::time::sim::clear();
    }
}
