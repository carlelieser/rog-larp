//! The copies of the fed heap handed off the announcing thread
//! ([`super::behind`]): they land in the order handed off, a copy taken at
//! once lands after every copy handed off before it, and a settle returns
//! only when every copy handed off before it has landed, whatever other
//! threads hand off meanwhile.

use super::{Event, behind, direct_copy};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Tests that read [`behind::in_hand`], which every test's copies move.
static ALONE: Mutex<()> = Mutex::new(());

fn alone() -> std::sync::MutexGuard<'static, ()> {
    ALONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Holds the heapfeed thread: what is handed off stays in hand (the
/// caller must not settle while it holds the gate).
fn hold_the_thread() -> std::sync::MutexGuard<'static, ()> {
    behind::GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `done` stays unset for a while: what sets it waits.
fn still_waiting(done: &AtomicBool) -> bool {
    std::thread::sleep(Duration::from_millis(200));
    !done.load(Ordering::Acquire)
}

/// Copies `src` to `dst` behind the caller's back.
fn hand_off(src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    behind::push(src.as_ptr() as usize, dst.as_mut_ptr() as usize, src.len());
}

#[test]
fn copies_to_the_same_bytes_land_in_the_order_handed_off() {
    let _alone = alone();
    let len = 256 << 10;
    let sources: Vec<Vec<u8>> = (0..64u8).map(|i| vec![i; len]).collect();
    let mut dst = vec![0xFFu8; len];
    for src in &sources {
        hand_off(src, &mut dst);
    }
    behind::settle();
    assert!(dst.iter().all(|&b| b == 63), "the last handed off is what stays");
    assert_eq!(behind::in_hand(), 0);
}

#[test]
fn a_copy_taken_at_once_lands_after_those_handed_off_before_it() {
    let _alone = alone();
    let len = 16 << 20;
    let big = vec![0xAAu8; len];
    let mut dst = vec![0u8; len];
    hand_off(&big, &mut dst);
    // Overlapping the middle of the one in hand, taken at once.
    let small = vec![0xBBu8; 4096];
    let at = len / 2;
    assert!(direct_copy(false, false, small.as_ptr() as usize, dst[at..].as_mut_ptr(), small.len()));
    // No settle: the copy at once waited for the one handed off.
    assert_eq!(behind::in_hand(), 0);
    assert!(dst[..at].iter().all(|&b| b == 0xAA));
    assert!(dst[at..at + 4096].iter().all(|&b| b == 0xBB), "the later announcement's bytes stay");
    assert!(dst[at + 4096..].iter().all(|&b| b == 0xAA));
}

#[test]
fn with_the_check_nothing_is_handed_off_and_the_caller_copies() {
    let _alone = alone();
    let len = 8 << 20;
    let big = vec![0x11u8; len];
    let mut dst = vec![0u8; len];
    hand_off(&big, &mut dst);
    let small = [0x22u8; 64];
    // Asked to hand off, but checked: settled, not copied, false.
    assert!(!direct_copy(true, true, small.as_ptr() as usize, dst.as_mut_ptr(), small.len()));
    assert_eq!(behind::in_hand(), 0);
    assert!(dst.iter().all(|&b| b == 0x11), "the earlier copy landed, the checked one is the caller's");
}

#[test]
fn a_handed_off_copy_is_only_queued_until_a_settle() {
    let _alone = alone();
    let len = 4 << 20;
    let parts: Vec<Vec<u8>> = (0..8u8).map(|i| vec![i + 1; len]).collect();
    let mut dsts: Vec<Vec<u8>> = (0..8).map(|_| vec![0u8; len]).collect();
    for (src, dst) in parts.iter().zip(dsts.iter_mut()) {
        hand_off(src, dst);
    }
    assert!(direct_copy(true, false, parts[0].as_ptr() as usize, dsts[0].as_mut_ptr(), len), "handed off");
    behind::settle();
    assert_eq!(behind::in_hand(), 0);
    for (i, dst) in dsts.iter().enumerate() {
        assert!(dst.iter().all(|&b| b == i as u8 + 1), "copy {i} landed whole before the settle returned");
    }
}

#[test]
fn moving_the_cards_own_ranges_settles_first() {
    let _alone = alone();
    let len = 16 << 20;
    let big = vec![0x5Au8; len];
    let mut dst = vec![0u8; len];
    hand_off(&big, &mut dst);
    // The ranges as they are: only the settle is looked at.
    let own = super::feed().cards_own.clone();
    super::cards_own(&own);
    assert_eq!(behind::in_hand(), 0);
    assert!(dst.iter().all(|&b| b == 0x5A));
}

/// Several threads hand off copies of their own region, each a byte that
/// counts up, while another settles over and over: after each settle, every
/// region holds at least the count its thread had handed off before the
/// settle began (a byte at a time, so a copy landing meanwhile only reads
/// higher), and at the end exactly the last.
#[test]
fn a_settle_covers_every_copy_handed_off_before_it_on_any_thread() {
    let _alone = alone();
    const THREADS: usize = 4;
    const COPIES: u8 = 250;
    const BYTES: usize = 64 << 10;
    let mut regions: Vec<Vec<u8>> = (0..THREADS).map(|_| vec![0u8; BYTES]).collect();
    // Where each region lies, for the threads (the vectors are not resized
    // and outlive them).
    let at: Vec<usize> = regions.iter_mut().map(|r| r.as_mut_ptr() as usize).collect();
    let published: Arc<Vec<AtomicU32>> = Arc::new((0..THREADS).map(|_| AtomicU32::new(0)).collect());
    let stop = Arc::new(AtomicBool::new(false));
    let checker = {
        let (published, stop, at) = (published.clone(), stop.clone(), at.clone());
        std::thread::spawn(move || {
            let mut settles = 0u32;
            while !stop.load(Ordering::Acquire) {
                let before: Vec<u32> = published.iter().map(|p| p.load(Ordering::Acquire)).collect();
                behind::settle();
                for (t, &want) in before.iter().enumerate() {
                    for i in [0, BYTES / 2, BYTES - 1] {
                        // SAFETY: inside the region, which outlives the
                        // threads; only the worker writes it.
                        let got = unsafe { std::ptr::read_volatile((at[t] as *const u8).add(i)) };
                        assert!(u32::from(got) >= want, "thread {t}: byte {i} is {got}, below {want} after a settle");
                    }
                }
                settles += 1;
            }
            settles
        })
    };
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let (published, at) = (published.clone(), at[t]);
            std::thread::spawn(move || {
                // Every source lives until the last settle.
                let mut sources = Vec::with_capacity(usize::from(COPIES));
                for n in 1..=COPIES {
                    let src = vec![n; BYTES];
                    behind::push(src.as_ptr() as usize, at, BYTES);
                    sources.push(src);
                    published[t].store(u32::from(n), Ordering::Release);
                }
                behind::settle();
                sources
            })
        })
        .collect();
    let kept: Vec<Vec<Vec<u8>>> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    stop.store(true, Ordering::Release);
    let settles = checker.join().unwrap();
    assert!(settles > 0);
    behind::settle();
    assert_eq!(behind::in_hand(), 0);
    for region in &regions {
        assert!(region.iter().all(|&b| b == COPIES), "the last copy of each thread is what stays");
    }
    drop(kept);
}

#[test]
fn a_settle_waits_while_a_copy_is_in_hand() {
    let _alone = alone();
    let src = vec![0x77u8; 1 << 20];
    let mut dst = vec![0u8; 1 << 20];
    let at = dst.as_mut_ptr() as usize;
    let gate = hold_the_thread();
    hand_off(&src, &mut dst);
    assert_eq!(behind::in_hand(), 1);
    let done = Arc::new(AtomicBool::new(false));
    let settler = {
        let done = done.clone();
        std::thread::spawn(move || {
            behind::settle();
            done.store(true, Ordering::Release);
        })
    };
    assert!(still_waiting(&done), "the settle returned with a copy in hand");
    // SAFETY: inside `dst`; the copy is held at the gate.
    assert_eq!(unsafe { std::ptr::read_volatile(at as *const u8) }, 0, "nothing landed yet");
    drop(gate);
    settler.join().unwrap();
    assert!(done.load(Ordering::Acquire));
    assert_eq!(behind::in_hand(), 0);
    assert!(dst.iter().all(|&b| b == 0x77));
}

#[test]
fn a_copy_at_once_waits_while_one_before_it_is_in_hand() {
    let _alone = alone();
    let first = vec![0x01u8; 1 << 20];
    let later = vec![0x02u8; 4096];
    let mut dst = vec![0u8; 1 << 20];
    let at = dst.as_mut_ptr() as usize;
    let gate = hold_the_thread();
    hand_off(&first, &mut dst);
    let done = Arc::new(AtomicBool::new(false));
    let taker = {
        let (done, from) = (done.clone(), later.as_ptr() as usize);
        std::thread::spawn(move || {
            assert!(direct_copy(false, false, from, (at + 8192) as *mut u8, 4096));
            done.store(true, Ordering::Release);
        })
    };
    assert!(still_waiting(&done), "the copy at once went ahead of the one in hand");
    drop(gate);
    taker.join().unwrap();
    assert_eq!(behind::in_hand(), 0);
    assert!(dst[..8192].iter().all(|&b| b == 0x01));
    assert!(dst[8192..12288].iter().all(|&b| b == 0x02), "the later announcement's bytes stay");
    assert!(dst[12288..].iter().all(|&b| b == 0x01));
}

/// Runs the calling test alone in a process of its own (it sets up the
/// feed's one heap, which no other test may see): true in that process,
/// false in the one that started it, once it passed there.
fn in_own_process() -> bool {
    const CHILD: &str = "LARP_TEST_HEAPFEED_CHILD";
    let thread = std::thread::current();
    let test = thread.name().expect("libtest names the test thread");
    if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new(test)) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", test, "--test-threads=1"])
        .env(CHILD, test)
        .output()
        .expect("start the isolated test");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("test result: ok. 1 passed;"),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// Title memory of a heap and the card buffer its copy is written to in
/// place, both for the process's life.
struct Fed {
    title: &'static mut [u8],
    card: &'static mut [u8],
}

impl Fed {
    fn at(&self, offset: usize) -> usize {
        self.title.as_ptr() as usize + offset
    }

    /// The card buffer's byte at `offset`, as another thread may write it.
    fn card(&self, offset: usize) -> u8 {
        // SAFETY: inside the card buffer.
        unsafe { std::ptr::read_volatile(self.card.as_ptr().add(offset)) }
    }
}

const HEAP: usize = 1 << 20;

/// The feed hooked and its heap made, written in place ([`super::fill`]):
/// after transient announcements made before the heap existed, which are
/// dropped. With the thread held, so that a copy handed off would stay in
/// hand.
fn fed_heap() -> Fed {
    let title: &'static mut [u8] = Box::leak((0..HEAP).map(|i| (i % 251) as u8).collect::<Vec<u8>>().into_boxed_slice());
    let card: &'static mut [u8] = Box::leak(vec![0u8; HEAP].into_boxed_slice());
    super::hooked();
    let start = title.as_ptr() as usize;
    let dropped = super::test_dropped_counts();
    for event in [Event::TransientRelease, Event::TransientKick, Event::TransientRetired] {
        super::written(start + 4096, 4096, event);
    }
    assert_eq!(super::test_dropped_counts().0, dropped.0 + 3, "dropped: no heap yet");
    assert_eq!(behind::in_hand(), 0);
    let copy = crate::shadow::Shadow::test_in_place(start as u64, HEAP as u64, card.as_mut_ptr());
    {
        let _gate = hold_the_thread();
        assert!(super::fill(&copy), "the heap's first fill");
        assert_eq!(behind::in_hand(), 0, "the first fill was handed off");
    }
    Fed { title, card }
}

#[test]
fn the_first_fill_after_transient_announcements_is_taken_at_once() {
    if !in_own_process() {
        return;
    }
    let fed = fed_heap();
    assert!(fed.card == fed.title, "the whole heap went up in the fill");
}

/// Which announcements go behind the caller's back: the transient pool's
/// (final bytes), and no other.
#[test]
fn only_the_transient_pools_announcements_are_handed_off() {
    if !in_own_process() {
        return;
    }
    let fed = fed_heap();
    let all = [
        Event::WriteBack,
        Event::Flip,
        Event::TransientRelease,
        Event::TransientKick,
        Event::TransientRetired,
        Event::Material,
        Event::RecordPool,
        Event::InstanceLists,
        Event::Layer,
    ];
    assert_eq!(all.len(), super::EVENTS);
    for (i, event) in all.into_iter().enumerate() {
        let (offset, len) = (i * 8192, 8192);
        let byte = 0x80 + i as u8;
        fed.title[offset..offset + len].fill(byte);
        let gate = hold_the_thread();
        super::written(fed.at(offset), len, event);
        let handed = behind::in_hand();
        let landed = fed.card(offset) == byte && fed.card(offset + len - 1) == byte;
        drop(gate);
        let behind = matches!(event, Event::TransientRelease | Event::TransientKick | Event::TransientRetired);
        if behind {
            assert_eq!((handed, landed), (1, false), "{event:?}: handed off");
        } else {
            assert_eq!((handed, landed), (0, true), "{event:?}: taken at once");
        }
        behind::settle();
        assert!(fed.card[offset..offset + len].iter().all(|&b| b == byte), "{event:?}: landed");
    }
    assert!(fed.card == fed.title);
}

/// The card's own ranges move with no copy in hand and none handed off
/// meanwhile: [`super::cards_own`] waits for the copies in hand holding
/// the feed's lock, which the heapfeed thread does not need.
#[test]
fn the_cards_own_ranges_move_under_the_lock_once_the_copies_in_hand_landed() {
    if !in_own_process() {
        return;
    }
    let fed = fed_heap();
    let own = (fed.at(HEAP / 2), fed.at(HEAP / 2 + 65536));
    fed.title[..65536].fill(0xEE);
    let gate = hold_the_thread();
    super::written(fed.at(0), 65536, Event::TransientRelease);
    assert_eq!(behind::in_hand(), 1);
    let done = Arc::new(AtomicBool::new(false));
    let mover = {
        let done = done.clone();
        std::thread::spawn(move || {
            super::cards_own(&[own]);
            done.store(true, Ordering::Release);
        })
    };
    assert!(still_waiting(&done), "the ranges moved with a copy in hand");
    assert!(
        matches!(super::FEED.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
        "the wait holds the feed's lock: nothing is handed off meanwhile"
    );
    drop(gate);
    mover.join().unwrap();
    assert_eq!(behind::in_hand(), 0);
    assert!(fed.card[..65536].iter().all(|&b| b == 0xEE));
    assert_eq!(super::feed().cards_own, [own]);
    // From now on what lies there is refused.
    let before = fed.card(HEAP / 2);
    fed.title[HEAP / 2..HEAP / 2 + 16].fill(!before);
    super::written(own.0, 16, Event::Material);
    assert_eq!(fed.card(HEAP / 2), before);
}
