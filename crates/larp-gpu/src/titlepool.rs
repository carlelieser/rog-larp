//! A fixed pool of the title's watched each frame (`apps/larp` `hooks.rs` `slot_pool`,
//! `larp_game::hooks::SlotPool`): its taker stops the title at a break when the pool is
//! empty, so its use against its capacity is said in the memory line, and a warning is
//! given when it comes near.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

/// The address of the title's global that holds the pool's address; 0 when not watched.
static GLOBAL: AtomicUsize = AtomicUsize::new(0);
/// The most objects in use, since the start and since the last line.
static PEAK: AtomicU32 = AtomicU32::new(0);
static PEAK_SINCE: AtomicU32 = AtomicU32::new(0);

/// Watch the pool whose address the title keeps at `global`.
pub fn watch(global: usize) {
    GLOBAL.store(global, Relaxed);
}

/// The pool's capacity and live count; `None` unwatched or before the title made it.
fn read() -> Option<(u32, u32)> {
    let global = GLOBAL.load(Relaxed);
    if global == 0 {
        return None;
    }
    // SAFETY: a global of the title's image, eight bytes; the pool it names is the title's,
    // made once and kept for the session, capacity at +0x0C and live count at +0x10.
    unsafe {
        let pool = (global as *const usize).read_volatile();
        if pool == 0 {
            return None;
        }
        Some((((pool + 0x0C) as *const u32).read_volatile(), ((pool + 0x10) as *const u32).read_volatile()))
    }
}

/// Once a frame (`crate::cardmem::pressure_tick`): the peaks, and a warning at most once a
/// minute while nine tenths of the pool or more is in use.
pub(crate) fn sample() {
    let Some((capacity, live)) = read() else { return };
    PEAK.fetch_max(live, Relaxed);
    PEAK_SINCE.fetch_max(live, Relaxed);
    if capacity > 0 && u64::from(live) * 10 >= u64::from(capacity) * 9 {
        static SAID: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        let Ok(mut said) = SAID.try_lock() else { return };
        if said.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(60)) {
            *said = Some(std::time::Instant::now());
            tracing::warn!(
                live,
                capacity,
                "title pool of 0x9660-byte objects nearly full: the title stops at a break when it is empty \
                 (LARP_SLOT_POOL)"
            );
        }
    }
}

/// The memory line's part: in use now, the most since the last line and since the start.
pub(crate) fn line() -> String {
    let Some((capacity, live)) = read() else { return String::new() };
    let since = PEAK_SINCE.swap(live, Relaxed).max(live);
    format!(
        ";\n  the title's pool of 0x9660-byte objects (LARP_SLOT_POOL): {live} of {capacity} in use, at most {since} \
         since the last line, {} since the start",
        PEAK.load(Relaxed).max(live)
    )
}
