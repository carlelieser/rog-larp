//! How fast the title's indirect light is traced again, build 1.0.2.1 only:
//! the settings' `indirect_light_updates` row.
//!
//! The title keeps its indirect light in two caches of probes placed in the
//! world ("Primary" and "IrradianceCache") and in probes of the screen, and
//! traces each again a little every frame. How much a frame is the title's
//! own to say, in globals its frame reads each time:
//!
//! - each cache has a budget of probes traced and of probes lit again a frame
//!   (256 each), and an age under which a probe is not looked at (64, of at
//!   most 255; probes age by 1 to 4 a frame). A probe never traced before, or
//!   one the camera's movement brought in, has the highest priority and is
//!   traced whatever the budget says; a probe passed over keeps the light it
//!   has. So a lower budget is never a ray that hits nothing (what leaves
//!   rooms black or flooded): it is the same light, following a change later;
//! - a screen probe always traces its 32 most important rays; of the 96 others
//!   it traces its part of a budget, whose factor is 1.
//!
//! The option holds these at a half or a quarter. The title writes the
//! factor again when its renderer's resources are made, so the hold looks at
//! them every frame ([`once`]), and a global with a value that is neither the
//! title's nor one of the option's is left alone. No shader and no code of the
//! title is changed; a change shows at once and can be taken back.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// The first 16 hex digits of build 1.0.2.1's BLAKE3 hash.
const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// One of the title's globals: where it is in the image, and its bits at
/// full, half and quarter rate. The first is the title's own.
struct Held {
    at: usize,
    bits: [u32; 3],
}

const BUDGET: [u32; 3] = [256, 128, 64];
/// With the budget alone few probes would be passed over where a place has
/// few of them: the age makes the rate the same there.
const AGE: [u32; 3] = [64, 128, 192];
const RAYS: [u32; 3] = [1.0f32.to_bits(), 0.5f32.to_bits(), 0.25f32.to_bits()];

const HELD: [Held; 9] = [
    // Primary: traced and lit again a frame, and the ages of both.
    Held { at: 0x06b4_dd80, bits: BUDGET },
    Held { at: 0x06b4_dd84, bits: BUDGET },
    Held { at: 0x06b4_dd88, bits: AGE },
    Held { at: 0x06b4_dd8c, bits: AGE },
    // IrradianceCache: the same four.
    Held { at: 0x06b4_de0c, bits: BUDGET },
    Held { at: 0x06b4_de10, bits: BUDGET },
    Held { at: 0x06b4_de14, bits: AGE },
    Held { at: 0x06b4_de18, bits: AGE },
    // The screen probes' ray budget, its factor.
    Held { at: 0x06b4_dce8, bits: RAYS },
];

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The rate asked for: 0 full, 1 half, 2 a quarter.
static RATE: AtomicU8 = AtomicU8::new(0);
/// The rate the last look held, for the log.
static SAID: AtomicU8 = AtomicU8::new(0);

/// The option: the updates a frame as a part of the title's (`None`: all).
pub fn set(part: Option<f64>) {
    RATE.store(rate_of(part), Ordering::Relaxed);
}

fn rate_of(part: Option<f64>) -> u8 {
    match part {
        Some(p) if p <= 0.25 => 2,
        Some(p) if p <= 0.5 => 1,
        _ => 0,
    }
}

/// What to write over `now`, if anything.
fn held(h: &Held, now: u32, rate: u8) -> Option<u32> {
    let want = h.bits[usize::from(rate)];
    (now != want && h.bits.contains(&now)).then_some(want)
}

/// One look at the globals, at the place the title asks every frame whether
/// its settings changed (`crate::settings::asking`).
pub fn once() {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let rate = RATE.load(Ordering::Relaxed);
    let mut written = 0;
    for h in &HELD {
        let at = (base + h.at) as *mut u32;
        // SAFETY: a global of the title's, of the build `install` checked: four
        // bytes on four, read and written whole, as the title does.
        unsafe {
            if let Some(want) = held(h, at.read_volatile(), rate) {
                at.write_volatile(want);
                written += 1;
            }
        }
    }
    if SAID.swap(rate, Ordering::Relaxed) != rate {
        let name = ["full", "half", "quarter"][usize::from(rate)];
        tracing::info!("indirect light: updates now at {name} rate ({written} of {} values written)", HELD.len());
    }
}

/// Takes the globals of the image at `base`, if it is build 1.0.2.1
/// (`blake3_hex`) and they hold the title's values.
///
/// # Safety
/// `base` is the mapped title image and no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    if !blake3_hex.to_ascii_lowercase().starts_with(BUILD_1_0_2_1) {
        tracing::warn!("indirect light: not for this build, the indirect_light_updates option does nothing");
        return;
    }
    // SAFETY: the caller's image, of the build just checked.
    let title = HELD.iter().all(|h| unsafe { ((base + h.at) as *const u32).read_volatile() } == h.bits[0]);
    if !title {
        tracing::warn!("indirect light: the title's values are not where they were, the indirect_light_updates option does nothing");
        return;
    }
    if !crate::settings::live() {
        tracing::warn!("indirect light: the title's settings are not watched, the indirect_light_updates option does nothing");
        return;
    }
    BASE.store(base, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_are_the_three_rates_and_default_is_the_titles() {
        assert_eq!([None, Some(1.0), Some(0.5), Some(0.25)].map(rate_of), [0, 0, 1, 2]);
    }

    #[test]
    fn a_change_goes_to_any_rate_and_back_to_the_titles_values() {
        for h in &HELD {
            let mut now = h.bits[0];
            assert_eq!(held(h, now, 0), None, "full writes nothing");
            for rate in [1, 2, 1, 0] {
                now = held(h, now, rate).expect("a change");
                assert_eq!(now, h.bits[usize::from(rate)]);
                assert_eq!(held(h, now, rate), None, "an equal value is not written again");
            }
            assert_eq!(now, h.bits[0]);
        }
    }

    #[test]
    fn a_value_the_option_does_not_know_is_left_alone() {
        for h in &HELD {
            assert_eq!(held(h, 7, 1), None);
        }
    }

    #[test]
    fn an_age_stays_under_the_most_a_probe_can_have() {
        // At 255 no probe is ever looked at again, and the title divides by
        // what is left.
        assert!(AGE.iter().all(|&a| a < 255));
        let mut at: Vec<usize> = HELD.iter().map(|h| h.at).collect();
        at.dedup();
        assert_eq!(at.len(), HELD.len());
    }
}
