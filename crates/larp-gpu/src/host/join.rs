//! Title submissions joined into one call on the graphics queue
//! (`LARP_JOIN_SUBMISSIONS`, on unless `0`; under Wine alone).
//!
//! Under vkd3d-proton each `ExecuteCommandLists` call is a kernel job of its
//! own, and the card stands between two jobs for about half a millisecond
//! even when the second was sent long before (`LARP_CARD_TIMES`: "a
//! submission sent and not begun", no wait put on the queue). The title
//! sends about nine submissions a frame, each followed by the host's
//! signal. While the card is behind, a submission's lists and its signal are
//! held ([`Join`]) and go to the queue with the next call there, in one call
//! with its lists: one job fewer.
//!
//! What is held is the lists (behind a barrier list where they follow other
//! held lists: what vkd3d-proton puts between two calls, `super::ahead`)
//! and the signal values that follow them, in order. They leave the hold
//! together, the lists in a call and then the signals, in their place in
//! the queue's order, at the first of:
//!
//! - any call to the graphics queue (another submission's lists, a signal,
//!   a wait, tile mappings, the present's copy, a present, frame
//!   generation's sends, the relay's fetch): `Host::send_held`, run in
//!   every graphics turn that calls the queue, ahead of the call;
//! - a wait put on another queue (compute, copy) for a value of the
//!   graphics queue's fence that is held ([`Join::holds_value`]):
//!   `Host::order`, `Host::geometry_tiles_send`;
//! - a thread of the host about to wait on the CPU for a held value (the
//!   relay); every other CPU wait on the graphics fence waits for a value
//!   its own call to the queue signalled, which sent what was held first;
//! - the card starting the last submission it was sent before the hold
//!   ([`Join::due`]): the held work then reaches the queue while the card
//!   still has a whole submission to run, so the card never waits for it;
//! - [`HOLD_MOST`] after the first was held ([`Join::due`]): a bound on
//!   how late a signal is, whatever else happens (a title that waits on the
//!   CPU for a submission before it sends the next, a poll, teardown).
//!
//! A submission is held only while at least two signals sent to the queue
//! are not reached ([`may_hold`]), the card running one and the other
//! whole behind it, and [`HELD_MOST`] at most at once. A held signal is a
//! later signal of the same value: what waits for it waits at most
//! [`HOLD_MOST`] longer, never for something that is not on its way.

use std::time::{Duration, Instant};

/// Submissions held at most at once.
pub(crate) const HELD_MOST: usize = 2;

/// How long the first held submission is held at most.
pub(crate) const HOLD_MOST: Duration = Duration::from_millis(8);

/// Whether submissions are joined (`LARP_JOIN_SUBMISSIONS`: anything but
/// `0`, `off`, `false`, `no`, or unset: on).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("LARP_JOIN_SUBMISSIONS").ok().as_deref());
        tracing::info!("graphics queue: title submissions joined into one call while the card is behind: {on} (LARP_JOIN_SUBMISSIONS)");
        on
    })
}

fn parse(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// Whether a submission may be held with `held` held already, the card
/// having reached `done` of the `issued` signals sent to the queue: at
/// least two of them not reached.
pub(crate) fn may_hold(held: usize, done: u64, issued: u64) -> bool {
    held < HELD_MOST && issued >= done.saturating_add(2)
}

/// Why held submissions left the hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// A call to the graphics queue.
    Call = 0,
    /// A wait on another queue or on the CPU for a held value.
    Observed,
    /// The card started the last submission sent before the hold.
    Card,
    /// [`HOLD_MOST`] passed.
    Time,
}

/// The submissions held: their signal values, in order, since when the
/// first is held, and whether the lists held end with a title list (a
/// barrier list goes before what joins them).
#[derive(Default, Debug)]
pub(crate) struct Join {
    signals: Vec<u64>,
    since: Option<Instant>,
    open: bool,
}

impl Join {
    pub(crate) fn held(&self) -> usize {
        self.signals.len()
    }

    /// Whether lists held end with a title list.
    pub(crate) fn open(&self) -> bool {
        self.open
    }

    /// A submission's lists were put in the hold at `now`, its signal
    /// `value` behind them.
    pub(crate) fn hold(&mut self, value: u64, now: Instant) {
        debug_assert!(self.signals.last().is_none_or(|&v| v < value));
        self.signals.push(value);
        self.since.get_or_insert(now);
        self.open = true;
    }

    /// The lists held were taken into a call: what joins them later needs
    /// no barrier before it. The signals stay until [`Join::take`].
    pub(crate) fn lists_taken(&mut self) {
        self.open = false;
    }

    /// Everything leaves the hold: the signal values to send, in order,
    /// behind the lists held.
    pub(crate) fn take(&mut self) -> Vec<u64> {
        self.since = None;
        self.open = false;
        std::mem::take(&mut self.signals)
    }

    /// Whether a wait for `value` of the graphics queue's fence waits for a
    /// held signal: the hold must be sent first.
    pub(crate) fn holds_value(&self, value: u64) -> bool {
        self.signals.first().is_some_and(|&first| value >= first)
    }

    /// Whether what is held must leave now, at `now`, the card having
    /// reached `done` of the `issued` signals sent: the card has started
    /// the last submission sent ahead of the hold, or [`HOLD_MOST`] passed.
    /// With the time left otherwise, and the value whose reaching makes it
    /// due.
    pub(crate) fn due(&self, now: Instant, done: u64, issued: u64) -> Result<Why, (Duration, u64)> {
        let Some(since) = self.since else {
            return Err((HOLD_MOST, u64::MAX));
        };
        let reach = issued.saturating_sub(1);
        if done >= reach {
            return Ok(Why::Card);
        }
        let until = since + HOLD_MOST;
        if now >= until {
            return Ok(Why::Time);
        }
        Err((until - now, reach))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A queue, as far as order goes: what was sent to it, in order, and how
    /// far the card ran it. `Held` sends go through a [`Join`] as the host
    /// does; every other operation sends what is held first, as
    /// `Host::send_held` does in every graphics turn.
    #[derive(Default)]
    struct Model {
        join: Join,
        held_lists: Vec<&'static str>,
        sent: Vec<String>,
        issued: u64,
        next: u64,
    }

    impl Model {
        fn send_held(&mut self, why: Why) -> Option<Why> {
            let signals = self.join.take();
            if !self.held_lists.is_empty() {
                self.sent.push(format!("call {}", self.held_lists.join("+")));
                self.held_lists.clear();
            }
            for v in &signals {
                self.sent.push(format!("signal {v}"));
                self.issued = *v;
            }
            (!signals.is_empty()).then_some(why)
        }

        /// A title submission: held if it may be, else sent with what is held.
        fn submit(&mut self, list: &'static str, done: u64, now: Instant) -> u64 {
            self.next += 1;
            let value = self.next;
            if may_hold(self.join.held(), done, self.issued) {
                if self.join.open() {
                    self.held_lists.push("|");
                }
                self.held_lists.push(list);
                self.join.hold(value, now);
            } else {
                let mut call = std::mem::take(&mut self.held_lists);
                if self.join.open() {
                    call.push("|");
                }
                self.join.lists_taken();
                call.push(list);
                self.sent.push(format!("call {}", call.join("+")));
                self.send_held(Why::Call);
                self.sent.push(format!("signal {value}"));
                self.issued = value;
            }
            value
        }

        /// Any other call to the graphics queue.
        fn call(&mut self, what: &str) {
            self.send_held(Why::Call);
            self.sent.push(what.to_owned());
        }

        /// A wait for `value` on another queue or the CPU.
        fn observe(&mut self, value: u64) -> Option<Why> {
            if self.join.holds_value(value) { self.send_held(Why::Observed) } else { None }
        }

        fn signalled(&self, value: u64) -> bool {
            self.sent.iter().any(|s| *s == format!("signal {value}"))
        }
    }

    /// The model with two signals sent the card has not reached.
    fn behind() -> Model {
        let mut m = Model::default();
        let now = Instant::now();
        m.submit("a", 0, now);
        m.submit("b", 0, now);
        m
    }

    #[test]
    fn the_switch_is_on_unless_turned_off() {
        assert!(parse(None));
        for off in ["0", "off", "False", " no "] {
            assert!(!parse(Some(off)), "{off}");
        }
    }

    #[test]
    fn it_holds_only_while_the_card_is_two_signals_behind_and_at_most_two() {
        assert!(!may_hold(0, 5, 5), "the card has run everything");
        assert!(!may_hold(0, 4, 5), "the card runs the last one: nothing behind it");
        assert!(may_hold(0, 3, 5));
        assert!(may_hold(1, 3, 5));
        assert!(!may_hold(HELD_MOST, 0, 100), "never more than HELD_MOST");
    }

    #[test]
    fn held_submissions_go_in_one_call_with_the_next_their_signals_in_order() {
        let mut m = behind();
        let now = Instant::now();
        let c = m.submit("c", 0, now);
        let d = m.submit("d", 0, now);
        assert!(!m.signalled(c) && !m.signalled(d), "both held");
        m.submit("e", 0, now);
        assert_eq!(
            m.sent,
            ["call a", "signal 1", "call b", "signal 2", "call c+|+d+|+e", "signal 3", "signal 4", "signal 5"]
        );
    }

    #[test]
    fn every_observation_of_a_held_value_sends_it_first() {
        let now = Instant::now();
        // a wait on another queue, or a CPU wait, for the held value or later
        for target in [3, 4] {
            let mut m = behind();
            let c = m.submit("c", 0, now);
            assert_eq!(c, 3);
            assert_eq!(m.observe(target), Some(Why::Observed));
            assert!(m.signalled(c), "{target}");
        }
        // a wait for a value sent already leaves the hold alone
        let mut m = behind();
        let c = m.submit("c", 0, now);
        assert_eq!(m.observe(2), None);
        assert!(!m.signalled(c));
        // any call to the queue: a signal, a wait, a present, the present's copy
        for call in ["signal of the host's own", "wait for the compute queue", "present", "the present's copy"] {
            let mut m = behind();
            m.submit("c", 0, now);
            m.call(call);
            let at = m.sent.iter().position(|s| s == "signal 3").unwrap();
            assert!(at < m.sent.iter().position(|s| s == call).unwrap(), "{call}: held first");
        }
    }

    #[test]
    fn a_wait_across_queues_never_stands_behind_a_held_signal() {
        // The compute queue waits for graphics value 3, held; graphics then
        // waits for the compute queue's signal behind that wait. Were the
        // compute wait put on its queue with 3 held, neither would move.
        let now = Instant::now();
        let mut m = behind();
        let c = m.submit("c", 0, now);
        // `Host::order` asks before it puts the wait on the compute queue
        assert_eq!(m.observe(c), Some(Why::Observed));
        assert!(m.signalled(c), "the value is on the graphics queue before the compute queue waits for it");
        // graphics waiting for the compute queue is a graphics call: nothing held stays behind it
        let d = m.submit("d", 0, now);
        m.call("wait for the compute queue");
        assert!(m.signalled(d));
    }

    #[test]
    fn what_is_held_is_due_when_the_card_starts_the_last_sent_or_after_the_bound() {
        let t0 = Instant::now();
        let mut j = Join::default();
        assert!(matches!(j.due(t0, 0, 5), Err(_)), "nothing held");
        j.hold(6, t0);
        // the card on signal 3 of 5 sent: not yet; told to look again at 4
        assert_eq!(j.due(t0, 3, 5), Err((HOLD_MOST, 4)));
        // the card reached 4: it runs the last one sent, 5
        assert_eq!(j.due(t0, 4, 5), Ok(Why::Card));
        // however far behind, never longer than HOLD_MOST
        assert_eq!(j.due(t0 + HOLD_MOST, 0, 5), Ok(Why::Time));
        let half = HOLD_MOST / 2;
        assert_eq!(j.due(t0 + half, 0, 5), Err((HOLD_MOST - half, 4)));
        // a later hold does not move the bound of the first
        j.hold(7, t0 + half);
        assert_eq!(j.due(t0 + HOLD_MOST, 0, 5), Ok(Why::Time));
        assert_eq!(j.take(), vec![6, 7]);
        assert!(matches!(j.due(t0 + HOLD_MOST * 2, 0, 5), Err(_)), "nothing held after the take");
    }

    #[test]
    fn a_bound_of_two_held_keeps_every_third_submission_sent() {
        let now = Instant::now();
        let mut m = behind();
        for (k, list) in ["c", "d", "e", "f", "g", "h"].into_iter().enumerate() {
            m.submit(list, 0, now);
            assert!(m.join.held() <= HELD_MOST, "at {k}");
        }
        let calls = m.sent.iter().filter(|s| s.starts_with("call")).count();
        assert_eq!(calls, 2 + 2, "a, b, then c+d+e and f+g+h");
    }
}
