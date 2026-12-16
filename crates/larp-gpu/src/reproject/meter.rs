//! Checks the turn stamped on each frame against the frame's camera: where only the mouse turns the camera, a
//! frame's camera has turned from the frame before's by what the mouse gave between their two stamps.
//!
//! What is left over is said every few seconds, with what would be left over had the frame carried the stamp of
//! the frame before it or after it: a stamp taken a tick too early or too late shows there.

use std::collections::VecDeque;
use std::f64::consts::{PI, TAU};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::Turn;

const LINE_EVERY: Duration = Duration::from_secs(5);

/// The most frames one line is made of.
const MOST_SAMPLES: usize = 4096;

/// The frames a comparison needs: the one judged, the one before each of the three stamps' differences.
const KEPT: usize = 4;

/// The stamps a frame's turn is compared by: the frame before's, its own, the frame after's.
const STAMPS: usize = 3;
const OWN: usize = 1;

/// A frame's camera and the mouse's turn stamped on it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    pub facing: Turn,
    pub turned: Turn,
}

/// What the frames since the last line showed, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Summary {
    /// The frames compared: those the mouse turned the camera in.
    pub frames: usize,
    pub off_median: f64,
    pub off_95th: f64,
    /// The mouse's turn in a frame.
    pub given_median: f64,
    /// The mean left over by each of the three stamps.
    pub off_by_stamp: [f64; STAMPS],
}

struct Meter {
    seen: VecDeque<Seen>,
    /// Thousandths of a degree.
    off: Vec<u32>,
    given: Vec<u32>,
    /// Degrees, summed.
    off_by_stamp: [f64; STAMPS],
    since: Option<Instant>,
}

static METER: Mutex<Meter> = Mutex::new(Meter::new());

/// A frame's camera was read: compares it, and says what the frames showed when a line is due. A cut starts anew.
pub(crate) fn frame(seen: Seen, is_cut: bool) {
    let summary = {
        let mut meter = METER.lock().unwrap_or_else(|e| e.into_inner());
        if is_cut {
            meter.seen.clear();
        }
        meter.add(seen);
        meter.due(Instant::now())
    };
    if let Some(summary) = summary {
        tracing::info!("{}", summary.line());
    }
}

/// `angle` as the same turn between a half turn back and a half turn on.
fn wrapped(angle: f64) -> f64 {
    (angle + PI).rem_euclid(TAU) - PI
}

fn turn_between(earlier: Turn, later: Turn) -> Turn {
    [wrapped(later[0] - earlier[0]), later[1] - earlier[1]]
}

/// How far two turns are apart, in degrees.
fn degrees_apart(one: Turn, other: Turn) -> f64 {
    wrapped(one[0] - other[0])
        .hypot(one[1] - other[1])
        .to_degrees()
}

fn thousandths(degrees: f64) -> u32 {
    (degrees * 1e3).round().clamp(0.0, f64::from(u32::MAX)) as u32
}

impl Meter {
    const fn new() -> Meter {
        Meter {
            seen: VecDeque::new(),
            off: Vec::new(),
            given: Vec::new(),
            off_by_stamp: [0.0; STAMPS],
            since: None,
        }
    }

    fn add(&mut self, seen: Seen) {
        self.seen.push_back(seen);
        if self.seen.len() > KEPT {
            self.seen.pop_front();
        }
        if self.seen.len() < KEPT || self.off.len() >= MOST_SAMPLES {
            return;
        }
        let drawn = turn_between(self.seen[1].facing, self.seen[2].facing);
        let given: [Turn; STAMPS] = [0, 1, 2]
            .map(|stamp| turn_between(self.seen[stamp].turned, self.seen[stamp + 1].turned));
        if given.iter().flatten().all(|&turn| turn == 0.0) {
            return;
        }
        self.off.push(thousandths(degrees_apart(drawn, given[OWN])));
        self.given
            .push(thousandths(degrees_apart(given[OWN], [0.0, 0.0])));
        for (sum, given) in self.off_by_stamp.iter_mut().zip(given) {
            *sum += degrees_apart(drawn, given);
        }
    }

    /// What the frames showed, if a line is due at `now` and the mouse turned the camera in any.
    fn due(&mut self, now: Instant) -> Option<Summary> {
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) < LINE_EVERY {
            return None;
        }
        self.since = Some(now);
        self.summary()
    }

    /// What the frames since the last call showed; `None` if the mouse turned the camera in none.
    fn summary(&mut self) -> Option<Summary> {
        let frames = self.off.len();
        if frames == 0 {
            return None;
        }
        let summary = Summary {
            frames,
            off_median: crate::dlssfg::percentile(&mut self.off, 0.5),
            off_95th: crate::dlssfg::percentile(&mut self.off, 0.95),
            given_median: crate::dlssfg::percentile(&mut self.given, 0.5),
            off_by_stamp: self.off_by_stamp.map(|sum| sum / frames as f64),
        };
        self.off.clear();
        self.given.clear();
        self.off_by_stamp = [0.0; STAMPS];
        Some(summary)
    }
}

impl Summary {
    fn line(&self) -> String {
        let [before, own, after] = self.off_by_stamp;
        format!(
            "reprojection: over {} frames the mouse turned the camera in, the camera's turn was {:.3} degrees off \
             the turn stamped on its frame (median; {:.3} at the 95th of 100), of {:.3} degrees given a frame \
             (median)\n  off on average: {own:.3} degrees by the frame's own stamp, {before:.3} by the frame \
             before's, {after:.3} by the frame after's",
            self.frames, self.off_median, self.off_95th, self.given_median,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Meter, Seen, Summary};

    /// A thousandth of a degree, the meter's step, and the rounding of the expected values.
    const STEP: f64 = 2e-3;

    /// Headings of six frames, each a tenth of a radian further than the last was from the one before.
    const HEADINGS: [f64; 6] = [0.0, 0.1, 0.3, 0.6, 1.0, 1.5];

    fn summary_of(frames: impl IntoIterator<Item = Seen>) -> Option<Summary> {
        let mut meter = Meter::new();
        for seen in frames {
            meter.add(seen);
        }
        meter.summary()
    }

    fn close(found: f64, expected: f64) -> bool {
        (found - expected).abs() < STEP
    }

    #[test]
    fn a_camera_that_turns_by_its_stamps_is_not_off() {
        let frames = HEADINGS.map(|heading| Seen {
            facing: [heading, 0.0],
            turned: [heading, 0.0],
        });
        let summary = summary_of(frames).expect("the mouse turned the camera");
        // Judged: the third, fourth and fifth frame, given 0.2, 0.3 and 0.4 radians.
        assert_eq!(summary.frames, 3);
        assert!(close(summary.off_median, 0.0), "{summary:?}");
        assert!(close(summary.off_95th, 0.0), "{summary:?}");
        assert!(
            close(summary.given_median, 0.3_f64.to_degrees()),
            "{summary:?}"
        );
        // The neighbours' stamps each differ by a tenth of a radian.
        assert!(
            close(summary.off_by_stamp[0], 0.1_f64.to_degrees()),
            "{summary:?}"
        );
        assert!(close(summary.off_by_stamp[1], 0.0), "{summary:?}");
        assert!(
            close(summary.off_by_stamp[2], 0.1_f64.to_degrees()),
            "{summary:?}"
        );
    }

    #[test]
    fn a_stamp_taken_a_frame_late_shows_under_the_frame_afters() {
        // Each frame carries the turn its camera had a frame earlier.
        let stamps = [0.0, 0.0, 0.1, 0.3, 0.6, 1.0];
        let frames = HEADINGS.iter().zip(stamps).map(|(&heading, stamp)| Seen {
            facing: [heading, 0.0],
            turned: [stamp, 0.0],
        });
        let summary = summary_of(frames).expect("the mouse turned the camera");
        assert!(close(summary.off_by_stamp[2], 0.0), "{summary:?}");
        assert!(
            close(summary.off_by_stamp[1], 0.1_f64.to_degrees()),
            "{summary:?}"
        );
        assert!(
            close(summary.off_median, 0.1_f64.to_degrees()),
            "{summary:?}"
        );
    }

    #[test]
    fn frames_the_mouse_did_not_turn_the_camera_in_are_not_compared() {
        // The title turns the camera itself; the pitch is a decoy the heading's check must not hide.
        let frames = HEADINGS.map(|heading| Seen {
            facing: [heading, heading / 2.0],
            turned: [0.7, -0.2],
        });
        assert_eq!(summary_of(frames), None);
    }

    #[test]
    fn a_heading_that_passes_the_half_turn_is_the_short_way_round() {
        // From 3.1 to -3.1 radians is 0.0832 radians on, not 6.2 back.
        let on = std::f64::consts::TAU - 6.2;
        let facings = [3.0, 3.1, -3.1, -3.0];
        let turned = [0.0, 0.1, 0.1 + on, 0.2 + on];
        let frames = facings.iter().zip(turned).map(|(&heading, turned)| Seen {
            facing: [heading, 0.0],
            turned: [turned, 0.0],
        });
        let summary = summary_of(frames).expect("the mouse turned the camera");
        assert_eq!(summary.frames, 1);
        assert!(close(summary.off_median, 0.0), "{summary:?}");
    }

    #[test]
    fn the_pitch_counts_as_the_heading_does() {
        // The camera's pitch turns by half of what was given.
        let frames = HEADINGS.map(|pitch| Seen {
            facing: [0.0, pitch / 2.0],
            turned: [0.0, pitch],
        });
        let summary = summary_of(frames).expect("the mouse turned the camera");
        // Given 0.2, 0.3 and 0.4 radians, so 0.1, 0.15 and 0.2 are left over.
        assert!(
            close(summary.off_median, 0.15_f64.to_degrees()),
            "{summary:?}"
        );
    }
}
