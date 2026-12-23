//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and returned to the
//! thread that created it (or dropped if that thread has ended, or if that
//! thread already keeps [`HOME_MOST`] reset allocators of its kind). Keeping
//! reset allocators affine to their thread prevents a thread that records
//! dozens of lists a frame from rotating its allocators into lighter
//! threads' pools and inflating every pool's command-buffer high-water
//! mark. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.
//!
//! **Refreshed, on a card that shares the PC's memory.** An allocator's
//! memory is the command buffers of the lists recorded from it, and under
//! vkd3d-proton (RADV) a reset keeps a part of each: about a third, and the
//! command buffers are reused for later lists, each keeping the largest
//! stream it has held. A list heavy one frame lands on another command
//! buffer the next, so what an allocator kept by its resets only rises, to
//! a plateau of every command buffer's largest. On the ROG Ally that memory
//! is the PC's (the card's shared segment, GTT): in a 25-minute session the
//! shared segment rose 490 MB over the layer's pools, in steps at heavy
//! scenes, with no allocator made. Measured there (vkd3d-proton 3.2, RADV):
//! 64 lists of 50,000 dispatches took 205 MB of shared memory, a reset kept
//! 66 MB, only the allocators' release gave it back; an allocator reused 300
//! frames with two heavy lists of 24 at random places rose from 51 to 74 MB
//! and stayed, replaced after 20 resets it stayed at 24-51 MB, recording no
//! slower (5.63 against 5.64 ms a frame).
//!
//! What rises is mostly the number of command buffers, not their size:
//! vkd3d-proton keeps (up to 256 a pool) as many command buffers as the
//! most lists an allocator took between two of its resets, each with its
//! command stream and upload buffer (RADV: 80 + 16 KiB at least). Measured
//! on the Ally in RADV, in the measured window: with every allocator kept,
//! 8,100-8,400 command streams alive, 1,050-1,070 MB, ~230 an allocator;
//! the shared segment in use 2,150 MB against 1,830 replaced as below.
//!
//! **Bounded, on a card that shares the PC's memory** (`LARP_ALLOCATOR_REFRESH`
//! overrides). First shipped, an allocator reset 20 times was replaced by a
//! new one. That bounded the memory but cost the card: a new allocator has
//! no command buffers, so each list opened on it makes one (two new GPU
//! allocations mapped into the card's page tables), and the release of the
//! old one unmaps all of its own, page-table work the card's next job waits
//! for. 0.55 allocators replaced a frame there were ~45 command buffers
//! made and released a frame, ~1,900 mappings made and unmapped a second,
//! the card idle with its next job queued 3.9 ms a frame against 1.7, and
//! frames of 50.7 against 49.3 ms.
//!
//! So instead an allocator takes at most [`LISTS_PER_RESET`] lists between
//! two resets (a thread that opens more in a frame takes another of its
//! allocators for the rest): the command buffers an allocator keeps are at
//! most that many lists' worth, its memory follows the thread's lists per
//! frame by steps of [`LISTS_PER_RESET`], and a heavy frame no longer
//! leaves every allocator it rotates through holding that frame's count.
//! Allocators are reused, never replaced, so their command buffers are
//! too. The allocators a heavier stretch needed beyond the usual are left
//! at the bottom of their thread's pool (taken from the top), and one
//! unused for [`IDLE_FRAMES`] frames there is let go: released, with its
//! memory, on a thread of their own ([`spares`]), once a stretch is over.
//! A thread's pool keeps every allocator given back to it ([`HOME_MOST`]
//! does not apply), so none is dropped at a reset to be made again, with
//! its command buffers, a frame later. New allocators a thread needs
//! beyond its pool are made ahead on that thread too, a few of each kind
//! kept ready (making one takes about 4 ms there).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

/// Whether each opened host list takes its own dedicated allocator instead of
/// sharing one per thread/frame (`LARP_ALLOCATOR_PER_LIST`; on by default on an Intel
/// card under Windows, `crate::host::is_intel`, off on every other host, whose lists
/// take their allocators as before). From MaxiMaster3557's cnf-larp-arc-b580
/// (`ed0a635e`, #2246).
///
/// On Intel Arc Battlemage (`32.0.101.9175`), sharing one allocator across many
/// lists grows its command memory past the first 64 KiB piece (`0x8000_xxxx_f000`),
/// triggering `DXGI_ERROR_DEVICE_HUNG` GPU page faults; paired with
/// `LARP_LIST_CUT`, one allocator per list keeps every allocator within its
/// first piece and `FREE` keeps all allocators alive for reuse.
/// [`per_list`] from `LARP_ALLOCATOR_PER_LIST` and the host: a set value wins; else on on a
/// native-Windows Intel card that is not Alchemist. On an A750 one allocator a list made the
/// driver make and free memory in each list's `Reset`, half the title's render and recording
/// threads' time: shared, 96 -> 83 ms a frame with ray tracing, 80 -> 55 ms without (Arc VI's
/// larp-on-arc `34bdc9b`, no device loss).
fn per_list_for(env: Option<&str>, intel: bool, xe_hpg: bool) -> bool {
    match env.map(str::trim) {
        Some("0" | "off" | "false") => false,
        Some("1" | "on" | "true") => true,
        _ => intel && !xe_hpg,
    }
}

#[cfg(test)]
#[test]
fn alchemist_shares_allocators_battlemage_does_not_and_the_switch_wins() {
    assert!(!per_list_for(None, true, true), "Alchemist: shared");
    assert!(per_list_for(None, true, false), "other Intel (Battlemage): one a list");
    assert!(!per_list_for(None, false, false), "not Intel: shared");
    assert!(per_list_for(Some("1"), true, true));
    assert!(!per_list_for(Some(" 0 "), true, false));
}

fn per_list() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = per_list_for(
            std::env::var("LARP_ALLOCATOR_PER_LIST").ok().as_deref(),
            crate::host::is_intel(),
            crate::host::is_intel_xe_hpg(),
        );
        if on {
            tracing::info!(
                "command allocators: one allocator per host list (LARP_ALLOCATOR_PER_LIST=0: share per thread/frame)"
            );
        }
        on
    })
}

/// The kinds of allocator: for direct lists (both host queues run them,
/// `crate::queues::COMPUTE_TYPE`) and for the copy queue's.
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 2] = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COPY];

/// The most reset allocators of one kind a thread's [`Home`] keeps for its
/// later lists; one given back past that is dropped ([`home_keeps`]). Above
/// what a thread opens at once in a frame times the frames whose lists are
/// still on the card, so steady recording takes them all back from its pool
/// (the report line counts the drops); a burst (a title making hundreds of
/// lists, open, at its start) is not kept for the run. A dropped allocator
/// is made again at the next need, with its command memory. Where
/// allocators are bounded ([`refresh`]) there is no most: a thread opening
/// more lists than [`LISTS_PER_RESET`] a frame rotates through several, and
/// one dropped there would be made again, its command buffers with it, at
/// the next frame (the page-table work the bound is there to spare); the
/// ones it does not use are let go idle instead ([`IDLE_FRAMES`]).
const HOME_MOST: usize = 16;

/// Whether a [`Home`] already keeping `kept` reset allocators of a kind keeps
/// one more: below [`HOME_MOST`], or always where command memory is never
/// released (`keep_all`, `crate::list::keep_command_memory`).
fn home_keeps(kept: usize, keep_all: bool) -> bool {
    keep_all || kept < HOME_MOST
}

/// One thread's reset-and-free allocators, by kind (LIFO for hot reuse).
struct Home<T> {
    by_kind: Mutex<[Vec<T>; 2]>,
    /// Let go and waiting for their reset ([`free_later`]).
    pending: Mutex<Vec<T>>,
}

impl<T> Home<T> {
    fn new() -> Self {
        Self { by_kind: Mutex::new([Vec::new(), Vec::new()]), pending: Mutex::new(Vec::new()) }
    }

    /// Keeps `item` for a later [`Home::pop`] if [`home_keeps`] lets it, else
    /// gives it back: the caller drops it once the pool is unlocked.
    fn keep(&self, kind: usize, item: T, keep_all: bool, free_count: &AtomicUsize) -> Option<T> {
        let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
        if !home_keeps(by_kind[kind].len(), keep_all) {
            return Some(item);
        }
        by_kind[kind].push(item);
        free_count.fetch_add(1, Relaxed);
        None
    }

    fn pop(&self, kind: usize, free_count: &AtomicUsize) -> Option<T> {
        let item = self.by_kind.lock().unwrap_or_else(|e| e.into_inner())[kind].pop();
        if item.is_some() {
            free_count.fetch_sub(1, Relaxed);
        }
        item
    }

    fn drain_all(&self, free_count: &AtomicUsize) -> Vec<T> {
        let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
        let mut drained = Vec::with_capacity(by_kind[DIRECT].len() + by_kind[COPY].len());
        for q in &mut *by_kind {
            free_count.fetch_sub(q.len(), Relaxed);
            drained.append(q);
        }
        drained
    }
}

impl Home<Arc<Pooled>> {
    /// The allocator at the bottom of the pool of `kind` (the least lately
    /// used: the pool is taken from the top) goes, if no list was opened on
    /// it for [`IDLE_FRAMES`] frames: released on the spares' thread.
    fn let_go_idle(&self, kind: usize, frame: u64, free_count: &AtomicUsize) {
        let gone = {
            let mut by_kind = self.by_kind.lock().unwrap_or_else(|e| e.into_inner());
            let idle = by_kind[kind].first().is_some_and(|p| p.state.frame.load(Relaxed) + IDLE_FRAMES < frame);
            if !idle {
                return;
            }
            free_count.fetch_sub(1, Relaxed);
            by_kind[kind].remove(0)
        };
        IDLE_GONE.fetch_add(1, Relaxed);
        spares::retire(gone);
    }
}

/// Reset allocators currently held across all threads' [`Home`] pools.
static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    home: Weak<Home<Arc<Pooled>>>,
    state: State,
    /// Its resets since it was made (for the tests).
    resets: AtomicU64,
    /// Lists opened on it since its last reset ([`LISTS_PER_RESET`]), and
    /// the command buffers the host driver has recycled for it ([`Buffers`]).
    buffers: Buffers,
}

/// What vkd3d-proton keeps of an allocator's command buffers: each list
/// opened on it takes a recycled one if there is one, and allocates one
/// otherwise (`vkAllocateCommandBuffers`); a reset recycles every one taken
/// since, with those not taken (at most 256 kept). So after a reset it has
/// `max(recycled, opened)` of them, and the `n`-th list opened after one
/// allocates if `n` is over the recycled count. (Lists with timestamps take
/// a second buffer at their close, which this does not count: it is for the
/// runs without them, `crate::cardzones::cpu_only`.)
#[derive(Default)]
struct Buffers {
    opened: std::sync::atomic::AtomicU32,
    recycled: std::sync::atomic::AtomicU32,
}

/// The command buffers vkd3d-proton keeps for the allocators alive, as
/// [`Buffers`] counts them (each an empty one being RADV's 80 KB command
/// stream and 16 KB upload buffer at the least, in the PC's memory on a card
/// that shares it): for the report line.
static BUFFERS_HELD: AtomicU64 = AtomicU64::new(0);

/// vkd3d-proton's most recycled command buffers an allocator keeps.
const RECYCLED_MOST: u32 = 256;

impl Buffers {
    /// A list is opened on it: whether it allocates a command buffer.
    fn opening(&self) -> bool {
        let allocates = self.opened.fetch_add(1, Relaxed) + 1 > self.recycled.load(Relaxed);
        if allocates {
            BUFFERS_HELD.fetch_add(1, Relaxed);
        }
        allocates
    }

    /// Lists opened on it since its last reset.
    fn lists(&self) -> u32 {
        self.opened.load(Relaxed)
    }

    /// The command buffers the host driver has for it.
    fn held(&self) -> u32 {
        self.recycled.load(Relaxed).max(self.opened.load(Relaxed))
    }

    /// The allocator was reset.
    fn reset(&self) {
        let held = self.held();
        let opened = self.opened.swap(0, Relaxed);
        let recycled = self.recycled.load(Relaxed).max(opened).min(RECYCLED_MOST);
        self.recycled.store(recycled, Relaxed);
        // (Past vkd3d's most, the rest are freed.)
        BUFFERS_HELD.fetch_sub(u64::from(held - recycled), Relaxed);
    }
}

impl Drop for Buffers {
    fn drop(&mut self) {
        BUFFERS_HELD.fetch_sub(u64::from(self.held()), Relaxed);
    }
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed in `state` first (one
// atomic update, acquiring what the last let go released), so two threads
// never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

/// Who holds an allocator: its leases, whether one of their lists is
/// recording, whether a thread has it; one word, each change one atomic
/// update (the leases of every list reset take and give it back, so a lock
/// per change was a lock per list), and the last frame a list was opened on
/// it, for the counts.
#[derive(Default)]
struct State {
    /// [`LEASES`]: leases out: lists recorded from it since its reset whose
    /// recording is not done with. [`RECORDING`]: one of those lists is
    /// recording. [`BY_THREAD`]: in a thread's allocators for the frame
    /// ([`Taken`]): lists may still be opened on it.
    word: AtomicU64,
    /// The last frame a list was opened on it, for the counts.
    frame: AtomicU64,
}

/// [`State::word`]'s lease count.
const LEASES: u64 = u32::MAX as u64;
/// [`State::word`]: a list on it is recording.
const RECORDING: u64 = 1 << 32;
/// [`State::word`]: a thread holds it.
const BY_THREAD: u64 = 1 << 33;

impl State {
    fn new(taken: bool, frame: u64) -> State {
        State { word: AtomicU64::new(if taken { BY_THREAD } else { 0 }), frame: AtomicU64::new(frame) }
    }

    /// The word now.
    fn now(&self) -> u64 {
        self.word.load(Acquire)
    }

    fn set_taken(&self, taken: bool) {
        if taken {
            self.word.fetch_or(BY_THREAD, AcqRel);
        } else {
            self.word.fetch_and(!BY_THREAD, AcqRel);
        }
    }

    /// No longer taken: whether no lease is out either (to be let go).
    fn let_go(&self) -> bool {
        self.word.fetch_and(!BY_THREAD, AcqRel) & LEASES == 0
    }

    /// The recording list was closed.
    fn closed(&self) {
        self.word.fetch_and(!RECORDING, AcqRel);
    }

    /// A lease comes back (`recording`: its list had not been closed):
    /// whether that leaves none out and no thread holding it.
    fn returned(&self, recording: bool) -> bool {
        let drop_bits = 1 + if recording { RECORDING } else { 0 };
        let before = self.word.fetch_sub(drop_bits, AcqRel);
        debug_assert!(before & LEASES != 0, "a lease came back that was not out");
        debug_assert!(!recording || before & RECORDING != 0);
        let after = before - drop_bits;
        after & LEASES == 0 && after & BY_THREAD == 0
    }

    /// A list claims it to record on: none other is recording.
    fn claim(&self) -> bool {
        self.word
            .fetch_update(AcqRel, Acquire, |w| (w & RECORDING == 0).then(|| (w | RECORDING) + 1))
            .is_ok()
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    pooled: Arc<Pooled>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed) {
            self.pooled.state.closed();
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.pooled.state.returned(*self.recording.get_mut()) {
            free_later(self.pooled.clone());
        }
    }
}

/// [`free`] on the jobs thread (`crate::releaser::run_soon`), not this one:
/// the reset resets every command buffer recorded from it in the host
/// driver, and this thread is often the title's, in a list's reset (a frame
/// turn lets go of all a thread's allocators at once). Until it is done the
/// allocator is in no thread's [`Taken`] and in no [`Home`] pool, only in its
/// home's pending ones, so no list can be opened on it: a list opened
/// meanwhile takes another kept allocator, or, with none kept, has the
/// pending ones reset on its own thread first ([`kept`]). Called with no
/// lease out and no thread holding it, which [`free`] checks again before
/// the reset.
fn free_later(pooled: Arc<Pooled>) {
    if !resets_on_jobs() {
        // As before the jobs thread: here.
        free(pooled);
        return;
    }
    let Some(home) = pooled.home.upgrade() else {
        // Its thread has ended: not kept, so not reset ([`free`]).
        return;
    };
    // One job for the pending ones: a job empties the pending ones, under
    // their lock, so an allocator added while some wait is reset by the job
    // that will take those; only one added to none needs a job of its own.
    // (A frame turn lets go of many allocators of a thread at once: a job,
    // boxed and queued, and a wake for each.)
    {
        let mut pending = lock_pending(&home);
        let first = pending.is_empty();
        pending.push(pooled);
        if !first {
            return;
        }
    }
    let home = Arc::downgrade(&home);
    crate::releaser::run_soon(move || {
        if let Some(home) = home.upgrade() {
            free_pending(&home);
        }
    });
}

/// Whether [`free_later`] resets on the jobs thread (`LARP_ALLOCATOR_RESET_JOBS`,
/// on unless set off): off, on the thread that lets the allocator go, as
/// before, to tell the two apart in one build.
fn resets_on_jobs() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_ALLOCATOR_RESET_JOBS").unwrap_or(true))
}

fn lock_pending(home: &Home<Arc<Pooled>>) -> std::sync::MutexGuard<'_, Vec<Arc<Pooled>>> {
    home.pending.lock().unwrap_or_else(|e| e.into_inner())
}

/// Resets and pools `home`'s allocators waiting for their reset, here.
fn free_pending(home: &Home<Arc<Pooled>>) {
    loop {
        let Some(pooled) = lock_pending(home).pop() else { return };
        free(pooled);
    }
}

/// A reset allocator of `kind` from `home`'s pool: with none there, the ones
/// waiting for their reset are reset here first (as they were before resets
/// went to the jobs thread), so a list is not opened on a new allocator
/// (milliseconds to make, on a card sharing the PC's memory) while one of
/// the thread's own is a reset away.
fn kept(kind: usize, home: &Home<Arc<Pooled>>) -> Option<Arc<Pooled>> {
    home.pop(kind, &FREE_COUNT).or_else(|| {
        if lock_pending(home).is_empty() {
            return None;
        }
        free_pending(home);
        home.pop(kind, &FREE_COUNT)
    })
}

/// Allocators [`free`] was given while a lease or a thread still held them
/// (none should be): not reset, not pooled.
static HELD_AT_FREE: AtomicU64 = AtomicU64::new(0);

/// Resets an allocator no lease and no thread holds and returns it to its
/// owning thread's [`Home`] pool, or drops it if that thread has ended or
/// its pool keeps [`HOME_MOST`] of its kind already (where allocators are
/// not bounded: bounded, the pool keeps every one and lets go idle ones). (Nothing else can reach
/// it: no thread takes it, no list is on it; so the card runs nothing
/// recorded from it, which is what both its reset and its release need.)
fn free(pooled: Arc<Pooled>) {
    {
        if pooled.state.now() & (LEASES | RECORDING | BY_THREAD) != 0 {
            HELD_AT_FREE.fetch_add(1, Relaxed);
            tracing::error!("a command allocator was let go while a list or a thread still held it: not reset");
            return;
        }
    }
    let Some(home) = pooled.home.upgrade() else {
        return;
    };
    // SAFETY: every list recorded from it since its reset gave its lease
    // back: none is recording, and none the card may still run (checked
    // above; and no one can take it until it is back in its pool).
    if let Err(e) = unsafe { pooled.allocator.Reset() } {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    pooled.buffers.reset();
    COUNTS[RESET].fetch_add(1, Relaxed);
    let kind = pooled.kind;
    pooled.resets.fetch_add(1, Relaxed);
    if let Some(over) = home.keep(kind, pooled, crate::list::keep_command_memory() || refresh(), &FREE_COUNT) {
        // Let go with the pool unlocked: the last reference to go (this one,
        // or the lease's being dropped) releases the allocator, a host call.
        COUNTS[DROPPED].fetch_add(1, Relaxed);
        drop(over);
    }
}

/// The most lists an allocator takes between two of its resets where
/// allocators are bounded ([module comment](self)).
const LISTS_PER_RESET: u32 = 32;

/// Whether an allocator with `lists` opened on it since its reset takes
/// another: below [`LISTS_PER_RESET`], or always where allocators are not
/// bounded. (Whether no list is recording on it is [`State::claim`]'s.)
fn takes_another(lists: u32, bounded: bool) -> bool {
    !bounded || lists < LISTS_PER_RESET
}
/// Frames an allocator may lie unused in its thread's pool before it is let go.
const IDLE_FRAMES: u64 = 600;

/// Allocators let go idle since the start.
static IDLE_GONE: AtomicU64 = AtomicU64::new(0);

/// 0 undecided, 1 off, 2 on.
static REFRESH: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether allocators are bounded ([`LISTS_PER_RESET`], [`IDLE_FRAMES`]):
/// where the host device shares the PC's memory, or as
/// `LARP_ALLOCATOR_REFRESH` says. Fixed at the first answer
/// with the host device made.
fn refresh() -> bool {
    match REFRESH.load(Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    let Some(host) = crate::host::host_if_initialized() else { return false };
    let on = match std::env::var_os("LARP_ALLOCATOR_REFRESH") {
        Some(_) => larp_core::switch::on("LARP_ALLOCATOR_REFRESH"),
        None => host.is_uma(),
    };
    if REFRESH.compare_exchange(0, if on { 2 } else { 1 }, Relaxed, Relaxed).is_ok() && on {
        tracing::info!(
            "command allocators bounded: {LISTS_PER_RESET} lists at most between two resets, one unused {IDLE_FRAMES} \
             frames let go, so the command memory their resets keep does not pile up in the PC's memory \
             (LARP_ALLOCATOR_REFRESH=0 to keep them unbounded)"
        );
    }
    REFRESH.load(Relaxed) == 2
}

/// New allocators made ahead, and old ones released, by a thread of their
/// own: each takes milliseconds in the driver.
mod spares {
    use std::sync::{Arc, Condvar, Mutex};

    use windows::Win32::Graphics::Direct3D12::ID3D12CommandAllocator;

    use super::{KINDS, Pooled};

    /// New allocators kept ready, by kind.
    const READY: usize = 2;

    #[derive(Default)]
    struct Work {
        ready: [Vec<ID3D12CommandAllocator>; 2],
        retired: Vec<Arc<Pooled>>,
        started: bool,
    }
    // SAFETY: D3D12 allocators are free-threaded; a ready one is used by no
    // list until it is taken, a retired one by nothing (no lease, no thread
    // holds it).
    unsafe impl Send for Work {}

    static WORK: Mutex<Work> = Mutex::new(Work { ready: [Vec::new(), Vec::new()], retired: Vec::new(), started: false });
    static WAKE: Condvar = Condvar::new();

    fn work() -> std::sync::MutexGuard<'static, Work> {
        WORK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new allocator of `kind`, if one is ready; the thread makes another.
    pub(super) fn take(kind: usize) -> Option<ID3D12CommandAllocator> {
        let mut w = work();
        start(&mut w);
        let got = w.ready[kind].pop();
        WAKE.notify_one();
        got
    }

    /// Tests: allocators retired and not yet released.
    #[cfg(test)]
    pub(super) fn retired_waiting() -> usize {
        work().retired.len()
    }

    /// An allocator no lease and no thread holds, released on the thread.
    pub(super) fn retire(pooled: Arc<Pooled>) {
        let mut w = work();
        start(&mut w);
        w.retired.push(pooled);
        WAKE.notify_one();
    }

    fn start(w: &mut Work) {
        if w.started {
            return;
        }
        w.started = true;
        let made = std::thread::Builder::new().name("larp-allocators".into()).spawn(run);
        if made.is_err() {
            tracing::warn!("command allocators: their thread could not start; idle ones are kept, new ones made where needed");
        }
    }

    fn run() {
        loop {
            let (retired, want) = {
                let mut w = work();
                while w.retired.is_empty() && w.ready.iter().all(|r| r.len() >= READY) {
                    w = WAKE.wait(w).unwrap_or_else(|e| e.into_inner());
                }
                let want: Vec<usize> = (0..2).filter(|&k| w.ready[k].len() < READY).collect();
                (std::mem::take(&mut w.retired), want)
            };
            // Released here, with no lock held.
            drop(retired);
            for kind in want {
                let Some(host) = crate::host::host() else {
                    // No host device (yet): ready ones come from elsewhere.
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                };
                crate::made::at(if kind == super::COPY { "copy command allocator" } else { "command allocator" }, 0);
                // SAFETY: plain object creation.
                match unsafe { host.device.CreateCommandAllocator::<ID3D12CommandAllocator>(KINDS[kind]) } {
                    Ok(a) => work().ready[kind].push(a),
                    Err(e) => {
                        tracing::warn!(error = %e, "command allocators: a spare could not be made; making ahead pauses");
                        std::thread::sleep(std::time::Duration::from_secs(5));
                    }
                }
            }
        }
    }
}

/// A thread's allocators for the frame, by kind, and its affine free pool.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; 2],
    home: Option<Arc<Home<Arc<Pooled>>>>,
}

fn drain_preserving_capacity<T>(items: &mut Vec<T>, mut consume: impl FnMut(T)) {
    for item in items.drain(..) {
        consume(item);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use super::{COPY, DIRECT, HOME_MOST, Home, drain_preserving_capacity, home_keeps};

    /// As vkd3d-proton recycles them: a new allocator allocates for every
    /// list; after a reset only lists past the most it has had open in a
    /// cycle allocate; it keeps at most 256.
    #[test]
    fn lists_allocate_command_buffers_only_past_those_recycled() {
        let b = super::Buffers::default();
        let open = |n: u32| (0..n).filter(|_| b.opening()).count();
        assert_eq!(open(3), 3, "a new allocator has none");
        b.reset();
        assert_eq!(open(2), 0);
        b.reset();
        assert_eq!(open(3), 0, "the unused one was kept");
        assert_eq!(open(2), 2);
        b.reset();
        assert_eq!(open(5), 0);
        assert_eq!(open(300), 300);
        b.reset();
        assert_eq!(open(256), 0);
        assert_eq!(open(1), 1, "at most 256 kept");
    }

    #[test]
    fn draining_allocators_keeps_the_per_kind_vector_allocation() {
        let mut allocators = Vec::with_capacity(8);
        allocators.extend([1, 2, 3]);
        let allocation = allocators.as_ptr();
        let capacity = allocators.capacity();
        let mut released = Vec::new();

        drain_preserving_capacity(&mut allocators, |allocator| released.push(allocator));

        assert_eq!(released, [1, 2, 3]);
        assert!(allocators.is_empty());
        assert_eq!(allocators.as_ptr(), allocation);
        assert_eq!(allocators.capacity(), capacity);
    }

    #[test]
    fn home_keeps_allocators_affine_per_thread_and_tracks_free_count() {
        let free_count = AtomicUsize::new(0);
        let heavy = Arc::new(Home::new());
        let light = Arc::new(Home::new());

        assert!(heavy.keep(DIRECT, "heavy-1", false, &free_count).is_none());
        assert!(heavy.keep(DIRECT, "heavy-2", false, &free_count).is_none());
        assert!(light.keep(DIRECT, "light-1", false, &free_count).is_none());
        assert!(light.keep(COPY, "light-copy", false, &free_count).is_none());
        assert_eq!(free_count.load(Relaxed), 4);

        assert_eq!(light.pop(DIRECT, &free_count), Some("light-1"));
        assert_eq!(light.pop(DIRECT, &free_count), None);
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-2"));
        assert_eq!(heavy.pop(DIRECT, &free_count), Some("heavy-1"));
        assert_eq!(light.pop(COPY, &free_count), Some("light-copy"));
        assert_eq!(free_count.load(Relaxed), 0);
    }

    /// A device, and its allocators and lists of the direct kind, kept in
    /// [`Pooled`]s of `home` as [`super::take`] makes them.
    struct Device {
        device: windows::Win32::Graphics::Direct3D12::ID3D12Device,
    }

    impl Device {
        fn new() -> Self {
            use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
            use windows::Win32::Graphics::Direct3D12::D3D12CreateDevice;
            let mut device = None;
            // SAFETY: plain device creation on the default adapter.
            unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice");
            Self { device: device.expect("a device") }
        }

        /// A new allocator in a thread's hands (`taken`), whose pool is `home`.
        fn pooled(&self, home: &Arc<Home<Arc<super::Pooled>>>) -> Arc<super::Pooled> {
            // SAFETY: plain object creation.
            let allocator = unsafe { self.device.CreateCommandAllocator(super::KINDS[DIRECT]) }.expect("an allocator");
            super::COUNTS[super::ALIVE].fetch_add(1, Relaxed);
            Arc::new(super::Pooled {
                allocator,
                kind: DIRECT,
                home: Arc::downgrade(home),
                state: super::State::new(true, 0),
                resets: std::sync::atomic::AtomicU64::new(0),
                buffers: super::Buffers::default(),
            })
        }

        /// A closed list.
        fn list(&self, on: &super::Pooled) -> windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList {
            use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;
            // SAFETY: plain object creation on an allocator no list records on.
            let list: ID3D12GraphicsCommandList =
                unsafe { self.device.CreateCommandList(0, super::KINDS[DIRECT], &on.allocator, None) }.expect("a list");
            // SAFETY: the list is recording.
            unsafe { list.Close() }.expect("closed");
            list
        }
    }

    /// Opens `list` on `pooled` as [`super::open_with`] does: the lease.
    fn open(pooled: &Arc<super::Pooled>, list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList) -> super::Lease {
        assert!(super::claim(pooled, 0), "no list records on it");
        let lease = super::Lease { pooled: pooled.clone(), recording: std::sync::atomic::AtomicBool::new(true) };
        // SAFETY: a closed list, onto an allocator no other list records on.
        unsafe { list.Reset(&lease.pooled.allocator, None) }.expect("the list's reset");
        lease
    }

    /// Waits until the jobs asked so far have run.
    fn jobs_done() {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::releaser::run_soon(move || tx.send(()).unwrap());
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the jobs ran");
    }

    /// An allocator let go while its reset is still to run is in no pool: a
    /// list opened meanwhile takes another ready one if its thread's pool has
    /// one, and otherwise has the pending reset run on its own thread first
    /// (it does not wait for the jobs thread, nor make a new allocator); the
    /// allocator is reset once, and takes lists again.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_list_opened_while_a_reset_is_pending_takes_a_ready_allocator_or_resets_it_first() {
        let d = Device::new();
        let home = Arc::new(Home::new());
        let held = super::HELD_AT_FREE.load(Relaxed);
        assert!(super::kept(DIRECT, &home).is_none(), "none kept, none pending: a new one is made");
        let first = d.pooled(&home);
        let list = d.list(&first);
        let lease = open(&first, &list);
        // SAFETY: the list is recording.
        unsafe { list.Close() }.expect("closed");
        lease.closed();
        // The jobs thread is kept busy, so the reset stays pending.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        crate::releaser::run_soon(move || {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(30));
        });
        // The frame moves on (as `Taken::let_go`), then the lease comes back.
        let mut taken = super::Taken { frame: 0, by_kind: [vec![first.clone()], Vec::new()], home: None };
        taken.let_go();
        drop(lease);
        assert_eq!(first.resets.load(Relaxed), 0, "pending");
        // A ready one in the pool is taken, the pending one left alone.
        let other = d.pooled(&home);
        other.state.set_taken(false);
        assert!(home.keep(DIRECT, other.clone(), false, &AtomicUsize::new(0)).is_none());
        let got = super::kept(DIRECT, &home).expect("the ready one");
        assert!(Arc::ptr_eq(&got, &other));
        assert_eq!(first.resets.load(Relaxed), 0, "still pending");
        got.state.set_taken(true);
        let lease = open(&got, &list);
        // SAFETY: the list is recording.
        unsafe { list.Close() }.expect("closed");
        lease.closed();
        drop(lease);
        // With none ready, the pending one is reset here and taken.
        let back = super::kept(DIRECT, &home).expect("the pending one, reset");
        assert!(Arc::ptr_eq(&back, &first));
        assert_eq!(first.resets.load(Relaxed), 1, "reset once");
        back.state.set_taken(true);
        let lease = open(&back, &list);
        // SAFETY: the list is recording.
        unsafe { list.Close() }.expect("closed");
        lease.closed();
        go.send(()).unwrap();
        jobs_done();
        assert_eq!(first.resets.load(Relaxed), 1, "the job found nothing left to reset");
        assert_eq!(super::HELD_AT_FREE.load(Relaxed), held);
        drop(lease);
    }


    /// Lists recorded on a thread's allocators while their leases come back
    /// on other threads and the frame turns: no reset runs while a list is
    /// recording on, or a thread holds, the allocator (vkd3d's Reset would
    /// fail on a recording list; `free` counts one held), and each allocator
    /// is back in its pool only after its reset.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn resets_off_the_thread_never_meet_a_recording_list() {
        const ROUNDS: usize = 3000;
        let d = Device::new();
        let home = Arc::new(Home::new());
        let held = super::HELD_AT_FREE.load(Relaxed);
        let (tx, rx) = std::sync::mpsc::channel::<super::Lease>();
        // Leases come back on other threads, a little later.
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let threads: Vec<_> = (0..3)
            .map(|i| {
                let rx = rx.clone();
                std::thread::spawn(move || {
                    loop {
                        let lease = rx.lock().unwrap().recv();
                        let Ok(lease) = lease else { return };
                        for _ in 0..(i * 200) {
                            std::hint::spin_loop();
                        }
                        drop(lease);
                    }
                })
            })
            .collect();
        let mut taken = super::Taken { frame: 0, by_kind: [Vec::new(), Vec::new()], home: None };
        let lists: Vec<_> = {
            let p = d.pooled(&home);
            let l = (0..4).map(|_| d.list(&p)).collect();
            taken.by_kind[DIRECT].push(p);
            l
        };
        let mut made = 1;
        for round in 0..ROUNDS {
            if round % 5 == 4 {
                // The frame turns: every allocator of the thread let go.
                taken.let_go();
            }
            let list = &lists[round % lists.len()];
            // As `open_with`: one of the thread's, its pool's, or a new one.
            let p = if let Some(p) = taken.by_kind[DIRECT].iter().find(|p| p.state.now() & super::RECORDING == 0).cloned() {
                p
            } else {
                let p = match super::kept(DIRECT, &home) {
                    Some(p) => {
                        assert!(p.resets.load(Relaxed) > 0, "pooled only after its reset");
                        p.state.set_taken(true);
                        p
                    }
                    None => {
                        made += 1;
                        d.pooled(&home)
                    }
                };
                taken.by_kind[DIRECT].push(p.clone());
                p
            };
            let lease = open(&p, list);
            // SAFETY: the list is recording.
            unsafe {
                list.Close().expect("closed");
            }
            lease.closed();
            tx.send(lease).unwrap();
        }
        drop(tx);
        for t in threads {
            t.join().unwrap();
        }
        taken.let_go();
        jobs_done();
        assert_eq!(super::HELD_AT_FREE.load(Relaxed), held, "no allocator reset while held");
        assert!(made < ROUNDS / 10, "allocators came back to the pool and were taken again ({made} made)");
    }

    #[test]
    fn a_bounded_allocator_takes_lists_up_to_its_most_between_resets() {
        use super::{LISTS_PER_RESET, takes_another};
        for lists in 0..LISTS_PER_RESET {
            assert!(takes_another(lists, true));
        }
        assert!(!takes_another(LISTS_PER_RESET, true), "full until its reset");
        assert!(takes_another(LISTS_PER_RESET, false), "unbounded: no most");
        assert!(takes_another(0, true), "reset: takes lists again");
    }

    /// A real device (vkd3d-proton under Wine): where allocators are bounded,
    /// one is reused after any number of resets (never replaced), its lists
    /// since the reset start again at 0; one unused `IDLE_FRAMES` frames at
    /// the bottom of its pool is let go and released on the spares' thread;
    /// a recently used one stays.
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn bounded_allocators_are_reused_and_let_go_idle() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12CommandAllocator, ID3D12Device};

        use super::{ALIVE, COUNTS, FREE_COUNT, IDLE_FRAMES, IDLE_GONE, KINDS, LISTS_PER_RESET, Pooled, REFRESH, State, free, spares};

        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain device creation on the default adapter.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice");
        let device = device.expect("a device");
        // SAFETY: plain object creation.
        let make = || unsafe { device.CreateCommandAllocator::<ID3D12CommandAllocator>(KINDS[DIRECT]) }.expect("an allocator");
        REFRESH.store(2, Relaxed);
        let home = Arc::new(Home::new());
        let pooled = |frame: u64| {
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            Arc::new(Pooled {
                allocator: make(),
                kind: DIRECT,
                home: Arc::downgrade(&home),
                state: State::new(false, frame),
                resets: std::sync::atomic::AtomicU64::new(0),
                buffers: super::Buffers::default(),
            })
        };
        let first = pooled(0);
        let first_raw = first.allocator.clone();
        first.buffers.opened.store(LISTS_PER_RESET, Relaxed);
        free(first);
        for _ in 0..100 {
            let p = home.pop(DIRECT, &FREE_COUNT).expect("back in its pool");
            assert_eq!(p.allocator, first_raw, "reused, never replaced");
            assert_eq!(p.buffers.lists(), 0, "its lists start again at its reset");
            p.buffers.opened.store(7, Relaxed);
            free(p);
        }
        let p = home.pop(DIRECT, &FREE_COUNT).expect("back in its pool");
        // Idle: the bottom one, unused since frame 0, goes at frame IDLE_FRAMES + 1;
        // one used at that frame stays.
        assert!(home.keep(DIRECT, pooled(0), false, &FREE_COUNT).is_none());
        lock_frame(&home, 0);
        p.state.frame.store(IDLE_FRAMES + 1, Relaxed);
        assert!(home.keep(DIRECT, p, false, &FREE_COUNT).is_none());
        let gone = IDLE_GONE.load(Relaxed);
        home.let_go_idle(DIRECT, IDLE_FRAMES + 1, &FREE_COUNT);
        assert_eq!(IDLE_GONE.load(Relaxed), gone + 1);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while spares::retired_waiting() > 0 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(spares::retired_waiting(), 0, "released on the spares' thread");
        let left = home.pop(DIRECT, &FREE_COUNT).expect("the used one stays");
        assert_eq!(left.allocator, first_raw);
        assert!(home.pop(DIRECT, &FREE_COUNT).is_none());
        assert!(home.keep(DIRECT, left, false, &FREE_COUNT).is_none());
        // Recently used (frame IDLE_FRAMES + 1): not let go.
        home.let_go_idle(DIRECT, IDLE_FRAMES + 2, &FREE_COUNT);
        assert_eq!(IDLE_GONE.load(Relaxed), gone + 1);
        REFRESH.store(0, Relaxed);
    }

    fn lock_frame(home: &Home<Arc<super::Pooled>>, frame: u64) {
        let by_kind = home.by_kind.lock().unwrap();
        for p in &by_kind[DIRECT] {
            p.state.frame.store(frame, Relaxed);
        }
    }

    #[test]
    fn dropping_home_drains_buffered_items_and_invalidates_weak_return() {
        let free_count = AtomicUsize::new(0);
        let home = Arc::new(Home::new());
        let weak = Arc::downgrade(&home);

        assert!(home.keep(DIRECT, 10u32, false, &free_count).is_none());
        assert!(home.keep(COPY, 20u32, false, &free_count).is_none());
        assert_eq!(free_count.load(Relaxed), 2);

        let drained = home.drain_all(&free_count);
        assert_eq!(drained, [10, 20]);
        assert_eq!(free_count.load(Relaxed), 0);

        drop(home);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn home_keeps_below_its_most_and_always_where_command_memory_is_kept() {
        assert!(home_keeps(0, false));
        assert!(home_keeps(HOME_MOST - 1, false), "the last place below the most");
        assert!(!home_keeps(HOME_MOST, false), "full");
        assert!(!home_keeps(HOME_MOST + 600, false), "a startup burst");
        assert!(home_keeps(HOME_MOST, true), "command memory kept: no most");
        assert!(home_keeps(HOME_MOST + 600, true));
    }

    #[test]
    fn home_gives_back_what_it_does_not_keep_per_kind() {
        let free_count = AtomicUsize::new(0);
        let home = Home::new();
        for i in 0..HOME_MOST {
            assert!(home.keep(DIRECT, i, false, &free_count).is_none(), "kept below the most: {i}");
        }
        // Past the most, the very allocator given back comes back out to be
        // dropped, and the count of free ones stays at the most.
        assert_eq!(home.keep(DIRECT, 1000, false, &free_count), Some(1000));
        assert_eq!(home.keep(DIRECT, 1001, false, &free_count), Some(1001));
        assert_eq!(free_count.load(Relaxed), HOME_MOST);
        // The other kind has a most of its own.
        assert!(home.keep(COPY, 2000, false, &free_count).is_none(), "copy allocators: their own most");
        assert_eq!(free_count.load(Relaxed), HOME_MOST + 1);
        // What was kept comes out last first; nothing given back is in it.
        assert_eq!(home.pop(DIRECT, &free_count), Some(HOME_MOST - 1));
        let mut rest = Vec::new();
        while let Some(item) = home.pop(DIRECT, &free_count) {
            rest.push(item);
        }
        assert_eq!(rest.len(), HOME_MOST - 1);
        assert!(rest.iter().all(|&item| item < HOME_MOST), "a dropped allocator came back: {rest:?}");
        // A place freed by a pop is taken again.
        assert!(home.keep(DIRECT, 3000, false, &free_count).is_none());
        assert_eq!(home.pop(COPY, &free_count), Some(2000));
        assert_eq!(home.pop(DIRECT, &free_count), Some(3000));
        assert_eq!(free_count.load(Relaxed), 0);
    }

    #[test]
    fn home_keeps_every_allocator_where_command_memory_is_never_released() {
        let free_count = AtomicUsize::new(0);
        let home = Home::new();
        let burst = HOME_MOST * 4;
        for i in 0..burst {
            assert!(home.keep(DIRECT, i, true, &free_count).is_none(), "dropped with command memory kept: {i}");
        }
        assert_eq!(free_count.load(Relaxed), burst);
        assert_eq!(home.drain_all(&free_count).len(), burst);
        assert_eq!(free_count.load(Relaxed), 0);
    }
}

impl Taken {
    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for kind in &mut self.by_kind {
            drain_preserving_capacity(kind, |pooled| {
                if pooled.state.let_go() {
                    free_later(pooled);
                }
            });
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
        if let Some(home) = self.home.take() {
            drop(home.drain_all(&FREE_COUNT));
        }
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const {
        RefCell::new(Taken { frame: 0, by_kind: [Vec::new(), Vec::new()], home: None })
    };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave.
fn open_with<T>(
    kind: usize,
    with: impl FnOnce(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = if per_list() {
        let p = take(kind, false, None)?;
        claim(&p, frame);
        p
    } else {
        TAKEN
            .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
                let mut taken = taken.borrow_mut();
                if taken.frame != frame {
                    taken.let_go();
                    taken.frame = frame;
                }
                let found = taken.by_kind[kind].iter().find(|p| claim(p, frame)).cloned();
                match found {
                    Some(p) => Ok(p),
                    None => {
                        let home = taken.home.get_or_insert_with(|| Arc::new(Home::new())).clone();
                        let p = take(kind, true, Some(&home))?;
                        claim(&p, frame);
                        taken.by_kind[kind].push(p.clone());
                        Ok(p)
                    }
                }
            })
            .unwrap_or_else(|_| {
                // The thread is ending: one allocator for this list alone.
                let p = take(kind, false, None)?;
                claim(&p, frame);
                Ok(p)
            })?
    };
    let lease = Lease { pooled, recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let made = {
        // The host driver's part, apart by whether it allocates a command buffer.
        let _place = crate::submitzones::enter(if lease.pooled.buffers.opening() {
            crate::submitzones::Place::OpenAllocating
        } else {
            crate::submitzones::Place::OpenRecycled
        });
        with(&lease.pooled.allocator)?
    };
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it
/// and it takes another ([`takes_another`]). (Its lists change only while a
/// list records on it, or at its reset, when no thread holds it: so no other
/// claim moves them between the test and the claim.)
fn claim(pooled: &Pooled, frame: u64) -> bool {
    if !takes_another(pooled.buffers.lists(), refresh()) || !pooled.state.claim() {
        return false;
    }
    if pooled.state.frame.swap(frame, Relaxed) != frame {
        COUNTS[USED].fetch_add(1, Relaxed);
    }
    true
}

/// A reset allocator of `kind`, kept in this thread's [`Home`] pool or made,
/// taken by a thread (`taken`) or by one list alone.
fn take(kind: usize, taken: bool, home: Option<&Arc<Home<Arc<Pooled>>>>) -> windows::core::Result<Arc<Pooled>> {
    let kept = home.and_then(|h| kept(kind, h));
    if let Some(h) = home
        && refresh()
    {
        h.let_go_idle(kind, crate::queue::presented(), &FREE_COUNT);
    }
    let pooled = match kept {
        Some(p) => p,
        None => {
            // One the spares' thread made ahead (making one takes
            // milliseconds), or made here.
            let allocator = match spares::take(kind) {
                Some(allocator) => allocator,
                None => {
                    let Some(host) = crate::host::host() else {
                        return Err(windows::core::Error::empty());
                    };
                    crate::made::at(if kind == COPY { "copy command allocator" } else { "command allocator" }, 0);
                    // SAFETY: plain object creation.
                    unsafe { host.device.CreateCommandAllocator::<ID3D12CommandAllocator>(KINDS[kind]) }?
                }
            };
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            Arc::new(Pooled {
                allocator,
                kind,
                home: home.map(Arc::downgrade).unwrap_or_default(),
                state: State::default(),
                resets: AtomicU64::new(0),
                buffers: Buffers::default(),
            })
        }
    };
    pooled.state.set_taken(taken);
    Ok(pooled)
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { device.CreateCommandList(0, KINDS[kind], allocator, None) })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    // SAFETY: plain object creation.
    unsafe { device.cast::<ID3D12Device4>()?.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) }
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
const DROPPED: usize = 5;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]), reset allocators dropped as their thread's pool kept
/// [`HOME_MOST`] of their kind ([`free`]); and allocators alive.
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): untouched host lists skipped without
/// submission (`crate::host::HostList::untouched`: no draw, dispatch, copy,
/// clear, texture state, barrier, or bottom-of-pipe write).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// An untouched host list with no work was skipped without submission (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn skipped_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped, dropped] =
        [USED, RESET, LISTS, SKIPPED, DROPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = FREE_COUNT.load(Relaxed);
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists skipped as untouched (no work or barriers) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    tracing::debug!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free, {} let go idle since the start, {:.1} reset and \
         dropped as their thread kept {HOME_MOST} of their kind; host lists not sent as they held nothing {:.1}{untouched}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        IDLE_GONE.load(Relaxed),
        dropped as f64 / frames,
        skipped as f64 / frames,
    );
}

/// For the layer's memory line (`crate::hostmem`): the allocators alive,
/// and those let go idle since the start, where they are bounded.
pub(crate) fn line() -> String {
    if REFRESH.load(Relaxed) != 2 {
        return String::new();
    }
    format!(
        "; command allocators (LARP_ALLOCATOR_REFRESH): {} alive, {} let go idle since the start, \
         holding {} command buffers",
        COUNTS[ALIVE].load(Relaxed),
        IDLE_GONE.load(Relaxed),
        BUFFERS_HELD.load(Relaxed)
    )
}

#[cfg(test)]
mod state_tests {
    use super::{LEASES, RECORDING, State, BY_THREAD};

    #[test]
    fn a_claim_takes_a_lease_and_waits_for_the_close() {
        let s = State::new(true, 0);
        assert!(s.claim());
        assert!(!s.claim(), "one list records on it at a time");
        s.closed();
        assert!(s.claim(), "closed, it takes another list");
        assert_eq!(s.now() & LEASES, 2);
        assert!(!s.returned(true), "a lease is still out");
        assert!(!s.returned(false), "taken by its thread");
        assert_eq!(s.now(), BY_THREAD);
        assert!(s.let_go(), "no lease out: let go");
        assert_eq!(s.now(), 0);
    }

    #[test]
    fn the_last_lease_lets_go_of_one_no_thread_holds() {
        let s = State::new(true, 0);
        assert!(s.claim());
        assert!(!s.let_go(), "a lease is out");
        assert_eq!(s.now(), RECORDING | 1);
        assert!(s.returned(true));
        assert_eq!(s.now(), 0);
    }

    #[test]
    fn a_lease_coming_back_while_its_thread_lets_go_frees_once() {
        for _ in 0..2000 {
            let s = State::new(true, 0);
            assert!(s.claim());
            s.closed();
            let frees = std::sync::atomic::AtomicU32::new(0);
            std::thread::scope(|t| {
                t.spawn(|| {
                    if s.returned(false) {
                        frees.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                });
                t.spawn(|| {
                    if s.let_go() {
                        frees.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            });
            assert_eq!(frees.into_inner(), 1);
            assert_eq!(s.now(), 0);
        }
    }
}
