//! What a `match` is charged where a budget (`--call-max-rows`,
//! `--request-max-rows`) holds its statement: the documents it reads off
//! its words' lists, told as it reads them
//! (`docs/design/quotas.md#a-match-is-charged-what-it-reads`).
//!
//! Their lists' lengths are what a query reading them whole is charged --
//! [`TextIndex::scored`](super::TextIndex::scored), where a `match` is a
//! filter -- but not a ranking: MaxScore leaves most of a common word's
//! list unread beside a rarer one's, and charged whole a ranking that takes
//! 0.4 ms over a million rows was refused a call. A sparse `near`'s walk
//! prunes as a ranking does and is told of here too
//! ([`crate::sparse::SparseIndex`]).
//!
//! A build without named statements holds no budget, the browser module
//! first: there a [`Charge`] is of no size and nothing is counted, so that
//! none of it reaches the module. Left in to fold away, it was 176 bytes
//! more.

#[cfg(feature = "statements")]
pub use counted::*;
#[cfg(not(feature = "statements"))]
pub use free::*;

#[cfg(any(feature = "text", feature = "sparse", feature = "statements"))]
use crate::value::DocId;

/// A cursor over a list of documents, ascending: a word's, or a sparse
/// vector's dimension's ([`crate::sparse`]).
#[cfg(any(feature = "text", feature = "sparse"))]
// Asked by a budget alone.
#[cfg_attr(not(feature = "statements"), allow(dead_code))]
pub(crate) trait Place {
    /// How far the list was read.
    fn at(&self) -> usize;
    fn docs(&self) -> &[DocId];
}

/// What a ranking's walk is told of the documents it reads. The loop says
/// nothing at a document a driving list hands it: those are told by where
/// the cursors stand, once a turn. The cursors go with the first that
/// drives, unsliced: a slice's bound is code where nothing is counted.
#[cfg(any(feature = "text", feature = "sparse"))]
pub(crate) trait Tally {
    type Refusal;
    /// Whether the text index's walk asks the driving lists after the first
    /// to hold a document in a loop of their own. Of two lists the second's answer is
    /// the first's turned round, for a processor that tells the jump of a
    /// list holding the document from that of one that does not: Apple's
    /// M1 knows a jump by where it goes and bits 2 to 5 of where it
    /// stands, and in a budget's copy of the walk the two went to one place
    /// from 64 bytes apart. It guessed wrong twice as often there, 10% more
    /// cycles for two words than in the other copy, which the compiler laid
    /// out an instruction longer. After a hit the question is now another
    /// jump's, wherever the code lies.
    const APART: bool;
    /// The document [`Self::turn`] is asked at, before it is looked at.
    fn until(&self) -> DocId;
    /// `cursors[at]` drives the walk no longer: it moves by being looked
    /// up in.
    fn passed(&mut self, cursors: &[impl Place], at: usize);
    /// A document about to be looked at in `lists` driving lists.
    fn seen(&mut self, lists: usize);
    /// A document looked up in a list that no longer drives.
    fn looked(&mut self);
    /// Where the lists still driving stand, `cursors[pivot..]`: whether to
    /// go on.
    fn turn(&mut self, cursors: &[impl Place], pivot: usize) -> Result<(), Self::Refusal>;
}

/// A walk no budget holds: every question folds away, and the loop is the
/// one it was.
#[cfg(any(feature = "text", feature = "sparse"))]
impl Tally for () {
    type Refusal = std::convert::Infallible;
    /// Its loop is left the one it was, and the browser module's bytes.
    const APART: bool = false;
    #[inline(always)]
    fn until(&self) -> DocId {
        DocId::MAX
    }
    #[inline(always)]
    fn passed(&mut self, _: &[impl Place], _: usize) {}
    #[inline(always)]
    fn seen(&mut self, _: usize) {}
    #[inline(always)]
    fn looked(&mut self) {}
    #[inline(always)]
    fn turn(&mut self, _: &[impl Place], _: usize) -> Result<(), Self::Refusal> {
        Ok(())
    }
}

#[cfg(feature = "statements")]
mod counted {
    use super::DocId;
    #[cfg(any(feature = "text", feature = "sparse"))]
    use super::{Place, Tally};
    use crate::error::{Error, Result};
    use std::cell::{Cell, OnceCell};

    /// Where a query a budget holds says the documents it reads, as it
    /// reads them; a refusal there is the query's. `None` where no budget
    /// does, and none is counted.
    pub type Charge<'a> = Option<&'a dyn Fn(usize) -> Result<()>>;

    /// The charge of a query no budget holds.
    pub const FREE: Charge<'static> = None;

    /// A budget, told what its ranked queries do besides reading documents,
    /// in the rows read in that time. It leaves the first of it uncharged,
    /// all its statements together: left out of each instead, a `/batch` of
    /// twenty short ones ran 15 s within 5 000 rows.
    pub trait Budget {
        fn work(&self, rows: usize) -> Result<()>;
        /// `n` walks of a dictionary for a word `fuzzy` reads, each as long
        /// as `rows` take.
        fn walks(&self, n: usize, rows: usize) -> Result<()>;
    }

    /// Where a query a budget holds says what it does besides
    /// ([`Budget`]), as [`Charge`] is where it says what it reads.
    pub type Work<'a> = Option<&'a dyn Budget>;

    /// The work of a query no budget holds.
    pub const IDLE: Work<'static> = None;

    /// The most documents a ranking a budget holds looks at between two
    /// charges ([`Read`]), so the furthest past the bound it is refused.
    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) const TURN: usize = 1024;

    /// The lists a query has before the heads its walk looks at are charged:
    /// under it they take less than the documents.
    pub(crate) const WIDE: usize = 32;

    /// The bytes of a query's text whose words are looked for among each
    /// other in less than the text is charged for, 25 us at the most.
    pub(crate) const SHORT: usize = 512;

    /// What a wide query does in the time a row is read, 96 ns on an Apple
    /// M1 (`docs/design/quotas.md#a-wide-query`): list heads looked at, 1.7
    /// to 3.3 ns each from 64 lists to 30 000.
    pub(crate) const HEADS: usize = 32;
    /// A list looked up in, 5 to 20 ns, in heads.
    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) const LOOKUP: usize = 4;
    /// Ids sorted ([`Sorts`]), 7 to 8.6 ns each.
    #[cfg(any(feature = "text", feature = "sparse"))]
    const SORTED: usize = 12;

    /// The sorts a filter of many lists puts its ids together by, one a list
    /// at the worst: charged past the [`WIDE`]th.
    #[cfg(feature = "text")]
    pub(crate) struct Sorts<'a> {
        charge: Charge<'a>,
        nth: usize,
        refused: Result<()>,
    }

    #[cfg(feature = "text")]
    impl<'a> Sorts<'a> {
        pub fn new(charge: Charge<'a>) -> Self {
            Sorts {
                charge,
                nth: 0,
                refused: Ok(()),
            }
        }

        /// `n` ids about to be sorted: whether the budget refused it.
        #[inline]
        pub fn past(&mut self, n: usize) -> bool {
            self.nth += 1;
            if let (Some(charge), true) = (self.charge, self.nth > WIDE) {
                self.refused = charge(n / SORTED);
            }
            self.refused.is_err()
        }

        pub fn told(self) -> Result<()> {
            self.refused
        }
    }

    /// The rows asked between two charges ([`Asked`]).
    const ASKED: usize = 1_024;

    /// The rows a scoped token reads, asked whether one of them holds a word
    /// as it was typed ([`super::super::Reads`]), charged: a word none of
    /// them holds so is asked of every row that does, whoever's.
    pub(crate) struct Asked<'a> {
        work: Work<'a>,
        /// The rows asked in the time one is read.
        a_row: usize,
        /// Asked past the last row charged.
        over: Cell<usize>,
        refused: OnceCell<Error>,
    }

    impl<'a> Asked<'a> {
        pub fn new(work: Work<'a>, a_row: usize) -> Self {
            Asked {
                work,
                a_row,
                over: Cell::new(0),
                refused: OnceCell::new(),
            }
        }

        /// Asked by a search of `within`.
        pub fn among(work: Work<'a>, within: Option<&[DocId]>) -> Self {
            Self::new(work, Self::a_row(within.unwrap_or(&[])))
        }

        /// The searches of `within` charged as a row read: 1.9 ns each of
        /// ten rows, 5.2 of a thousand and 13 of half a million, 53 to 71
        /// a row charged.
        pub fn a_row(within: &[DocId]) -> usize {
            96 / within.len().max(2).ilog2() as usize
        }

        /// Whether `reads` passes one of `docs`. Past the budget one is said
        /// to, so that no list is asked further of a query refused
        /// ([`Self::told`]).
        pub fn any(&self, docs: &[DocId], reads: impl Fn(DocId) -> bool) -> bool {
            self.refused.get().is_some()
                || docs.chunks(ASKED).any(|some| {
                    let at = some.iter().position(|&d| reads(d));
                    self.past(at.map_or(some.len(), |i| i + 1)) || at.is_some()
                })
        }

        /// `n` more were asked: whether the budget is past.
        fn past(&self, n: usize) -> bool {
            let n = self.over.get() + n;
            self.over.set(n % self.a_row);
            match self.work.map(|w| w.work(n / self.a_row)) {
                Some(Err(e)) => self.refused.set(e).is_ok(),
                _ => false,
            }
        }

        /// The refusal, if the rows asked were past the budget.
        pub fn told(&mut self) -> Result<()> {
            self.refused.take().map_or(Ok(()), Err)
        }
    }

    /// What a query is charged: each document it reads off a list, and
    /// never more in all than its lists hold.
    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) struct Meter<'a> {
        charge: Charge<'a>,
        /// The documents its lists hold that it has not been charged.
        left: usize,
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl<'a> Meter<'a> {
        #[inline]
        pub fn new(charge: Charge<'a>) -> Self {
            Meter { charge, left: 0 }
        }

        /// Whether nothing is counted.
        #[inline]
        pub fn is_free(&self) -> bool {
            self.charge.is_none()
        }

        /// `n` documents read, charged as far as the lists hold as many.
        #[inline(never)]
        fn tell(&mut self, n: usize) -> Result<()> {
            let n = n.min(self.left);
            self.left -= n;
            self.charge.map_or(Ok(()), |charge| charge(n))
        }

        /// [`Self::tell`], or `least` rows where that is more.
        fn tell_least(&mut self, n: usize, least: usize) -> Result<()> {
            let n = n.min(self.left);
            self.left -= n;
            self.charge.map_or(Ok(()), |charge| charge(n.max(least)))
        }

        /// A list of `n` documents the query may read. Over a scoped
        /// token's rows, how many of them hold the term is counted first
        /// (`held_by`), the shorter of the two walked: charged here, before
        /// it is, as a thousand words over a million rows count a billion.
        #[inline]
        pub fn list(&mut self, n: usize, within: Option<&[DocId]>) -> Result<()> {
            if self.is_free() {
                return Ok(());
            }
            self.left += n;
            match within {
                Some(w) => self.tell(n.min(w.len())),
                None => Ok(()),
            }
        }

        /// A list of `n` documents about to be merged with others: read
        /// whole.
        pub fn merged(&mut self, n: usize) -> Result<()> {
            self.left += n;
            self.tell(n)
        }

        /// What the lists hold past what was charged, of a query that
        /// reads them all.
        #[inline]
        pub fn rest(&mut self) -> Result<()> {
            match self.is_free() {
                true => Ok(()),
                false => self.tell(self.left),
            }
        }
    }

    /// A walk a budget holds, charged the documents it reads: each a
    /// driving list hands it, and each looked up in a list that no longer
    /// drives.
    ///
    /// The first are where the driving cursors stand, so none is counted as
    /// it is read; the second are an addition a search of the list. The
    /// bound is asked once a turn: a turn ends at the document [`TURN`]
    /// places on, shared among the driving lists, so at most `TURN`
    /// documents (one a list, over more lists) are looked at before it is
    /// asked again.
    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) struct Read<'a> {
        meter: Meter<'a>,
        /// Read off the lists that no longer drive: as far as each drove,
        /// and what was looked up in it since.
        read: usize,
        /// Of what was read in all, what the meter was told.
        told: usize,
        until: DocId,
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl<'a> Read<'a> {
        /// Asked at the first document, which sets the first turn.
        pub fn new(meter: Meter<'a>) -> Self {
            Read {
                meter,
                read: 0,
                told: 0,
                until: 0,
            }
        }
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl Tally for Read<'_> {
        type Refusal = crate::error::Error;
        const APART: bool = true;
        #[inline(always)]
        fn until(&self) -> DocId {
            self.until
        }
        #[inline]
        fn passed(&mut self, cursors: &[impl Place], at: usize) {
            self.read += cursors[at].at();
        }
        /// Fewer than [`WIDE`] heads take less than the posting it is
        /// charged for.
        #[inline(always)]
        fn seen(&mut self, _: usize) {}
        #[inline(always)]
        fn looked(&mut self) {
            self.read += 1;
        }
        #[inline(never)]
        fn turn(&mut self, cursors: &[impl Place], pivot: usize) -> Result<()> {
            let driving = &cursors[pivot..];
            let step = (TURN / driving.len().max(1)).max(1);
            let mut read = self.read;
            self.until = DocId::MAX;
            for c in driving {
                read += c.at();
                if let Some(&d) = c.docs().get(c.at() + step) {
                    self.until = self.until.min(d);
                }
            }
            let new = read - self.told;
            self.told = read;
            self.meter.tell(new)
        }
    }

    /// A walk of [`WIDE`] lists or more a budget holds, charged the
    /// documents it reads as [`Read`] is, or, where they are more, the rows
    /// read in the time it takes to look at the heads it looked at: each
    /// document it comes to is looked for at the head of every driving
    /// list, whichever holds it, so of a thousand words no document shares
    /// one costs a thousand and hands over a posting.
    ///
    /// A type of its own beside `Read`: a narrow query's walk is then the
    /// machine code it was, and counting here a word a document beside its
    /// dozens of heads.
    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) struct Wide<'a> {
        read: Read<'a>,
        /// The heads looked at since the budget was asked, and how many end
        /// the turn.
        heads: usize,
        most: usize,
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl<'a> Wide<'a> {
        pub fn new(meter: Meter<'a>) -> Self {
            Wide {
                read: Read::new(meter),
                heads: 0,
                most: 0,
            }
        }
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl Tally for Wide<'_> {
        type Refusal = crate::error::Error;
        const APART: bool = true;
        #[inline(always)]
        fn until(&self) -> DocId {
            self.read.until
        }
        #[inline]
        fn passed(&mut self, cursors: &[impl Place], at: usize) {
            self.read.passed(cursors, at);
        }
        #[inline(always)]
        fn seen(&mut self, lists: usize) {
            self.heads += lists;
            if self.heads >= self.most {
                self.read.until = 0;
            }
        }
        #[inline(always)]
        fn looked(&mut self) {
            self.read.read += 1;
            self.heads += LOOKUP;
        }
        /// A turn is over [`TURN`] rows' worth of heads, or sixteen
        /// documents where a document is a sixteenth of that or more: a
        /// turn looks at each driving cursor itself.
        #[inline(never)]
        fn turn(&mut self, cursors: &[impl Place], pivot: usize) -> Result<()> {
            let driving = &cursors[pivot..];
            let read = self.read.read + driving.iter().map(Place::at).sum::<usize>();
            let new = read - self.read.told;
            self.read.told = read;
            self.read.until = DocId::MAX;
            self.most = (TURN * HEADS).max(16 * driving.len());
            let heads = std::mem::take(&mut self.heads);
            self.read.meter.tell_least(new, heads / HEADS)
        }
    }
}

/// A build that holds no budget: a charge of no size, and a meter that
/// counts nothing.
#[cfg(not(feature = "statements"))]
mod free {
    use crate::error::Result;
    #[cfg(any(feature = "text", feature = "sparse"))]
    use crate::value::DocId;

    pub type Charge<'a> = std::marker::PhantomData<&'a ()>;
    pub const FREE: Charge<'static> = std::marker::PhantomData;
    pub type Work<'a> = std::marker::PhantomData<&'a ()>;
    pub const IDLE: Work<'static> = std::marker::PhantomData;

    #[cfg(feature = "text")]
    pub(crate) struct Sorts;

    #[cfg(feature = "text")]
    impl Sorts {
        #[inline(always)]
        pub fn new(_: Charge) -> Self {
            Sorts
        }
        #[inline(always)]
        pub fn past(&mut self, _: usize) -> bool {
            false
        }
        #[inline(always)]
        pub fn told(self) -> Result<()> {
            Ok(())
        }
    }

    #[cfg(any(feature = "text", feature = "sparse"))]
    pub(crate) struct Meter;

    #[cfg(any(feature = "text", feature = "sparse"))]
    impl Meter {
        #[inline(always)]
        pub fn new(_: Charge) -> Self {
            Meter
        }
        #[inline(always)]
        pub fn is_free(&self) -> bool {
            true
        }
        #[inline(always)]
        pub fn list(&mut self, _: usize, _: Option<&[DocId]>) -> Result<()> {
            Ok(())
        }
        #[inline(always)]
        pub fn merged(&mut self, _: usize) -> Result<()> {
            Ok(())
        }
        #[inline(always)]
        pub fn rest(&mut self) -> Result<()> {
            Ok(())
        }
    }
}
