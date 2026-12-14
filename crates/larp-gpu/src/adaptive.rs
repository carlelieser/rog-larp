//! The arithmetic of adaptive frame generation: pictures at a steady rate
//! the user names, out of the title's frames at whatever rate they come.
//! [`crate::dlssfg`] shows them.
//!
//! The pictures are a fixed time apart ([`Cadence`]), so they fall anywhere
//! between two of the title's frames, not at even parts of the way: of 20
//! frames a second, every second picture of 30 is generated a third of the
//! way and the one after two thirds. Where one falls on a frame of the
//! title's, that frame itself is shown.
//!
//! On a card with one graphics queue a picture reaches the screen when its
//! turn in the queue comes, not when it is presented. It is put between the
//! title's lists, where their share of the frame's card time is that of the
//! picture's moment ([`Curve`]).

/// A picture this near to the title's frame (as a part of the way there) is that frame.
const SAME: f64 = 0.04;

/// The most pictures to one of the title's frames.
pub(crate) const MOST: usize = 5;

/// Above the target by the first, generation goes off; below it by the second, on again.
const OFF_AT: f64 = 1.0;
const ON_AT: f64 = 1.05;

/// When the pictures fall, carried over from frame to frame.
#[derive(Clone, Debug)]
pub(crate) struct Cadence {
    /// The next picture's moment, in seconds after the last frame of the title's: above 0.
    next: f64,
    generating: bool,
}

/// One picture: how far from the title's frame before to this one it lies, above 0 and at most 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Moment {
    pub share: f32,
    /// It is the title's frame itself.
    pub own: bool,
}

impl Cadence {
    pub(crate) fn new() -> Cadence {
        Cadence { next: 0.0, generating: true }
    }

    /// Whether pictures are generated at all, for frames `predicted` seconds apart and pictures `period` apart: not
    /// where the title itself is as fast.
    pub(crate) fn generates(&mut self, predicted: f64, period: f64) -> bool {
        self.generating = predicted > period * if self.generating { OFF_AT } else { ON_AT };
        self.generating
    }

    /// The pictures between the title's last frame and the one `actual` seconds after it. The next are expected
    /// `predicted` apart: what is made now is shown in that time, and no more than fit into it.
    pub(crate) fn frame(&mut self, actual: f64, predicted: f64, period: f64) -> Vec<Moment> {
        let actual = actual.max(1e-4);
        let most = ((predicted / period + 0.25).ceil() as usize).clamp(1, MOST);
        let mut moments = Vec::with_capacity(most);
        let mut at = self.next.clamp(1e-6, period);
        // After a frame that took long, wider steps rather than a burst.
        let due = ((actual - at) / period) as usize + 1;
        let step = if due > most { (actual - at) / (most as f64 - 0.5) } else { period };
        while at <= actual && moments.len() < most {
            let share = at / actual;
            moments.push(Moment { share: share as f32, own: share > 1.0 - SAME });
            at += step;
        }
        self.next = (at - actual).clamp(1e-6, period);
        moments
    }

    /// The title's frame is shown at once, with none before it to generate from.
    pub(crate) fn restart(&mut self, predicted: f64, period: f64) {
        self.next = (period - predicted).clamp(period * 0.5, period);
    }
}

/// How the card's time in a frame of the title's passes over its lists: the part of the time gone by when a part of
/// the lists has run, learnt from pictures put between them.
#[derive(Clone, Debug)]
pub(crate) struct Curve {
    knots: [f64; Curve::KNOTS],
    /// How much each knot was learnt: the first pictures move it, and those around it, most.
    learnt: [f64; Curve::KNOTS],
}

impl Curve {
    const KNOTS: usize = 17;
    const RATE: f64 = 0.2;

    pub(crate) fn new() -> Curve {
        Curve { knots: std::array::from_fn(|k| k as f64 / (Curve::KNOTS - 1) as f64), learnt: [0.0; Curve::KNOTS] }
    }

    fn time_at(&self, lists: f64) -> f64 {
        let x = lists.clamp(0.0, 1.0) * (Curve::KNOTS - 1) as f64;
        let k = (x as usize).min(Curve::KNOTS - 2);
        let part = x - k as f64;
        self.knots[k] * (1.0 - part) + self.knots[k + 1] * part
    }

    /// The part of the lists after which a part `time` of the card's time has passed.
    pub(crate) fn lists_at(&self, time: f64) -> f64 {
        let time = time.clamp(0.0, 1.0);
        let k = self.knots.partition_point(|&t| t < time).clamp(1, Curve::KNOTS - 1);
        let (a, b) = (self.knots[k - 1], self.knots[k]);
        let part = if b > a { (time - a) / (b - a) } else { 1.0 };
        (k as f64 - 1.0 + part.clamp(0.0, 1.0)) / (Curve::KNOTS - 1) as f64
    }

    /// A picture put behind a part `lists` of the lists ran when a part `time` of the frame's time had passed.
    pub(crate) fn learn(&mut self, lists: f64, time: f64) {
        if !(0.0..=1.0).contains(&lists) || !(0.0..=1.0).contains(&time) {
            return;
        }
        let off = time - self.time_at(lists);
        let x = lists * (Curve::KNOTS - 1) as f64;
        // The neighbours by their nearness; the ends stay 0 and 1, and the curve never falls.
        for k in 1..Curve::KNOTS - 1 {
            let reach = 1.0 + 4.0 / (1.0 + 4.0 * self.learnt[k]);
            let near = (1.0 - (x - k as f64).abs() / reach).max(0.0);
            self.knots[k] = (self.knots[k] + off * near * Curve::RATE.max(0.8 / (1.0 + self.learnt[k]))).clamp(0.0, 1.0);
            self.learnt[k] += near;
        }
        for k in 1..Curve::KNOTS {
            self.knots[k] = self.knots[k].max(self.knots[k - 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs frames of these lengths (s) to a target rate: the pictures' moments in the title's own time.
    fn run(frames: impl Iterator<Item = f64>, target: f64) -> (Vec<f64>, f64, usize) {
        let (mut cadence, mut now, mut predicted) = (Cadence::new(), 0.0, 0.05);
        let (mut at, mut own) = (Vec::new(), 0);
        for length in frames {
            predicted = (predicted + length) / 2.0;
            assert!(cadence.generates(predicted, 1.0 / target));
            for m in cadence.frame(length, predicted, 1.0 / target) {
                assert!(m.share > 0.0 && m.share <= 1.0);
                at.push(now + f64::from(m.share) * length);
                own += usize::from(m.own);
            }
            now += length;
        }
        (at, now, own)
    }

    #[test]
    fn pictures_come_at_the_target_rate_and_evenly_from_any_rate_below_it() {
        for (fps, target) in [(20.0, 30.0), (22.2, 30.0), (19.2, 30.0), (28.0, 30.0), (25.0, 60.0), (24.0, 120.0)] {
            let (at, over, _) = run(std::iter::repeat_n(1.0 / fps, 600), target);
            let rate = at.len() as f64 / over;
            assert!((rate - target).abs() < 0.1, "{fps} to {target}: {rate}");
            for pair in at.windows(2) {
                assert!(((pair[1] - pair[0]) * target - 1.0).abs() < 0.01, "{fps} to {target}: {pair:?}");
            }
        }
    }

    #[test]
    fn uneven_frames_still_give_even_pictures() {
        let (at, over, _) = run((0..600).map(|n| [0.044, 0.052, 0.047, 0.056][n % 4]), 30.0);
        assert!((at.len() as f64 / over - 30.0).abs() < 0.3, "{}", at.len() as f64 / over);
        let off = at.windows(2).filter(|p| ((p[1] - p[0]) * 30.0 - 1.0).abs() > 0.05).count();
        assert!(off * 20 < at.len(), "{off} of {} steps uneven", at.len());
    }

    #[test]
    fn the_titles_own_frame_is_shown_where_a_picture_falls_on_it() {
        // 15 to 30: every second one. 20 to 30: every third.
        for (fps, part) in [(15.0, 2), (20.0, 3)] {
            let mut cadence = Cadence::new();
            cadence.next = 1.0 / 30.0;
            let moments: Vec<_> =
                (0..60).flat_map(|_| cadence.frame(1.0 / fps, 1.0 / fps, 1.0 / 30.0)).collect();
            let own = moments.iter().filter(|m| m.own).count();
            assert!(own.abs_diff(moments.len() / part) <= 1, "{fps}: {own} of {}", moments.len());
        }
    }

    #[test]
    fn a_long_frame_makes_no_burst_and_no_debt() {
        let (mut cadence, period) = (Cadence::new(), 1.0 / 30.0);
        for _ in 0..10 {
            cadence.frame(0.05, 0.05, period);
        }
        let long = cadence.frame(0.2, 0.05, period);
        assert!(long.len() <= 2, "{long:?}");
        assert!(long.last().unwrap().share > 0.5);
        assert!(cadence.frame(0.05, 0.05, period).len() <= 2);
        assert!((0.0..=period).contains(&cadence.next));
    }

    #[test]
    fn nothing_is_generated_once_the_title_is_as_fast_and_it_does_not_flap() {
        let (mut cadence, period) = (Cadence::new(), 1.0 / 30.0);
        assert!(cadence.generates(1.0 / 29.0, period));
        assert!(!cadence.generates(1.0 / 31.0, period));
        assert!(!cadence.generates(1.0 / 29.5, period));
        assert!(cadence.generates(1.0 / 28.0, period));
    }

    #[test]
    fn the_curve_learns_where_the_cards_time_goes() {
        // Half of the lists (shadows, depth) take a tenth of the time.
        let real = |lists: f64| if lists < 0.5 { lists * 0.2 } else { 0.1 + (lists - 0.5) * 1.8 };
        let mut curve = Curve::new();
        assert!((curve.lists_at(0.5) - 0.5).abs() < 1e-9);
        let mut n = 0.0;
        // Roughly after two seconds, well after ten.
        for (pictures, near) in [(40, 0.1), (200, 0.03)] {
            for _ in 0..pictures {
                n += 1.0;
                let lists = curve.lists_at((n * 0.618_f64).fract());
                curve.learn(lists, real(lists));
            }
            for time in [0.05, 0.33, 0.5, 0.66, 0.9] {
                let off = (real(curve.lists_at(time)) - time).abs();
                assert!(off < near, "{time} after {n}: {off} {:?}", curve.knots);
            }
        }
        assert!(curve.knots.windows(2).all(|p| p[0] <= p[1]));
        assert_eq!((curve.knots[0], curve.knots[16]), (0.0, 1.0));
    }
}
