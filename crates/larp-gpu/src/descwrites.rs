//! With the layer's CPU times on (`crate::cardzones::cpu_times`): the title's
//! descriptor writes by kind, and how many write to a slot exactly the view
//! the slot's last write there made (the same description of the same
//! resource), which the write could skip. Counted per recording thread (a
//! slot written again from another thread is not seen as a repeat), and
//! reported with the layer's CPU times.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The kinds of descriptor writes.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Rtv,
    Dsv,
    Cbv,
    Srv,
    Uav,
    PlacedSrv,
    PlacedUav,
    Sampler,
    Copy,
}

const KINDS: usize = 9;
const NAMES: [&str; KINDS] =
    ["RTV", "DSV", "CBV", "SRV", "UAV", "placed SRV", "placed UAV", "sampler", "copies"];

/// Per kind since the last report: writes, and writes the same as the slot's last.
static COUNTS: [[AtomicU64; 2]; KINDS] = [const { [const { AtomicU64::new(0) }; 2] }; KINDS];

thread_local! {
    /// Per slot, a hash of its last write's view on this thread.
    static LAST: RefCell<crate::host::FastMap<u64, u64>> = RefCell::new(crate::host::FastMap::default());
}

/// FNV-1a of `words` and `resource`.
fn key(resource: usize, words: &[u32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for w in std::iter::once(resource as u64).chain(words.iter().map(|&w| u64::from(w))) {
        h ^= w;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A write of `kind` to slot `handle` of `resource` by the description
/// `desc` (words; empty for a copy, which is counted only).
pub(crate) fn note(kind: Kind, handle: u64, resource: usize, desc: &[u32]) {
    if !crate::cardzones::cpu_times() {
        return;
    }
    COUNTS[kind as usize][0].fetch_add(1, Relaxed);
    if desc.is_empty() || handle == 0 {
        return;
    }
    let k = key(resource, desc);
    let same = LAST.with(|l| l.borrow_mut().insert(handle, k) == Some(k));
    if same {
        COUNTS[kind as usize][1].fetch_add(1, Relaxed);
    }
}

/// The report's part: per kind, writes a frame and those the same as the slot's last.
pub(crate) fn report(frames: f64) -> String {
    let parts: Vec<String> = COUNTS
        .iter()
        .zip(NAMES)
        .filter_map(|(c, name)| {
            let [n, same] = c.each_ref().map(|x| x.swap(0, Relaxed));
            (n > 0).then(|| format!("{name} {:.1} ({:.1} the same as the slot's last)", n as f64 / frames, same as f64 / frames))
        })
        .collect();
    if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
}

#[cfg(test)]
mod tests {
    use super::key;

    #[test]
    fn a_view_is_told_from_another_by_its_words_and_resource() {
        assert_eq!(key(1, &[1, 2, 3]), key(1, &[1, 2, 3]));
        assert_ne!(key(1, &[1, 2, 3]), key(2, &[1, 2, 3]));
        assert_ne!(key(1, &[1, 2, 3]), key(1, &[1, 2, 4]));
        assert_ne!(key(1, &[1, 2]), key(1, &[1, 2, 0]));
    }
}
