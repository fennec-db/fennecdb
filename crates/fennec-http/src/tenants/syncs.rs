//! A node's tenants synced under `--sync <ms>`, each on a thread of its own
//! (docs/design/durability.md#a-nodes-syncs).
//!
//! A file's syncer (`fennec-server`'s `run_syncer`) sleeps the interval,
//! flushes under the write lock and fsyncs after it, so a write answered
//! just after a sync took its writes is on disk within the interval and two
//! syncs' own time. A node's pass synced its dirty tenants one after
//! another on the main loop's thread and slept the interval after the last:
//! a tenant's window took in every sync before it in the pass, and the next
//! pass waited for the slowest, so it grew with the tenants a pass synced
//! and with any one's slow fsync -- or with a writer holding one's lock
//! through a spill, which the pass's look at it waited out. Two tenants on
//! the power-cut rig handed a write over 772 and 734 ms after its answer
//! (runs 43696612848 and 43697476087), past the 650 ms the rig's window
//! held them to, and on a laptop a node of 32 tenants' pages came
//! 415-419 ms apart at the median where a file's come 256
//! (`make node-sync-bench`).
//!
//! Here a clock of its own ([`Tenants::sync_every`]) hands each dirty
//! tenant to a thread every interval ([`Tenants::sync_each`]) and goes on:
//! each sync is the pass's own -- the flush under the tenant's write lock,
//! the fsync after it, no wait for the streams (`sync_now`) -- and a tenant
//! still syncing is passed over, its next sync a tick after. A tenant's
//! window is the interval and its own syncs, a file's; a slow one holds a
//! thread, never the others, nor the clock -- a look that finds its lock
//! taken hands it over unlooked at, its thread waiting for the lock.
//!
//! A tenant's slot is looked at without waiting too, and a request naming
//! the tenant holds it for a moment on its way in (`with_slot`): a tick
//! that found it so passed the tenant over whole, its writes waiting a
//! tick or two more -- one tenant tick in 300 on the power-cut rig, at
//! some 1 500 writes a second a tenant. The slots a tick finds busy are
//! looked at again within its interval, 1 ms after it, 2 after that, 4
//! and on ([`Tenants::look_again`]), each a look that waits for no one: a
//! slot opening or closing stays passed over and holds up neither the
//! clock nor a thread.
//!
//! A delete, a follow and a router's take-back hold the slot longer: each
//! waits under it, up to `RELEASE_WAIT` (5 s), for a request still running
//! on the tenant (`Tenants::release`), and every look found the slot busy
//! meanwhile -- the writes the tenant acknowledged before reached the disk
//! once the wait ended, five seconds and an interval on where it gave up.
//! So the holder lends the tenant to the syncs while it waits
//! ([`Tenants::lend`]): a look finding the slot busy takes the tenant lent
//! ([`Tenants::look_at`]), and the release counts the sync that took it as
//! a holder, waited out as any is, withdrawing the loan before it last
//! counts them, so the close after it is the last `Arc`'s. The shutdown,
//! its syncs ended, keeps every slot free as it looks before it waits for
//! one busy, and syncs a tenant lent while it waits for that one
//! ([`Tenants::held_at_the_end`]): waited for in turn, a release's five
//! seconds held every tenant after it in the loop, writes and all.

use super::{sync_now, Held, Look, Slot, Tenant, Tenants};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, TryLockError, Weak};
use std::time::{Duration, Instant};

/// The first look again at the slots a tick found busy, the wait doubled
/// for each after it until the next tick: a request holds its slot for a
/// moment, and a slot an open or a close holds is looked at a few times an
/// interval, never waited for.
pub(super) const AGAIN: Duration = Duration::from_millis(1);

/// How long the pass in turn ([`Tenants::sync_dirty`]) looks again at the
/// slots it found busy, at [`AGAIN`]'s doubling waits: as long as a tick at
/// the default interval (`--sync 250`) does, 1 to 64 ms apart, 127 ms in
/// all. A request's hold is let go long before; an open or a close holds
/// its slot for as long as it takes, the close syncing its tenant itself.
/// Its waits are counted, not the time since the pass began: its syncs
/// come first, and a pass whose syncs took 250 ms -- one slow fsync, or a
/// few tenants' -- looked again at none.
pub(super) const IN_TURN: Duration = Duration::from_millis(250);

/// The longest wait between two looks of the shutdown at a slot whose
/// holder lends its tenant ([`Tenants::held_at_the_end`]): the pass in
/// turn's last, so the tenant lent is synced at least as often as a tick
/// at the default interval syncs it, and the slot is kept within 64 ms of
/// its let-go.
const AT_THE_END: Duration = Duration::from_millis(64);

/// How many tenants a node syncs at once. A sync waits on the disk, not
/// the processor, and a thread is made only where more tenants wait than
/// threads are free, so a node of a few tenants holds a few. Past this
/// many slow at once, the rest wait their turn.
pub(crate) const THREADS: usize = 16;

/// The node's sync threads and the tenants waiting for one.
#[derive(Default)]
pub(crate) struct Syncs {
    inner: Arc<Inner>,
    /// The open tenants their slots' holders lend the syncs while they
    /// wait under them, by slot ([`Tenants::lend`]). A leaf: nothing is
    /// taken under its lock.
    lent: Mutex<Loans>,
}

/// A tenant lent to the syncs by the holder of its slot ([`Tenants::lend`]),
/// withdrawn as it drops -- a panic's unwinding too.
pub(super) struct Lent<'a> {
    syncs: &'a Syncs,
    slot: Arc<Slot>,
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        loans(&self.syncs.lent).retain(|(s, _)| !Arc::ptr_eq(s, &self.slot));
    }
}

type Loans = Vec<(Arc<Slot>, Weak<Tenant>)>;

#[cfg(test)]
impl Syncs {
    /// How many tenants are lent to the syncs now.
    pub(super) fn loans(&self) -> usize {
        loans(&self.lent).len()
    }
}

fn loans(m: &Mutex<Loans>) -> MutexGuard<'_, Loans> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Inner {
    queue: Mutex<Queue>,
    ready: Condvar,
    /// Told as the last sync under way ends, for [`Syncs::close`].
    idle: Condvar,
    /// The one shutdown, which a sync's panic asks for: the node never
    /// serves on with a tenant whose writes nothing syncs. Unset where no
    /// clock runs (a test's own calls), where the panic is logged alone.
    stop: OnceLock<fn()>,
    /// Whether a thread that could not be made was said.
    said: AtomicBool,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Arc<Tenant>>,
    threads: usize,
    busy: usize,
    /// The registry is gone or shutting down ([`Syncs::close`]): nothing
    /// more is handed over, and each thread ends once nothing waits.
    closed: bool,
}

impl Drop for Syncs {
    fn drop(&mut self) {
        lock(&self.inner.queue).closed = true;
        self.inner.ready.notify_all();
    }
}

fn lock(m: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Syncs {
    /// Queues `t`'s sync for a free thread, making one where every thread
    /// is taken and fewer than [`THREADS`] run. Where none can be made and
    /// none runs, the sync runs here, as the pass ran it.
    pub(super) fn hand(&self, t: Arc<Tenant>) {
        let mut q = lock(&self.inner.queue);
        // The shutdown's own sync takes it in, under the lock it keeps.
        if q.closed {
            return;
        }
        q.waiting.push_back(t);
        // A sync run here, where no thread could be made, counts as busy
        // with no thread of its own: `busy` may pass `threads`.
        let free = q.threads.saturating_sub(q.busy);
        if q.waiting.len() <= free || q.threads >= THREADS {
            drop(q);
            self.inner.ready.notify_one();
            return;
        }
        q.threads += 1;
        drop(q);
        let inner = Arc::clone(&self.inner);
        let made = std::thread::Builder::new()
            .name("fennec-sync".into())
            .spawn(move || inner.work());
        if let Err(e) = made {
            if !self.inner.said.swap(true, Ordering::Relaxed) {
                crate::log!(
                    "a tenant's sync thread could not be made ({e}): synced by those running"
                );
            }
            let mut q = lock(&self.inner.queue);
            q.threads -= 1;
            if q.threads > 0 || q.closed {
                return;
            }
            let here: Vec<_> = q.waiting.drain(..).collect();
            q.busy += 1;
            drop(q);
            let _busy = Busy(&self.inner);
            for t in here {
                run(&t);
            }
        }
    }

    /// Ends the node's syncs for its shutdown, before it keeps a tenant's
    /// lock ([`Tenants::shutdown_with`]): nothing more is handed over, what
    /// waits is let go -- the shutdown's own sync takes it in -- and every
    /// sync under way is waited for. One left running reached for a lock
    /// the shutdown keeps to the exit, or for the write lock again to note
    /// a failed fsync (`Database::fail`), and waited for good, holding its
    /// tenant.
    pub(crate) fn close(&self) {
        let mut q = lock(&self.inner.queue);
        q.closed = true;
        let left = std::mem::take(&mut q.waiting);
        while q.busy > 0 {
            q = self.inner.idle.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        drop(q);
        self.inner.ready.notify_all();
        drop(left);
    }
}

/// A sync under way, counted until it ends -- a panic's unwinding too, or
/// [`Syncs::close`] would wait for it for good.
struct Busy<'a>(&'a Inner);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut q = lock(&self.0.queue);
        q.busy -= 1;
        if q.busy == 0 {
            self.0.idle.notify_all();
        }
    }
}

impl Inner {
    /// A sync thread: the tenants handed over, one at a time, until the
    /// registry is gone. A panic is caught where it runs and stops the node
    /// through its one shutdown, whose final sync takes in every tenant.
    fn work(self: Arc<Self>) {
        loop {
            let t = {
                let mut q = lock(&self.queue);
                loop {
                    if let Some(t) = q.waiting.pop_front() {
                        q.busy += 1;
                        break t;
                    }
                    if q.closed {
                        return;
                    }
                    q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            let busy = Busy(&self);
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&t)));
            // Counted busy until the panic has asked for the stop: let go
            // before, a shutdown waiting in `close` went on and could exit
            // with code 0 before `stop` stored the failure.
            if let Err(p) = ran {
                let words = crate::schedule::panic_words(p.as_ref());
                match self.stop.get() {
                    Some(stop) => {
                        crate::log!(
                            "tenant `{}`'s sync panicked ({words}): the node stops",
                            t.name
                        );
                        stop();
                    }
                    None => crate::log!("tenant `{}`'s sync panicked ({words})", t.name),
                }
            }
            drop(busy);
        }
    }
}

/// One tenant's sync, as the pass made it; its mark let go however it ends,
/// a panic's unwinding too, or the tenant would never be handed over again.
fn run(t: &Tenant) {
    struct Done<'a>(&'a AtomicBool);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _done = Done(&t.syncing);
    sync_pending(t);
}

/// `t`'s sync where it holds writes not on disk ([`sync_now`]): a sync
/// thread's, the pass in turn's and the shutdown's while it waits for a
/// slot. After a storage error nothing is clean again, and every sync would
/// log it; the writes that follow are refused and say so.
#[inline(never)]
fn sync_pending(t: &Tenant) {
    let pending = {
        let g = t.read();
        g.is_dirty() && g.failure().is_none()
    };
    if pending {
        sync_now(t);
    }
}

impl Tenants {
    /// A tick: hands every dirty open tenant to the node's sync threads and
    /// returns without waiting for any, answering the slots it found busy
    /// for [`Self::look_again`]. A tenant still queued or syncing is passed
    /// over: its sync is under way. One whose lock a writer holds -- a
    /// spill, a long block -- is handed over unlooked at, its thread
    /// waiting for the lock rather than the clock.
    pub(super) fn sync_each(&self) -> Vec<Weak<Slot>> {
        let mut open = Vec::new();
        let mut busy = Vec::new();
        for slot in self.all_slots() {
            match self.look_at(&slot) {
                Look::Open(t) => open.push(t),
                Look::Closed => {}
                Look::Busy => busy.push(Arc::downgrade(&slot)),
            }
        }
        // Each database's lock looked at with no slot's held.
        for t in open {
            self.hand_if_dirty(t);
        }
        busy
    }

    /// Looks again at the slots a tick found busy, handing over the dirty
    /// tenants of those free now, as the tick would have, and answers the
    /// ones still busy. A slot gone from the registry since is a closed
    /// tenant's, and is let go.
    pub(super) fn look_again(&self, busy: Vec<Weak<Slot>>) -> Vec<Weak<Slot>> {
        let mut open = Vec::new();
        let mut still = Vec::new();
        for weak in busy {
            let Some(slot) = weak.upgrade() else { continue };
            match self.look_at(&slot) {
                Look::Open(t) => open.push(t),
                Look::Closed => {}
                Look::Busy => still.push(weak),
            }
        }
        for t in open {
            self.hand_if_dirty(t);
        }
        still
    }

    /// Lends `t`, open in `name`'s slot, which the caller holds and waits
    /// under -- a release waiting out a request (`Tenants::release`) -- to
    /// the syncs until the loan drops: a tick, a look again and the pass in
    /// turn find the slot busy and take the tenant lent ([`Self::look_at`]),
    /// its acknowledged writes synced within the interval however long the
    /// holder waits. A sync holds it while it runs, so the holder counts
    /// that sync among the tenant's holders, and drops the loan before it
    /// last counts them: a look takes the tenant under the loan's lock, and
    /// none takes it after.
    pub(super) fn lend(&self, name: &str, t: &Arc<Tenant>) -> Option<Lent<'_>> {
        // The registry's slot of the name is the one held: only `with_slot`
        // removes one, under its lock, and inserts one only where none is.
        let slot = self.registry().get(name).cloned()?;
        loans(&self.syncs.lent).push((Arc::clone(&slot), Arc::downgrade(t)));
        Some(Lent {
            syncs: &self.syncs,
            slot,
        })
    }

    /// A slot as a sync finds it: [`Slot::look`], and where its lock is
    /// taken, the tenant its holder lends while it waits ([`Self::lend`]).
    /// The loan's lock is taken with no slot's held. Out of line: inlined
    /// into its three callers, it was 576 bytes more of the server.
    #[inline(never)]
    fn look_at(&self, slot: &Arc<Slot>) -> Look {
        match slot.look() {
            Look::Busy => self.lent(slot).map_or(Look::Busy, Look::Open),
            look => look,
        }
    }

    /// The tenant the holder of `slot` lends while it waits under it
    /// ([`Self::lend`]), if any. Out of line with [`sync_pending`]: inlined
    /// into their callers, the two were 1 088 bytes more of the server.
    #[inline(never)]
    fn lent(&self, slot: &Arc<Slot>) -> Option<Arc<Tenant>> {
        loans(&self.syncs.lent)
            .iter()
            .find(|(s, _)| Arc::ptr_eq(s, slot))
            .and_then(|(_, t)| t.upgrade())
    }

    /// One look of the pass in turn at `slots` ([`Tenants::sync_dirty`]):
    /// each dirty tenant open, or lent by its slot's holder, synced here,
    /// one after another, each with no slot's lock held; answers the slots
    /// still busy. A slot gone from the registry is a closed tenant's.
    pub(super) fn sync_in_turn(&self, slots: Vec<Weak<Slot>>) -> Vec<Weak<Slot>> {
        let mut busy = Vec::new();
        for weak in slots {
            let Some(slot) = weak.upgrade() else { continue };
            match self.look_at(&slot) {
                Look::Open(t) => sync_pending(&t),
                Look::Closed => {}
                Look::Busy => busy.push(weak),
            }
        }
        busy
    }

    /// The lock of `slot`, found busy by the shutdown, its syncs ended,
    /// after it kept every slot free as it looked ([`Tenants::shutdown_with`]):
    /// a release waiting under it lends its tenant, synced here at waits
    /// doubling from [`AGAIN`] to [`AT_THE_END`] until the slot is let go,
    /// as a tick would have synced it -- waited for alone, the writes it
    /// acknowledged were off the disk for the release's five seconds. A
    /// slot whose holder lends nothing -- a request's moment, an open, a
    /// close -- is waited for, as every slot was. A lock a panic poisoned is
    /// taken as it stands.
    pub(super) fn held_at_the_end<'s>(&self, slot: &'s Arc<Slot>) -> MutexGuard<'s, Held> {
        let mut again = AGAIN;
        loop {
            match slot.held.try_lock() {
                Ok(held) => return held,
                Err(TryLockError::Poisoned(p)) => return p.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
            let Some(t) = self.lent(slot) else {
                return slot.held.lock().unwrap_or_else(|e| e.into_inner());
            };
            sync_pending(&t);
            // Not held across the wait: the release counts it a holder.
            drop(t);
            std::thread::sleep(again);
            again = (again * 2).min(AT_THE_END);
        }
    }

    fn hand_if_dirty(&self, t: Arc<Tenant>) {
        let pending = match t.db.try_read() {
            Ok(g) => g.is_dirty() && g.failure().is_none(),
            Err(TryLockError::Poisoned(p)) => {
                let g = p.into_inner();
                g.is_dirty() && g.failure().is_none()
            }
            Err(TryLockError::WouldBlock) => true,
        };
        if pending && !t.syncing.swap(true, Ordering::AcqRel) {
            self.syncs.hand(t);
        }
    }

    /// `--sync <ms>` on a node: a thread that hands the dirty tenants over
    /// every `every` (`sync_each`), counted from its last look, the slots a
    /// tick found busy looked at again within the interval (`look_again`),
    /// until the registry is gone or shutting down -- the shutdown's sync,
    /// under the locks it keeps to the exit, takes in what is left. `stop`
    /// is the one shutdown for a failure, asked for should the thread or a
    /// sync panic.
    /// An `Err` where the thread cannot be made, for the server to stop on.
    pub fn sync_every(
        self: &Arc<Self>,
        every: Duration,
        stop: fn(),
    ) -> std::result::Result<(), String> {
        let _ = self.syncs.inner.stop.set(stop);
        let me = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("fennec-syncer".into())
            .spawn(move || {
                let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // Weak: a slot left here keeps no tenant open.
                    let mut busy: Vec<Weak<Slot>> = Vec::new();
                    loop {
                        let tick = Instant::now() + every;
                        let mut again = AGAIN;
                        while !busy.is_empty() && Instant::now() + again < tick {
                            std::thread::sleep(again);
                            again *= 2;
                            let Some(tenants) = me.upgrade() else { return };
                            if tenants.shutting_down.load(Ordering::SeqCst) {
                                return;
                            }
                            busy = tenants.look_again(busy);
                        }
                        std::thread::sleep(tick.saturating_duration_since(Instant::now()));
                        let Some(tenants) = me.upgrade() else { return };
                        if tenants.shutting_down.load(Ordering::SeqCst) {
                            return;
                        }
                        busy = tenants.sync_each();
                    }
                }));
                if let Err(p) = ended {
                    let words = crate::schedule::panic_words(p.as_ref());
                    crate::log!("the tenants' syncer stopped ({words}): the node stops with it");
                    stop();
                }
            })
            .map(|_| ())
            .map_err(|e| format!("could not start the tenants' syncer: {e}"))
    }
}

/// A test's hold on a tenant's sync, by name: [`pass`], called between the
/// flush and the fsync, waits while the name is held -- a disk slow for one
/// tenant alone, which no disk here is on demand. The pass in turn passes
/// its registry's directory after its first look (`Tenants::sync_dirty`),
/// and a release `<name>#counted` between its first count of one holder and
/// the loan's withdrawal (`Tenants::release`): a test holds either there.
#[cfg(test)]
pub(super) mod held {
    use std::collections::HashMap;
    use std::sync::{Condvar, Mutex};

    /// Each name held, and how many of its syncs wait at the hold now.
    static HELD: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
    static MOVED: Condvar = Condvar::new();

    pub fn hold(name: &str) {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new).insert(name.into(), 0);
    }

    pub fn release(name: &str) {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new).remove(name);
        MOVED.notify_all();
    }

    /// Whether a sync of `name` waits at the hold, waiting up to `within`
    /// for one to.
    pub fn waiting(name: &str, within: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + within;
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.as_ref().and_then(|m| m.get(name)).is_some_and(|n| *n > 0) {
                return true;
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            g = MOVED
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub(in crate::tenants) fn pass(name: &str) {
        let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if !g.as_ref().is_some_and(|m| m.contains_key(name)) {
            return;
        }
        *g.get_or_insert_with(HashMap::new).get_mut(name).unwrap() += 1;
        MOVED.notify_all();
        while g.as_ref().is_some_and(|m| m.contains_key(name)) {
            g = MOVED.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}
