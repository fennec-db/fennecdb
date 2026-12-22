//! What a `match` is charged where a budget (`--call-max-rows`,
//! `--request-max-rows`) holds its statement: the documents it reads off
//! its words' lists, told as it reads them
//! (`docs/design/quotas.md#a-match-is-charged-what-it-reads`).
//!
//! Their lists' lengths are what a query reading them whole is charged --
//! [`TextIndex::scored`](super::TextIndex::scored), where a `match` is a
//! filter -- but not a ranking: MaxScore leaves most of a common word's
//! list unread beside a rarer one's, and charged whole a ranking that takes
//! 0.4 ms over a million rows was refused a call.
//!
//! A build without named statements holds no budget, the browser module
//! first: there a [`Charge`] is of no size and nothing is counted, so that
//! none of it reaches the module. Left in to fold away, it was 176 bytes
//! more.

#[cfg(feature = "statements")]
pub use counted::*;
#[cfg(not(feature = "statements"))]
pub use free::*;

#[cfg(feature = "text")]
use {super::Cursor, crate::value::DocId};

/// What a ranking's walk is told of the documents it reads. The loop says
/// nothing at a document a driving list hands it: those are told by where
/// the cursors stand, once a turn. The cursors go with the first that
/// drives, unsliced: a slice's bound is code where nothing is counted.
#[cfg(feature = "text")]
pub(super) trait Tally {
    type Refusal;
    /// The document [`Self::turn`] is asked at, before it is looked at.
    fn until(&self) -> DocId;
    /// `cursors[at]` drives the walk no longer: it moves by being looked
    /// up in.
    fn passed(&mut self, cursors: &[Cursor], at: usize);
    /// A document looked up in a list that no longer drives.
    fn looked(&mut self);
    /// Where the lists still driving stand, `cursors[pivot..]`: whether to
    /// go on.
    fn turn(&mut self, cursors: &[Cursor], pivot: usize) -> Result<(), Self::Refusal>;
}

/// A walk no budget holds: every question folds away, and the loop is the
/// one it was.
#[cfg(feature = "text")]
impl Tally for () {
    type Refusal = std::convert::Infallible;
    #[inline(always)]
    fn until(&self) -> DocId {
        DocId::MAX
    }
    #[inline(always)]
    fn passed(&mut self, _: &[Cursor], _: usize) {}
    #[inline(always)]
    fn looked(&mut self) {}
    #[inline(always)]
    fn turn(&mut self, _: &[Cursor], _: usize) -> Result<(), Self::Refusal> {
        Ok(())
    }
}

#[cfg(feature = "statements")]
mod counted {
    #[cfg(feature = "text")]
    use super::{Cursor, DocId, Tally};
    use crate::error::Result;

    /// Where a query a budget holds says the documents it reads, as it
    /// reads them; a refusal there is the query's. `None` where no budget
    /// does, and none is counted.
    pub type Charge<'a> = Option<&'a dyn Fn(usize) -> Result<()>>;

    /// The charge of a query no budget holds.
    pub const FREE: Charge<'static> = None;

    /// The most documents a ranking a budget holds looks at between two
    /// charges ([`Read`]), so the furthest past the bound it is refused.
    #[cfg(feature = "text")]
    pub(in crate::text) const TURN: usize = 1024;

    /// What a query is charged: each document it reads off a list, and
    /// never more in all than its lists hold.
    #[cfg(feature = "text")]
    pub(in crate::text) struct Meter<'a> {
        charge: Charge<'a>,
        /// The documents its lists hold that it has not been charged.
        left: usize,
    }

    #[cfg(feature = "text")]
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
    #[cfg(feature = "text")]
    pub(in crate::text) struct Read<'a> {
        meter: Meter<'a>,
        /// Read off the lists that no longer drive: as far as each drove,
        /// and what was looked up in it since.
        read: usize,
        /// Of what was read in all, what the meter was told.
        told: usize,
        until: DocId,
    }

    #[cfg(feature = "text")]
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

    #[cfg(feature = "text")]
    impl Tally for Read<'_> {
        type Refusal = crate::error::Error;
        #[inline(always)]
        fn until(&self) -> DocId {
            self.until
        }
        #[inline]
        fn passed(&mut self, cursors: &[Cursor], at: usize) {
            self.read += cursors[at].at;
        }
        #[inline(always)]
        fn looked(&mut self) {
            self.read += 1;
        }
        #[inline(never)]
        fn turn(&mut self, cursors: &[Cursor], pivot: usize) -> Result<()> {
            let driving = &cursors[pivot..];
            let step = (TURN / driving.len().max(1)).max(1);
            let mut read = self.read;
            self.until = DocId::MAX;
            for c in driving {
                read += c.at;
                if let Some(&d) = c.list.docs.get(c.at + step) {
                    self.until = self.until.min(d);
                }
            }
            let new = read - self.told;
            self.told = read;
            self.meter.tell(new)
        }
    }
}

/// A build that holds no budget: a charge of no size, and a meter that
/// counts nothing.
#[cfg(not(feature = "statements"))]
mod free {
    #[cfg(feature = "text")]
    use crate::{error::Result, value::DocId};

    pub type Charge<'a> = std::marker::PhantomData<&'a ()>;
    pub const FREE: Charge<'static> = std::marker::PhantomData;

    #[cfg(feature = "text")]
    pub(in crate::text) struct Meter;

    #[cfg(feature = "text")]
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
