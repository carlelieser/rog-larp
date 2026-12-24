//! Scheduling of the title's parallel recording tasks: on by default on the
//! supported retail build, `LARP_REA_SCHED=0` (or `off`, `false`, `no`)
//! leaves the title's own order.
//!
//! The worker ring keeps the title's order of task records; a reorder moves
//! the tasks between the queued records ([`Identity`]) and puts them back
//! before submission. The render list establishes command list submission
//! order, so only adjacent split parts are inserted there.

use std::cell::Cell;
use std::ffi::OsStr;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, OnceLock};

mod patches;
#[cfg(test)]
mod tests;

pub(super) use patches::{place, run};

const SWITCH: &str = "LARP_REA_SCHED";
const LIGHT: usize = 0x015B_4AA0;
const WATER: usize = 0x0125_8AD0;

/// On unless the switch says off; a value that is none of the words warns
/// and leaves it on.
fn enabled(value: Option<&OsStr>) -> bool {
    !matches!(
        larp_core::switch::word_in(SWITCH, value, &["1", "on", "true", "yes", "0", "off", "false", "no"]),
        Some("0" | "off" | "false" | "no")
    )
}

fn supported(hash: &str, run: usize) -> bool {
    hash.eq_ignore_ascii_case("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
        && run == 0x043C_38A0
}

pub(super) fn requested(hash: &str, run: usize) -> bool {
    supported(hash, run) && enabled(std::env::var_os(SWITCH).as_deref())
}

// The title starts after installation. Only the image address itself is
// shared here, including with the aligned x64 load in the call thunks.
static IMAGE: AtomicUsize = AtomicUsize::new(0);

pub(super) fn activate(base: usize) {
    IMAGE.store(base, Ordering::Relaxed);
    tracing::info!("recording threads: dynamic scheduling and lighting/water splits enabled");
}

fn image() -> usize {
    IMAGE.load(Ordering::Relaxed)
}

fn ema(old: u32, sample: u128) -> u32 {
    let us = sample.min(50_000) as u32;
    if old == 0 { us } else { (7 * old + us) / 8 }
}

#[derive(Clone, Copy, Default, Debug)]
struct Job {
    task: usize,
    us: u32,
    ready: bool,
}

/// What the title writes into a task's record as it queues it
/// (title+0x55CC030) and what the task leaves there: its phase (+0x00), the
/// phase's id (+0x08), its recorded command list (+0x10, written as it
/// ends, title+0x43C4606) and its place in the frame's order (+0x2C, one
/// more for each task queued). The rest of a record belongs to its slot:
/// the slot's event (+0x18), and the ended flag, rank and block word
/// (+0x20, +0x24, +0x28) by which the title budgets its recording blocks.
///
/// The title gives ranks, and with them blocks, by slot: a slot's rank is
/// the number of unended slots before it (set as it is queued, one fewer
/// as each of those ends, title+0x4DEB5A0), its budget that rank's (42, 32,
/// 25, 19, 15, 13, 11, 9 on the test scene; none past the one per worker),
/// and past it a task borrows from a shared count of spares and sleeps
/// once that is out. Its workers take slots in order, so every running task
/// is at a budgeted rank. Reordering the queue itself ran tasks from far
/// slots on the spares alone; they drained them, every worker slept at
/// ranks 8-37, nothing ended and the title's watchdog ended the run (the
/// world-load stalls of 12-23). So the queue keeps the title's order of
/// slots and a reorder moves the tasks between the queued slots instead: a
/// task taken ahead runs in the head slot with its rank and budget. The
/// render thread then submits each slot's list in slot order (title+0x43C3D41),
/// so before it submits a slot the task of that place in the frame's order
/// goes back into it ([`settle`]).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Identity {
    phase: usize,
    id: u32,
    list: usize,
    seq: u32,
}

/// After a reorder of the queued slots `before` into `after`, the task
/// each slot gets: slot `before[i]` takes the task that was in `after[i]`.
/// The queue then goes back to `before`.
fn carry(before: &[usize], after: &[usize], get: impl Fn(usize) -> Identity, mut set: impl FnMut(usize, Identity)) -> bool {
    debug_assert_eq!(before.len(), after.len());
    let mut taken = [Identity::default(); CAP];
    for (t, &slot) in taken.iter_mut().zip(after) {
        *t = get(slot);
    }
    let mut moved = false;
    for ((&slot, &from), &t) in before.iter().zip(after).zip(&taken) {
        if slot != from {
            set(slot, t);
            moved = true;
        }
    }
    moved
}

/// Before the render thread submits slot `i` of a batch of `count` slots
/// whose first task is `first` in the frame's order, finds the batch's
/// `i`-th task and trades it into slot `i`.
///
/// `waited` slots from the first have been waited for; `wait` marks and
/// waits for the next one as the title does, in slot order. A queued
/// slot's task may still move, an ended one's no longer does, so the task
/// is looked for among the ended slots from `i`, waiting for one more at a
/// time until it is there; it and slot `i`'s task (both ended) trade
/// places. The slots before `i` already hold their own tasks. With no task
/// moved this waits for slot `i` only, as the title does.
fn settle(
    i: usize,
    count: usize,
    first: u32,
    waited: &mut usize,
    get: impl Fn(usize) -> Identity,
    mut set: impl FnMut(usize, Identity),
    mut wait: impl FnMut(usize),
) {
    let target = first.wrapping_add(i as u32);
    loop {
        if *waited > i
            && let Some(j) = (i..*waited).find(|&j| get(j).seq == target)
        {
            if j != i {
                let (here, there) = (get(i), get(j));
                set(i, there);
                set(j, here);
            }
            return;
        }
        if *waited >= count {
            return;
        }
        wait(*waited);
        *waited += 1;
    }
}

// Rotating the first maximum preserves ties and the order of every job
// left behind. A null task ends the wave even in a wrapped ring.
fn promote(jobs: &mut [Job], min_us: u32) -> bool {
    let Some((best, _)) = jobs
        .iter()
        .enumerate()
        .take_while(|(_, j)| j.task != 0)
        .filter(|(_, j)| j.ready && j.us >= min_us)
        .max_by_key(|(i, j)| (j.us, std::cmp::Reverse(*i)))
    else {
        return false;
    };
    jobs[..=best].rotate_right(1);
    true
}

fn prioritize(jobs: &mut [Job], workers: usize) {
    const HEAVY_US: u32 = 1_200;
    for start in 0..workers.saturating_sub(2).min(jobs.len()) {
        if !promote(&mut jobs[start..], HEAVY_US) {
            break;
        }
    }
}

fn pick(jobs: &mut [Job]) -> bool {
    const LATE_US: u32 = 3_000;
    let Some(head) = jobs.first() else {
        return false;
    };
    let min = if head.ready {
        LATE_US.max(head.us.saturating_add(1))
    } else {
        1
    };
    promote(jobs, min)
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Phase {
    dep: usize,
    entry: usize,
    object: usize,
    arg: u32,
    id: u32,
}

const _: () = {
    assert!(size_of::<Phase>() == 32);
    assert!(offset_of!(Phase, dep) == 0);
    assert!(offset_of!(Phase, entry) == 8);
    assert!(offset_of!(Phase, object) == 16);
    assert!(offset_of!(Phase, arg) == 24);
    assert!(offset_of!(Phase, id) == 28);
};

#[derive(Default)]
#[repr(C, align(64))]
struct Extra {
    phase: Phase,
    padding: [u64; 4],
}

const _: () = {
    assert!(size_of::<Extra>() == 64);
    assert!(offset_of!(Extra, phase) == 0);
    assert!(offset_of!(Extra, padding) == 32);
};

const CAP: usize = 128;
const MAX_PHASES: usize = 121;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Part {
    #[default]
    Whole,
    A1,
    A2,
    B,
    C,
    WaterA,
    WaterB,
}

#[derive(Default, Debug)]
struct Frame {
    lighting: usize,
    water: usize,
    extra: [usize; 4],
    water_ready: bool,
    past_46: bool,
}

impl Frame {
    fn part(&self, addr: usize) -> Part {
        match addr {
            0 => Part::Whole,
            a if a == self.lighting => Part::A1,
            a if a == self.water => Part::WaterA,
            a if a == self.extra[0] => Part::A2,
            a if a == self.extra[1] => Part::B,
            a if a == self.extra[2] => Part::C,
            a if a == self.extra[3] => Part::WaterB,
            _ => Part::Whole,
        }
    }
}

struct Ring<'a> {
    entries: &'a mut [usize; CAP],
    read: usize,
    count: usize,
    write: usize,
}

impl Ring<'_> {
    fn valid(&self) -> bool {
        self.count <= CAP
            && self.read < CAP
            && self.write < CAP
            && (self.read + self.count) % CAP == self.write
    }

    fn slot(&self, index: usize) -> usize {
        (self.read + 1 + index) % CAP
    }

    fn insert(&mut self, after: usize, parts: &[usize]) {
        for j in (after + 1..self.count).rev() {
            self.entries[self.slot(j + parts.len())] = self.entries[self.slot(j)];
        }
        for (i, &part) in parts.iter().enumerate() {
            self.entries[self.slot(after + 1 + i)] = part;
        }
        self.count += parts.len();
        self.write = (self.write + parts.len()) % CAP;
    }

    fn split(
        &mut self,
        base: usize,
        extra: &mut [Extra; 4],
        phase: impl Fn(usize) -> Phase,
        parallel: impl Fn(u32) -> bool,
    ) -> Frame {
        let mut frame = Frame::default();
        if !self.valid() || !(4..MAX_PHASES).contains(&self.count) {
            return frame;
        }
        // Lighting takes priority when the ring can fit only one split.
        for (id, entry, range) in [(1, LIGHT, 0..3), (11, WATER, 3..4)] {
            if self.count + range.len() > MAX_PHASES || !parallel(id) {
                continue;
            }
            for j in 0..self.count {
                let addr = self.entries[self.slot(j)];
                if addr == 0 || frame.extra.contains(&addr) {
                    continue;
                }
                let p = phase(addr);
                if p.id != id || p.entry.checked_sub(base) != Some(entry) {
                    continue;
                }
                if id == 1 {
                    if p.dep != 0 {
                        continue;
                    }
                    frame.lighting = addr;
                } else {
                    frame.water = addr;
                    // Only A consumes the title semaphore. B waits for A's
                    // worker to enter execute after the title cleared it.
                    frame.water_ready = p.dep == 0;
                }
                for i in range.clone() {
                    // Enter the body just past the wrapper so its prologue
                    // runs on this worker. The phase address identifies the part.
                    extra[i].phase = Phase {
                        dep: 0,
                        entry: p.entry + 16,
                        ..p
                    };
                    frame.extra[i] = std::ptr::from_mut(&mut extra[i]) as usize;
                }
                self.insert(j, &frame.extra[range]);
                break;
            }
        }
        frame
    }
}

// Separate slots prevent the short pieces from inheriting whole-phase
// timings. Other entries are hints keyed by phase ID and callback.
const BUCKETS: usize = 499;
struct Estimate {
    slot: usize,
    seed: u32,
}

fn estimate(part: Part, phase: Phase, base: usize) -> Estimate {
    let rva = phase.entry.wrapping_sub(base);
    let (index, seed) = match part {
        Part::A1 => (0, 5_000),
        Part::A2 => (1, 6_000),
        Part::B => (2, 7_500),
        Part::C => (3, 5_500),
        Part::WaterA => (4, 4_800),
        Part::WaterB => (5, 5_200),
        Part::Whole => {
            let hash = (phase.id as usize).wrapping_mul(0x9E37_79B9)
                ^ (rva >> 4).wrapping_mul(0x85EB_CA6B);
            let seed = match (rva, phase.id) {
                (LIGHT, _) => 23_000,
                (WATER, _) => 10_000,
                (0x00F0_8D20, _) => 9_500,
                (0x0111_C540, 25) => 9_200,
                (0x0111_C540, 24) => 6_200,
                (0x0111_C540, _) => 3_700,
                (0x0093_CD10, _) => 7_900,
                (0x00DC_0120, _) => 5_900,
                (0x00FD_2D80, _) => 5_700,
                (0x0047_DF60, 84) => 5_500,
                (0x0047_DF60 | 0x011C_E190, _) => 2_500,
                (0x004A_DB60, _) => 4_100,
                (0x0135_3D40, _) => 3_600,
                (0x00D3_AC60, _) => 3_400,
                (0x00C0_2530, _) => 3_000,
                (0x0130_4DD0, _) => 2_800,
                (0x0107_CBB0, _) => 2_400,
                (0x0115_44B0, _) => 2_200,
                (0x0122_D9C0, _) => 2_000,
                (0x00D0_1B10, _) => 1_900,
                (0x0065_7280, _) => 1_400,
                _ => 0,
            };
            return Estimate {
                slot: (hash >> 4) % BUCKETS,
                seed,
            };
        }
    };
    Estimate {
        slot: BUCKETS + index,
        seed,
    }
}

struct State {
    frame: Frame,
    timings: [u32; BUCKETS + 6],
    pops: usize,
    promoted: usize,
}

// Lock order is title queue, then STATE. No call into the title holds STATE.
// The render thread joins the whole batch before the next frame reset.
impl Default for State {
    fn default() -> Self {
        Self {
            frame: Frame::default(),
            timings: [0; BUCKETS + 6],
            pops: 0,
            promoted: 0,
        }
    }
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
static READY: Condvar = Condvar::new();
static EXTRA: LazyLock<Mutex<[Extra; 4]>> = LazyLock::new(Default::default);
// The free hook must recognize these records even outside a split frame.
static EXTRA_ADDRESSES: OnceLock<[usize; 4]> = OnceLock::new();

thread_local! {
    static PART: Cell<Part> = const { Cell::new(Part::Whole) };
    static PROMOTED: Cell<bool> = const { Cell::new(false) };
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_extra(addr: usize) -> bool {
    EXTRA_ADDRESSES
        .get()
        .is_some_and(|records| records.contains(&addr))
}

fn signal(producer: Part) {
    let mut s = state();
    match producer {
        Part::A2 => s.frame.past_46 = true,
        Part::WaterA => s.frame.water_ready = true,
        _ => return,
    }
    READY.notify_all();
}

fn wait_for(producer: Part) {
    let mut s = state();
    while match producer {
        Part::A2 => !s.frame.past_46,
        Part::WaterA => !s.frame.water_ready,
        _ => false,
    } {
        s = READY.wait(s).unwrap_or_else(|e| e.into_inner());
    }
}

impl State {
    fn job(
        &self,
        task: usize,
        addr: usize,
        phase: Phase,
        base: usize,
        dependency_ready: bool,
    ) -> Job {
        let part = self.frame.part(addr);
        let est = estimate(part, phase, base);
        let us = self.timings[est.slot];
        Job {
            task,
            us: if us == 0 { est.seed } else { us },
            ready: addr != 0
                && dependency_ready
                && (part != Part::WaterB || self.frame.water_ready),
        }
    }

    fn reorder(
        &mut self,
        ring: &mut Ring<'_>,
        workers: usize,
        batch: bool,
        job: impl Fn(&Self, usize) -> Job,
    ) -> bool {
        if batch {
            self.pops = 0;
            self.promoted = 0;
        }
        if !ring.valid() || !(2..=120).contains(&ring.count) {
            return false;
        }
        if !batch {
            self.pops += 1;
            if self.pops <= workers || self.promoted >= workers.saturating_sub(2) {
                return false;
            }
        }
        let mut jobs = [Job::default(); CAP];
        let mut len = 0;
        for (i, dst) in jobs.iter_mut().take(ring.count).enumerate() {
            let task = ring.entries[ring.slot(i)];
            if task == 0 {
                break;
            }
            *dst = job(self, task);
            len += 1;
        }
        let jobs = &mut jobs[..len];
        if batch {
            prioritize(jobs, workers);
        } else if pick(jobs) {
            self.promoted += 1;
        } else {
            return false;
        }
        for (i, job) in jobs.iter().enumerate() {
            ring.entries[ring.slot(i)] = job.task;
        }
        !batch
    }
}
