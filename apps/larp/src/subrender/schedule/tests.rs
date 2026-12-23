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
    let job = |s: &State, task| s.job(task, task, phase(task), BASE, task != 11);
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

fn share(rank: u32, blocks: u32) -> Share {
    Share { rank, word: blocks }
}

#[test]
fn rerank_gives_queue_order_the_ranks_and_blocks_in_rank_order() {
    // The title queued five tasks with ranks 0..4 and their blocks; the
    // scheduler took the fourth (rank 3) and the fifth (rank 4) ahead.
    let mut shares = [share(3, 19), share(4, 15), share(0, 42), share(1, 32), share(2, 25)];
    assert!(rerank(&mut shares));
    assert_eq!(shares, [share(0, 42), share(1, 32), share(2, 25), share(3, 19), share(4, 15)]);
    // In order already: nothing moves.
    assert!(!rerank(&mut shares));
    assert!(!rerank(&mut []));
    // Equal ranks keep their order.
    let mut tied = [share(5, 0), share(2, 25), share(5, 1)];
    assert!(rerank(&mut tied));
    assert_eq!(tied, [share(2, 25), share(5, 0), share(5, 1)]);
}

#[test]
fn a_begun_share_is_not_untouched() {
    assert!(share(0, 42).untouched());
    assert!(!Share { rank: 0, word: 42 | 1 << 8 }.untouched(), "a block in use");
    assert!(!Share { rank: 0, word: 42 | 1 << 16 }.untouched(), "a block borrowed");
    assert!(!Share { rank: 0, word: 42 | 3 << 28 }.untouched(), "a sleeper");
}

/// The title's block budgeting as the disassembly shows it, small: blocks
/// are granted by rank (`budget`) as a task is queued; a running task takes
/// its own first and then the spares, and sleeps when both are gone; as a
/// task ends it gives back the blocks it was granted and did not use, every
/// unfinished task moves a rank nearer and is topped up to that rank's
/// budget from what was given back. Returns whether every task ended.
fn run_title_model(order: &[usize], shares: &mut [Share], need: &[u32], budget: &[u32], workers: usize, mut spares: u32) -> bool {
    let own = |s: &Share| s.word & 0xFF;
    let mut free = 0u32;
    let mut queue: std::collections::VecDeque<usize> = order.iter().copied().collect();
    let mut running: Vec<(usize, u32)> = Vec::new();
    let mut ended = vec![false; need.len()];
    loop {
        while running.len() < workers {
            let Some(t) = queue.pop_front() else { break };
            running.push((t, 0));
        }
        if running.is_empty() {
            return ended.iter().all(|&e| e);
        }
        let mut progressed = false;
        for (t, got) in &mut running {
            if *got == need[*t] {
                continue;
            }
            if *got < own(&shares[*t]) {
                *got += 1;
                progressed = true;
            } else if spares > 0 {
                spares -= 1;
                *got += 1;
                progressed = true;
            }
        }
        let finished: Vec<usize> = running.iter().filter(|&&(t, got)| got == need[t]).map(|&(t, _)| t).collect();
        for &t in &finished {
            let got = running.iter().find(|r| r.0 == t).unwrap().1;
            free += own(&shares[t]).saturating_sub(got);
            ended[t] = true;
            for (u, s) in shares.iter_mut().enumerate() {
                if ended[u] {
                    continue;
                }
                s.rank = s.rank.saturating_sub(1);
                let want = budget.get(s.rank as usize).copied().unwrap_or(0);
                let top = want.saturating_sub(s.word & 0xFF).min(free);
                free -= top;
                s.word += top;
            }
        }
        running.retain(|&(t, _)| !ended[t]);
        if !progressed && finished.is_empty() {
            return false; // every worker asleep for a block
        }
    }
}

#[test]
fn a_far_task_taken_ahead_starves_the_workers_unless_reranked() {
    // Four tasks queued in this order with ranks 0..3: the two near hold
    // their ranks' blocks (20 and 15), the two far none; two workers and 10
    // spares. The near need little, the far much. The scheduler takes the
    // two far ahead, as it promoted 6 tasks in each stall report.
    let budget = [20, 15];
    let need = [5, 5, 15, 15];
    let queued = || [share(0, 20), share(1, 15), share(2, 0), share(3, 0)];
    let promoted = [2, 3, 0, 1];
    let mut shares = queued();
    assert!(run_title_model(&[0, 1, 2, 3], &mut shares, &need, &budget, 2, 10), "the title's own order ends");
    let mut shares = queued();
    assert!(!run_title_model(&promoted, &mut shares, &need, &budget, 2, 10), "taken ahead, both workers sleep");
    // Reranked in the new queue order, the tasks taken first hold the near
    // ranks' blocks, and every task ends.
    let mut shares = queued();
    let mut in_order: Vec<Share> = promoted.iter().map(|&t| shares[t]).collect();
    assert!(rerank(&mut in_order));
    for (&t, s) in promoted.iter().zip(&in_order) {
        shares[t] = *s;
    }
    assert!(run_title_model(&promoted, &mut shares, &need, &budget, 2, 10));
}
