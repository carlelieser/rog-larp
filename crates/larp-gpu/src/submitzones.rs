//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//!
//! With `LARP_CARD_TIMES` on ([`crate::cardzones::times`]) the same places
//! and stages are also timed on the CPU without the profiler ([`report`]):
//! each one's own time, a place entered inside a stage or place pausing
//! it, summed per frame for the report.

use std::cell::{Cell, RefCell};
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
    // Inside `texture_send`.
    /// `mips_send`: the streamed mip handles' copies and slots.
    MipsSend,
    /// `texture_drain`: what the texture events queued.
    TextureDrain,
    /// The held slots due again (`descriptor::mirror_now`).
    MirrorDue,
    /// The lingering slots of released textures made null.
    Lingered,
    // Inside the per-list stage after the steps (`Preludes`).
    /// A list's named textures into the execution scopes.
    Scopes,
    /// `layouts_submitted`: a list's barrier layouts applied.
    Layouts,
    /// `copyback::behind`: the copy-back list behind the runs.
    CopyBack,
    // The title's list close and reset, on its recording threads.
    /// A title list's `Close`, outside its parts below.
    ListClose,
    /// `barriers::flush` at a close.
    CloseBarriers,
    /// The fills held for the close (`fillclose`).
    CloseFills,
    /// The host list's own `Close`.
    CloseHost,
    /// A title list's `Reset`, outside its parts below.
    ListReset,
    /// `HostList::clear` at a reset.
    ResetClear,
    /// The host list opened on an allocator.
    ResetOpen,
    /// The host list's Reset where the host driver allocates a command buffer (none recycled on the allocator).
    OpenAllocating,
    /// The host list's Reset onto a recycled command buffer.
    OpenRecycled,
    // The title's ExecuteCommandLists outside the submissions.
    /// `sendprep`: the signals, the lists' weight and summaries, the plan.
    Weigh,
    /// `list::detach`: the title lists' host sides taken.
    Detach,
    /// `list::detach`: the closed host list put in the title list's place.
    DetachSpare,
    /// `list::detach`: the host list marked as run again or not.
    DetachMark,
    /// `list::detach`: the recording's uploads and state taken, a spare state put back.
    DetachState,
    /// `queue::submit_cut`: the lists that may run at once, and the upscaler's note.
    CutScan,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

/// The places and stages, in [`Place`] order, as the CPU report names them.
const NAMES: [&str; PLACES] = [
    "submit: the submission lock",
    "submit: plan_card_order",
    "submit: late_blocked",
    "submit: sweep",
    "submit: make_waiting",
    "submit: the write-watch asking",
    "submit: steps (copies, refreshes, fills)",
    "submit: preludes",
    "submit: flushes",
    "submit: snapshots",
    "submit: pieces_send",
    "submit: texture_send",
    "submit: small_send",
    "submit: card_before",
    "submit: execute and signal",
    "submit: after the send",
    "submit: waited-for submission",
    "the title's ExecuteCommandLists, outside the rest",
    "execute_late: join the line",
    "execute_late: the wait under 256 lists",
    "land: lists reset",
    "release_held",
    "the title's present, outside the rest",
    "the title's queue Signal",
    "the title's queue Wait",
    "frame event wait",
    "texture_send: mips_send",
    "texture_send: texture_drain",
    "texture_send: held slots due",
    "texture_send: lingering slots nulled",
    "preludes: named textures into the scopes",
    "preludes: layouts_submitted",
    "preludes: the copy-back behind the runs",
    "list close: the rest",
    "list close: barriers flushed",
    "list close: the fills held for it",
    "list close: the host Close",
    "list reset: the rest",
    "list reset: what it kept cleared",
    "list reset: the host list opened",
    "list reset: onto a newly allocated command buffer",
    "list reset: onto a recycled command buffer",
    "sendprep: weighing and planning",
    "the title lists detached",
    "detach: a spare host list",
    "detach: the repeat mark",
    "detach: the recording taken",
    "the title's submission cut",
];

/// The places and stages there are.
const PLACES: usize = 48;

/// Per place or stage ([`NAMES`]): microseconds of its own, and times entered.
static OWN: [[std::sync::atomic::AtomicU64; 2]; PLACES] =
    [const { [std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)] }; PLACES];

thread_local! {
    /// The CPU timing's open places, innermost last: each one's place or
    /// current stage and when its own time last began.
    static TIMED: RefCell<Vec<(Place, std::time::Instant)>> = const { RefCell::new(Vec::new()) };
}

/// Adds the own time of the innermost open place up to `now`.
fn charge(open: &mut [(Place, std::time::Instant)], now: std::time::Instant) {
    if let Some((place, since)) = open.last_mut() {
        let us = now.saturating_duration_since(*since).as_micros() as u64;
        OWN[*place as usize][0].fetch_add(us, std::sync::atomic::Ordering::Relaxed);
        *since = now;
    }
}

/// Opens `place` for the CPU timing (inside whatever is open): true when timed.
fn time_open(place: Place) -> bool {
    if !crate::cardzones::cpu_times() {
        return false;
    }
    time_open_at(place, std::time::Instant::now());
    true
}

fn time_open_at(place: Place, now: std::time::Instant) {
    TIMED.with(|t| {
        let mut t = t.borrow_mut();
        charge(&mut t, now);
        OWN[place as usize][1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        t.push((place, now));
    });
}

/// Closes the innermost timed place; what it interrupted goes on from now.
fn time_close() {
    time_close_at(std::time::Instant::now());
}

fn time_close_at(now: std::time::Instant) {
    TIMED.with(|t| {
        let mut t = t.borrow_mut();
        charge(&mut t, now);
        t.pop();
        if let Some((_, since)) = t.last_mut() {
            *since = now;
        }
    });
}

/// The innermost timed place moves on to stage `place` (`to`).
fn time_to(place: Place) {
    if !crate::cardzones::cpu_times() {
        return;
    }
    time_to_at(place, std::time::Instant::now());
}

fn time_to_at(place: Place, now: std::time::Instant) {
    TIMED.with(|t| {
        let mut t = t.borrow_mut();
        if t.is_empty() {
            return;
        }
        charge(&mut t, now);
        OWN[place as usize][1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(last) = t.last_mut() {
            last.0 = place;
        }
    });
}

/// Prelude lists recorded since the last report (`HostList::prelude`).
static PRELUDES_MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A list's prelude list was recorded.
pub(crate) fn prelude_recorded() {
    PRELUDES_MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The report's line of the CPU timing (`LARP_CARD_TIMES`), per frame over
/// `frames` frames: each place's and stage's own ms and how often it began,
/// heaviest first.
pub(crate) fn report(frames: f64) {
    if !crate::cardzones::cpu_times() || frames <= 0.0 {
        return;
    }
    let mut rows: Vec<(u64, u64, &str)> = OWN
        .iter()
        .zip(NAMES)
        .map(|(c, name)| {
            let [us, n] = c.each_ref().map(|x| x.swap(0, std::sync::atomic::Ordering::Relaxed));
            (us, n, name)
        })
        .filter(|&(us, n, _)| us > 0 || n > 0)
        .collect();
    let preludes = PRELUDES_MADE.swap(0, std::sync::atomic::Ordering::Relaxed);
    let left = crate::fillclose::take_left_at_close();
    if rows.is_empty() {
        return;
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    let total: u64 = rows.iter().map(|r| r.0).sum();
    let parts: Vec<String> = rows
        .iter()
        .map(|&(us, n, name)| format!("{name} {:.3} ({:.1})", us as f64 / 1e3 / frames, n as f64 / frames))
        .collect();
    tracing::info!(
        "the layer's submit path on the CPU (LARP_CARD_TIMES), per frame over {frames:.0} frames, each place's own ms \
         (times begun a frame), {:.3} ms in all, {:.2} prelude lists recorded a frame, {:.2} held fills a close \
         left to the submission a frame (their source being remapped): {}",
        total as f64 / 1e3 / frames,
        preludes as f64 / frames,
        left as f64 / frames,
        parts.join("; ")
    );
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
    /// Whether the innermost enclosing [`Opened`] owns [`STAGE`] transitions.
    static OWNED: Cell<bool> = const { Cell::new(false) };
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
        Place::MipsSend => at!("texture_send: mips_send"),
        Place::TextureDrain => at!("texture_send: texture_drain"),
        Place::MirrorDue => at!("texture_send: held slots due"),
        Place::Lingered => at!("texture_send: lingering slots nulled"),
        Place::Scopes => at!("preludes: named textures into the scopes"),
        Place::Layouts => at!("preludes: layouts_submitted"),
        Place::CopyBack => at!("preludes: the copy-back behind the runs"),
        Place::ListClose => at!("list close: the rest"),
        Place::CloseBarriers => at!("list close: barriers flushed"),
        Place::CloseFills => at!("list close: the fills held for it"),
        Place::CloseHost => at!("list close: the host Close"),
        Place::ListReset => at!("list reset: the rest"),
        Place::ResetClear => at!("list reset: what it kept cleared"),
        Place::ResetOpen => at!("list reset: the host list opened"),
        Place::OpenAllocating => at!("list reset: onto a newly allocated command buffer"),
        Place::OpenRecycled => at!("list reset: onto a recycled command buffer"),
        Place::Weigh => at!("sendprep: weighing and planning"),
        Place::Detach => at!("the title lists detached"),
        Place::DetachSpare => at!("detach: a spare host list"),
        Place::DetachMark => at!("detach: the repeat mark"),
        Place::DetachState => at!("detach: the recording taken"),
        Place::CutScan => at!("the title's submission cut"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    /// Open in the CPU timing ([`time_open`]).
    timed: bool,
    zone: Option<Zone>,
    outer: Option<Zone>,
    owns: bool,
    prev_owned: bool,
}

fn enter_if(connected: bool, open: impl FnOnce() -> Zone) -> Opened {
    if !larp_tracy::ON {
        return Opened { timed: false, zone: None, outer: None, owns: false, prev_owned: false };
    }
    if !connected {
        let prev_owned = OWNED.with(|o| o.get() && o.replace(false));
        return Opened { timed: false, zone: None, outer: None, owns: false, prev_owned };
    }
    let prev_owned = OWNED.with(|o| o.replace(true));
    let zone = open();
    let outer = STAGE.with(|s| s.take());
    Opened { timed: false, zone: Some(zone), outer, owns: true, prev_owned }
}

fn submission_if(connected: bool, open_sub: impl FnOnce() -> Zone, open_lock: impl FnOnce() -> Zone) -> Opened {
    if !larp_tracy::ON {
        return Opened { timed: false, zone: None, outer: None, owns: false, prev_owned: false };
    }
    if !connected {
        let prev_owned = OWNED.with(|o| o.get() && o.replace(false));
        return Opened { timed: false, zone: None, outer: None, owns: false, prev_owned };
    }
    let prev_owned = OWNED.with(|o| o.replace(true));
    let zone = open_sub();
    let lock = open_lock();
    let outer = STAGE.with(|s| s.replace(Some(lock)));
    Opened { timed: false, zone: Some(zone), outer, owns: true, prev_owned }
}

fn to_if(connected: bool, open: impl FnOnce() -> Zone) {
    if !larp_tracy::ON || !OWNED.with(Cell::get) {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    if connected {
        let next = open();
        STAGE.with(|s| *s.borrow_mut() = Some(next));
    }
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    let timed = time_open(place);
    let mut opened = if larp_tracy::ON {
        enter_if(larp_tracy::connected(), || of(place))
    } else {
        Opened { timed: false, zone: None, outer: None, owns: false, prev_owned: false }
    };
    opened.timed = timed;
    opened
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    let timed = time_open(Place::Lock);
    let mut opened = if larp_tracy::ON {
        submission_if(larp_tracy::connected(), || larp_tracy::zone!("submission"), || of(Place::Lock))
    } else {
        Opened { timed: false, zone: None, outer: None, owns: false, prev_owned: false }
    };
    opened.timed = timed;
    opened
}

impl Drop for Opened {
    fn drop(&mut self) {
        if self.timed {
            time_close();
        }
        if !larp_tracy::ON || (!self.owns && !self.prev_owned) {
            return;
        }
        if self.owns {
            // Its last stage, then itself, then the stage it interrupted
            // goes on: zones end in the order they began.
            drop(STAGE.with(|s| s.take()));
            drop(self.zone.take());
            let outer = self.outer.take();
            STAGE.with(|s| *s.borrow_mut() = outer);
        }
        OWNED.set(self.prev_owned);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    time_to(place);
    if !larp_tracy::ON {
        return;
    }
    to_if(larp_tracy::connected(), || of(place));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Each place's own time: a stage runs until the next, a place entered inside it pauses
    /// it, and what it interrupted goes on after it.
    #[test]
    fn the_cpu_timing_gives_each_place_and_stage_its_own_time() {
        use std::sync::atomic::Ordering::Relaxed;
        use std::time::{Duration, Instant};
        let own = |p: Place| OWN[p as usize].each_ref().map(|c| c.swap(0, Relaxed));
        for p in [Place::Lock, Place::Steps, Place::Execute, Place::Land, Place::Queue] {
            own(p);
        }
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        time_open_at(Place::Queue, at(0)); // the title's call
        time_open_at(Place::Lock, at(1)); // a submission inside it
        time_to_at(Place::Steps, at(3));
        time_open_at(Place::Land, at(4)); // a place inside the steps
        time_close_at(at(7));
        time_to_at(Place::Execute, at(9));
        time_close_at(at(10)); // the submission ends
        time_close_at(at(12)); // the call returns
        assert_eq!(own(Place::Queue), [1_000 + 2_000, 1]);
        assert_eq!(own(Place::Lock), [2_000, 1]);
        assert_eq!(own(Place::Steps), [1_000 + 2_000, 1]);
        assert_eq!(own(Place::Land), [3_000, 1]);
        assert_eq!(own(Place::Execute), [1_000, 1]);
        assert!(TIMED.with(|t| t.borrow().is_empty()));
        // a stage with nothing open is not counted
        time_to_at(Place::Steps, at(13));
        assert_eq!(own(Place::Steps), [0, 0]);
    }

    fn stage_some() -> bool {
        STAGE.with(|s| s.borrow().is_some())
    }

    #[test]
    fn connect_mid_submission_leaves_stage_empty_without_borrowing() {
        if !larp_tracy::ON {
            let opened = submission();
            assert!(!opened.owns && !opened.prev_owned && opened.zone.is_none());
            return;
        }
        STAGE.with(|s| {
            let _borrowed = s.borrow_mut();
            let opened = submission_if(false, || panic!("sub"), || panic!("lock"));
            assert!(!opened.owns && !opened.prev_owned);
            assert!(opened.zone.is_none() && opened.outer.is_none());
            assert!(!OWNED.with(Cell::get));

            to_if(true, || panic!("must not open stage without owning scope"));
            assert!(!OWNED.with(Cell::get));

            let inner = enter_if(false, || panic!("enter"));
            assert!(!inner.owns && !inner.prev_owned);
            drop(inner);
            drop(opened);
            assert!(!OWNED.with(Cell::get));
        });
    }

    #[test]
    fn disconnect_mid_submission_drops_stale_stage_and_cleans_on_drop() {
        if !larp_tracy::ON {
            return;
        }
        let opens = Cell::new(0usize);
        let opened = submission_if(
            true,
            || {
                opens.set(opens.get() + 1);
                Zone::off()
            },
            || {
                opens.set(opens.get() + 1);
                Zone::off()
            },
        );
        assert_eq!(opens.get(), 2);
        assert!(opened.owns && !opened.prev_owned && opened.zone.is_some());
        assert!(OWNED.with(Cell::get) && stage_some());

        to_if(false, || panic!("must not open stage while disconnected"));
        assert!(!stage_some(), "stale stage must be dropped on disconnect");
        assert!(OWNED.with(Cell::get));

        drop(opened);
        assert!(!OWNED.with(Cell::get) && !stage_some());

        // Also clean up if drop occurs directly after disconnect without another `to`.
        let direct = submission_if(true, Zone::off, Zone::off);
        assert!(stage_some() && OWNED.with(Cell::get));
        drop(direct);
        assert!(!stage_some() && !OWNED.with(Cell::get));
    }

    #[test]
    fn nested_disconnect_and_reconnect_preserves_outer_stage() {
        if !larp_tracy::ON {
            return;
        }
        let outer = submission_if(true, Zone::off, Zone::off);
        assert!(stage_some() && OWNED.with(Cell::get));

        let disconnected_inner = enter_if(false, || panic!("must not open while disconnected"));
        assert!(!disconnected_inner.owns && disconnected_inner.prev_owned);
        assert!(!OWNED.with(Cell::get) && stage_some());

        // Reconnect inside the non-owning inner scope must not touch outer's STAGE.
        to_if(true, || panic!("non-owning scope must not replace outer stage"));
        assert!(!OWNED.with(Cell::get) && stage_some());

        // Even a new connected inner scope inside the disconnected one restores cleanly.
        let nested_connected = enter_if(true, Zone::off);
        assert!(nested_connected.owns && !nested_connected.prev_owned);
        assert!(nested_connected.outer.is_some() && !stage_some());
        assert!(OWNED.with(Cell::get));
        to_if(true, Zone::off);
        assert!(stage_some());
        drop(nested_connected);
        assert!(!OWNED.with(Cell::get) && stage_some());

        drop(disconnected_inner);
        assert!(OWNED.with(Cell::get) && stage_some());

        let mut outer_to_called = false;
        to_if(true, || {
            outer_to_called = true;
            Zone::off()
        });
        assert!(outer_to_called && stage_some());

        drop(outer);
        assert!(!OWNED.with(Cell::get) && !stage_some());
    }
}
