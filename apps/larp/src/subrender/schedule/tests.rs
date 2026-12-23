use super::*;

#[test]
fn scheduling_is_on_unless_switched_off() {
    for value in [None, Some(""), Some(" 1 "), Some("on"), Some("yes"), Some("true"), Some("2")] {
        assert!(enabled(value.map(OsStr::new)), "{value:?}");
    }
    for value in ["0 ", "off", "OFF", "false", "no"] {
        assert!(!enabled(Some(OsStr::new(value))), "{value:?}");
    }
}

#[test]
fn scheduler_requires_both_retail_hash_and_runner() {
    let hash = larp_game::KNOWN_BUILDS[0].blake3;
    let run = larp_game::hooks::hooks(hash)
        .unwrap()
        .subrender
        .unwrap()
        .run_phases;
    assert!(supported(hash, run));
    assert!(!supported(&format!("0{}", &hash[1..]), run));
    assert!(!supported(hash, run + 1));
}

#[test]
fn ema_seeds_once_and_bounds_outliers_before_averaging() {
    assert_eq!(ema(0, 8_000), 8_000);
    assert_eq!(ema(8_000, 4_000), 7_500);
    assert_eq!(ema(2_000, u128::MAX), 8_000);
}

fn jobs(weights: &[u32]) -> Vec<Job> {
    weights
        .iter()
        .enumerate()
        .map(|(i, &us)| Job {
            task: i + 1,
            us,
            ready: true,
            budgeted: true,
        })
        .collect()
}

fn order(jobs: &[Job]) -> Vec<usize> {
    jobs.iter().map(|j| j.task).collect()
}

#[test]
fn wave_hoists_only_ready_heavy_jobs_with_stable_ties_and_two_fifo_workers() {
    let mut batch = jobs(&[1, 1199, 8000, 1200, 7000, 9000, 7000, 6000, 4000, 10_000]);
    batch[2].ready = false;
    batch[8].task = 0;
    prioritize(&mut batch, 6);
    assert_eq!(order(&batch), [6, 5, 7, 8, 1, 2, 3, 4, 0, 10]);
    let mut small = jobs(&[100, 1199, 1200]);
    prioritize(&mut small, 8);
    assert_eq!(order(&small), [3, 1, 2]);
}

#[test]
fn late_pop_rotates_to_first_ready_heavy_without_crossing_sentinel() {
    let mut batch = jobs(&[100, 9000, 2999, 1000, 6000]);
    batch[1].ready = false;
    batch[3].task = 0;
    assert!(!pick(&mut batch));
    batch[1].ready = true;
    assert!(pick(&mut batch));
    assert_eq!(order(&batch), [2, 1, 3, 0, 5]);
    assert!(!pick(&mut batch));
}

const BASE: usize = 0x1400_0000;
fn phase(addr: usize) -> Phase {
    match addr {
        11 => Phase {
            dep: 99,
            entry: BASE + 0x1258ad0,
            id: 11,
            object: 123,
            arg: 456,
        },
        1 => Phase {
            dep: 0,
            entry: BASE + 0x15b4aa0,
            id: 1,
            object: 789,
            arg: 42,
        },
        _ => Phase::default(),
    }
}

#[test]
fn splits_wrap_and_keep_submission_order_arguments_and_single_dependency_owner() {
    let mut entries = [0; CAP];
    entries[126..].copy_from_slice(&[50, 1]);
    entries[..2].copy_from_slice(&[11, 51]);
    let mut ring = Ring {
        entries: &mut entries,
        read: 125,
        count: 4,
        write: 1,
    };
    let mut extra = Default::default();
    let frame = ring.split(BASE, &mut extra, phase, |_| true);
    assert_eq!((frame.lighting, frame.water), (1, 11));
    assert!(!frame.water_ready);
    assert_eq!((ring.count, ring.write), (8, 5));
    assert_eq!(&ring.entries[126..], &[50, 1]);
    let [a2, b, c, w] = extra.each_ref().map(|e| std::ptr::from_ref(e) as usize);
    assert_eq!(&ring.entries[..6], &[a2, b, c, 11, w, 51]);
    for (i, e) in extra.iter().enumerate() {
        let p = e.phase;
        assert_eq!(p.dep, 0);
        assert_ne!(p.entry, 0);
        assert_eq!(
            (p.id, p.object, p.arg),
            if i == 3 { (11, 123, 456) } else { (1, 789, 42) }
        );
    }
}

#[test]
fn split_rejects_bad_rings_serial_flags_wrong_entries_and_dependent_lighting() {
    for (count, write, base, parallel, dep) in [
        (121, 121, BASE, true, 0),
        (4, 6, BASE, true, 0),
        (4, 4, BASE, false, 0),
        (4, 4, BASE + 1, true, 0),
        (4, 4, BASE, true, 9),
    ] {
        let mut entries = [0; CAP];
        entries[1..5].copy_from_slice(&[50, 1, 51, 52]);
        let before = entries;
        let mut ring = Ring {
            entries: &mut entries,
            read: 0,
            count,
            write,
        };
        let frame = ring.split(
            base,
            &mut Default::default(),
            |addr| Phase { dep, ..phase(addr) },
            |_| parallel,
        );
        assert_eq!(frame.lighting, 0);
        assert_eq!((ring.count, ring.write), (count, write));
        assert_eq!(entries, before);
    }
}

#[test]
fn live_estimates_change_the_next_wave_without_promoting_waiting_water() {
    let mut state = State::default();
    state.frame.lighting = 1;
    state.frame.water = 11;
    state.frame.extra = [2, 3, 4, 12];
    let mut entries = [0; CAP];
    entries[127] = 1;
    entries[..5].copy_from_slice(&[2, 3, 4, 11, 12]);
    let mut ring = Ring {
        entries: &mut entries,
        read: 126,
        count: 6,
        write: 4,
    };
    let job = |s: &State, task| s.job(task, task, phase(task), BASE, task != 11, true);
    let wave = |r: &Ring<'_>| {
        (0..r.count)
            .map(|i| r.entries[r.slot(i)])
            .collect::<Vec<_>>()
    };
    state.reorder(&mut ring, 8, true, job);
    assert_eq!(wave(&ring), [3, 2, 4, 1, 11, 12]);
    let a1 = estimate(Part::A1, phase(1), BASE).slot;
    let water_b = estimate(Part::WaterB, phase(12), BASE).slot;
    state.timings[a1] = ema(0, 12_000);
    state.timings[water_b] = ema(0, 20_000);
    state.reorder(&mut ring, 8, true, job);
    assert_eq!(wave(&ring), [1, 3, 2, 4, 11, 12]);
    state.frame.water_ready = true;
    state.reorder(&mut ring, 8, true, job);
    assert_eq!(wave(&ring), [12, 1, 3, 2, 4, 11]);
    assert_eq!((ring.read, ring.write, ring.count), (126, 4, 6));
}

#[test]
fn late_pop_reserves_two_workers_and_never_looks_past_the_wave() {
    let mut state = State::default();
    let mut entries = [0; CAP];
    entries[1..5].copy_from_slice(&[1, 2, 0, 3]);
    let mut ring = Ring {
        entries: &mut entries,
        read: 0,
        count: 4,
        write: 4,
    };
    let job = |_: &State, task| {
        assert_ne!(task, 3, "read beyond the sentinel");
        Job {
            task,
            us: if task == 1 { 50 } else { 4000 },
            ready: true,
            budgeted: true,
        }
    };
    for _ in 0..6 {
        assert!(!state.reorder(&mut ring, 6, false, job));
    }
    state.promoted = 4;
    assert!(!state.reorder(&mut ring, 6, false, job));
    state.promoted = 3;
    assert!(state.reorder(&mut ring, 6, false, job));
    assert_eq!(&ring.entries[1..5], &[2, 1, 0, 3]);
    assert_eq!(state.promoted, 4);
}

#[test]
fn split_only_changes_the_matching_instance_and_fits_the_last_slot() {
    let mut entries = [0; CAP];
    entries[1..5].copy_from_slice(&[50, 1, 11, 51]);
    let mut ring = Ring {
        entries: &mut entries,
        read: 0,
        count: 120,
        write: 120,
    };
    let mut extra = Default::default();
    let frame = ring.split(
        BASE,
        &mut extra,
        |addr| Phase {
            dep: 0,
            ..phase(addr)
        },
        |_| true,
    );
    assert_eq!(frame.part(1), Part::Whole);
    assert_eq!(frame.part(11), Part::WaterA);
    assert_eq!(frame.part(ring.entries[4]), Part::WaterB);
    assert_eq!(frame.part(51), Part::Whole);
    assert!(frame.water_ready);
    assert_eq!((ring.count, ring.write), (121, 121));
    assert_eq!(ring.entries[5], 51);
}

/// The title's recording-block budgeting, as its code does it, for a batch
/// of tasks run by `WORKERS` workers through the scheduler's own reorder.
mod blocks {
    use super::*;

    pub const WORKERS: usize = 8;
    /// The rank budgets the stall reports read on the test scene.
    pub const BUDGETS: [u32; WORKERS] = [42, 32, 25, 19, 15, 13, 11, 9];

    #[derive(Clone, Copy)]
    pub struct Task {
        pub us: u32,
        pub need: u32,
        /// The task (by index) whose end it waits for, as a phase waits
        /// on its dependency's semaphore.
        pub after: Option<usize>,
    }

    #[derive(Clone, Copy, Default)]
    struct Record {
        rank: u32,
        blocks: u32,
        used: u32,
        borrowed: u32,
        ended: bool,
        asleep: bool,
    }

    /// Runs the batch; Some(ended in order) if every task ended, None where
    /// every worker stood (asleep for a block, or on a dependency) with
    /// nothing left to start.
    pub fn run(tasks: &[Task], mut spares: u32, schedule: bool) -> Option<Vec<usize>> {
        let n = tasks.len();
        let mut records = vec![Record::default(); n];
        // Queueing (title+0x55CC030): the first ranks' budgets go into
        // the pool, each record is granted its rank's budget from it.
        let mut pool = 0u32;
        for (i, r) in records.iter_mut().enumerate() {
            pool += BUDGETS.get(i).copied().unwrap_or(0);
            r.rank = i as u32;
            r.blocks = BUDGETS.get(i).copied().unwrap_or(0).min(pool);
            pool -= r.blocks;
        }
        let mut entries = [0usize; CAP];
        for i in 0..n {
            entries[1 + i] = i + 1;
        }
        let mut ring = Ring { entries: &mut entries, read: 0, count: n, write: n };
        let mut state = State::default();
        let job = |records: &[Record], tasks: &[Task], task: usize| {
            let i = task - 1;
            Job {
                task,
                us: tasks[i].us,
                ready: tasks[i].after.is_none_or(|a| records[a].ended),
                budgeted: budgeted(records[i].rank, WORKERS),
            }
        };
        if schedule {
            let r = &records;
            state.reorder(&mut ring, WORKERS, true, |_, t| job(r, tasks, t));
        }
        // Each worker: its task and whether the scheduler promoted it.
        let mut workers: [Option<(usize, bool)>; WORKERS] = [None; WORKERS];
        let mut ended = Vec::new();
        while ended.len() < n {
            let mut moved = false;
            for w in &mut workers {
                if w.is_some() || ring.count == 0 {
                    continue;
                }
                let r = &records;
                let promoted = schedule && state.reorder(&mut ring, WORKERS, false, |_, t| job(r, tasks, t));
                let task = ring.entries[ring.slot(0)];
                ring.read = (ring.read + 1) % CAP;
                ring.count -= 1;
                *w = Some((task - 1, promoted));
                moved = true;
            }
            for slot in 0..WORKERS {
                let Some((i, promoted)) = workers[slot] else { continue };
                if tasks[i].after.is_some_and(|a| !records[a].ended) || records[i].asleep {
                    continue;
                }
                // One block a step: its own, then a spare, else asleep.
                let r = &mut records[i];
                if r.used < r.blocks {
                    r.used += 1;
                } else if spares > 0 {
                    spares -= 1;
                    r.blocks += 1;
                    r.used += 1;
                    r.borrowed += 1;
                } else {
                    r.asleep = true;
                    continue;
                }
                moved = true;
                if r.used < tasks[i].need {
                    continue;
                }
                // The end (title+0x4DEB5A0): what it left tops up every
                // unended task queued after it, one rank nearer, to that
                // rank's budget; borrowed blocks so covered go back to
                // the spares; a sleeper gaining blocks or seeing spares
                // wakes.
                r.ended = true;
                let mut left = r.blocks - r.used;
                for later in &mut records[i + 1..] {
                    if later.ended {
                        continue;
                    }
                    later.rank -= 1;
                    let budget = BUDGETS.get(later.rank as usize).copied().unwrap_or(0);
                    let own = later.blocks - later.borrowed;
                    let to = (left + own).min(budget);
                    if to > own {
                        let more = to - own;
                        left -= more;
                        let repaid = later.borrowed.min(more);
                        later.borrowed -= repaid;
                        spares += repaid;
                        let old = later.blocks;
                        later.blocks = later.blocks.max(to + later.borrowed);
                        if later.asleep && (later.blocks > old || spares > 0) {
                            later.asleep = false;
                        }
                    } else if later.asleep && spares > 0 {
                        later.asleep = false;
                    }
                }
                ended.push(i);
                workers[slot] = None;
                if promoted {
                    state.promoted = state.promoted.saturating_sub(1);
                }
            }
            if !moved {
                return None;
            }
        }
        Some(ended)
    }
}

/// A producer at the head (rank 0, needing a few spares past its budget),
/// seven tasks that wait for it, and far heavier ready tasks behind them
/// that need spares only. In the title's order the producer runs first and
/// all end. The scheduler hoisted the heavy far tasks: they drained the
/// spares at ranks without a budget, the producer slept for a spare, its
/// dependants stood on it, and nothing ended: the world-load stall.
#[test]
fn far_tasks_taken_ahead_never_starve_the_budgeted_ones() {
    use blocks::*;
    let mut tasks = vec![Task { us: 2_000, need: 50, after: None }];
    tasks.extend((0..7).map(|_| Task { us: 500, need: 5, after: Some(0) }));
    tasks.extend((0..8).map(|_| Task { us: 3_000, need: 12, after: None }));
    assert!(run(&tasks, 40, false).is_some(), "the title's own order ends");
    let ended = run(&tasks, 40, true).expect("every task ends: none runs at an unbudgeted rank ahead of its turn");
    assert_eq!(ended.len(), tasks.len());
    assert_eq!(ended[0], 0, "the producer ends first");
}

#[test]
fn only_budgeted_ranks_may_be_taken_ahead() {
    assert!(budgeted(0, 8) && budgeted(7, 8));
    assert!(!budgeted(8, 8) && !budgeted(37, 8));
    // Among budgeted tasks the heaviest ready one still goes first.
    let mut jobs = jobs(&[500, 4_000, 9_000]);
    jobs[2].budgeted = false;
    assert!(pick(&mut jobs[..]));
    assert_eq!(order(&jobs), [2, 1, 3]);
}
