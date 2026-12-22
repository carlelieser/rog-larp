//! The ExecuteCommandLists calls inside a submission's existing fence groups.

#[derive(Default)]
pub(super) struct Scopes {
    named: super::FastMap<usize, bool>,
    /// An earlier list in the current `ExecuteCommandLists` scope read ray
    /// reconstruction's shared guides (which NGX or a copy may promote from
    /// `COMMON` via legacy state rules), so a subsequent conversion's enhanced
    /// barrier on those guides must start a new `ExecuteCommandLists` call
    /// after implicit state decay returns them to `COMMON`.
    rr_guides: bool,
    /// Where a new scope starts: the place in the submission's lists, and
    /// whether a barrier between the two may end the old one in place of a
    /// call of its own ([`Scopes::execute_joined`]).
    cuts: Vec<(usize, bool)>,
}

impl Scopes {
    pub(super) fn end(&mut self) {
        self.named.clear();
        self.rr_guides = false;
    }

    #[cfg(test)]
    pub(super) fn title(
        &mut self,
        first: usize,
        named: impl IntoIterator<Item = (usize, [bool; 2]), IntoIter: Clone>,
    ) {
        self.title_with_rr(first, named, false, false);
    }

    /// As [`Scopes::title`], for a list that may record an inline ray
    /// reconstruction conversion (`rr_inline`) or consume ray reconstruction's
    /// shared guides (`rr_used`, whether converted inline or in a prelude).
    pub(super) fn title_with_rr(
        &mut self,
        first: usize,
        named: impl IntoIterator<Item = (usize, [bool; 2]), IntoIter: Clone>,
        rr_inline: bool,
        rr_used: bool,
    ) {
        let uses = named
            .into_iter()
            .map(|(copy, [before, after])| (copy, before, after));
        if rr_inline && self.rr_guides {
            self.cuts.push((first, false));
            self.named.clear();
            self.rr_guides = false;
            let _ = crate::barriers::scope_cut(&mut self.named, uses);
        } else if crate::barriers::scope_cut(&mut self.named, uses) {
            self.cuts.push((first, true));
            self.rr_guides = false;
        }
        if rr_used {
            self.rr_guides = true;
        }
    }

    pub(super) fn copyback<T>(
        &mut self,
        lists: &mut Vec<T>,
        list: T,
        sources: &[(usize, bool, bool)],
    ) {
        if crate::barriers::scope_cut(&mut self.named, sources.iter().copied()) {
            self.cuts.push((lists.len(), true));
            self.rr_guides = false;
        }
        lists.push(list);
    }

    /// Ray reconstruction's conversion `list` ahead of a title list, which
    /// reads `sources`: as [`Scopes::copyback`], cut from lists that leave
    /// one of them without a sync, and cut from any earlier list in this
    /// scope that consumed the shared guides so their legacy read state decays
    /// back to `COMMON` before the enhanced barrier. The title list behind it
    /// is cut from it by [`Scopes::title_with_rr`] where that takes one of
    /// them without a sync.
    pub(super) fn rr_prelude<T>(
        &mut self,
        lists: &mut Vec<T>,
        list: T,
        sources: &[(usize, bool, bool)],
    ) {
        if self.rr_guides {
            self.cuts.push((lists.len(), false));
            self.named.clear();
            self.rr_guides = false;
            let _ = crate::barriers::scope_cut(&mut self.named, sources.iter().copied());
            lists.push(list);
            return;
        }
        self.copyback(lists, list, sources);
    }

    /// For `lists` from place `base` of the submission's, `len` of them, as
    /// one run of lists with barrier lists at its cuts
    /// ([`Scopes::execute_joined`]): how many barriers that takes, or None
    /// where a cut inside them must be a call.
    pub(super) fn barriers_within(&self, base: usize, len: usize) -> Option<usize> {
        let mut n = 0;
        for &(cut, joinable) in &self.cuts {
            let at = cut.saturating_sub(base);
            if cut > base && at < len {
                if !joinable {
                    return None;
                }
                n += 1;
            }
        }
        Some(n)
    }

    #[cfg(test)]
    pub(super) fn execute<T: Clone>(&self, lists: &[T], base: usize, call: impl FnMut(&[T])) {
        self.execute_joined(lists, base, || None, call);
    }

    /// Sends `lists` (from place `base` of the submission's) in calls, one
    /// for each scope. Where the old scope ends at a cut a barrier can end
    /// (`scope_cut`'s: an access with no sync before or after it, D3D12's
    /// rule for one `ExecuteCommandLists` call) and `barrier` gives a closed
    /// list of one barrier of all work and memory before against all after,
    /// that list goes between the two in the same call: what vkd3d-proton
    /// puts between two calls is that barrier alone (`super::ahead`). A cut
    /// for ray reconstruction's guides, which wants the legacy state decay
    /// at the end of a call, is always a call of its own.
    pub(super) fn execute_joined<T: Clone>(
        &self,
        lists: &[T],
        base: usize,
        mut barrier: impl FnMut() -> Option<T>,
        mut call: impl FnMut(&[T]),
    ) {
        let mut joined: Vec<T> = Vec::new();
        let mut from = 0;
        for &(cut, joinable) in &self.cuts {
            let at = cut.saturating_sub(base).min(lists.len());
            if at > from {
                joined.extend_from_slice(&lists[from..at]);
                from = at;
                match (joinable && at < lists.len()).then(&mut barrier).flatten() {
                    Some(b) => joined.push(b),
                    None => {
                        call(&joined);
                        joined.clear();
                    }
                }
            }
        }
        joined.extend_from_slice(&lists[from..]);
        if !joined.is_empty() {
            call(&joined);
        }
    }
}

pub(super) fn fence_groups<T, E>(
    lists: &[T],
    ends: &[usize],
    mut send: impl FnMut(&[T], usize, bool) -> Result<u64, E>,
) -> Result<(Vec<u64>, u64), E> {
    let mut marks = Vec::with_capacity(ends.len());
    let mut start = 0;
    for &end in ends {
        marks.push(send(&lists[start..end], start, false)?);
        start = end;
    }
    Ok((marks, send(&lists[start..], start, true)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Event {
        Execute(Vec<&'static str>),
        Signal(u64),
    }

    fn submit(
        scopes: &Scopes,
        lists: &[&'static str],
        ends: &[usize],
    ) -> (Vec<Event>, Vec<u64>, u64) {
        let mut events = Vec::new();
        let mut fence = 40;
        let (marks, last) = fence_groups(lists, ends, |group, base, _last| {
            scopes.execute(group, base, |call| {
                events.push(Event::Execute(call.to_vec()))
            });
            fence += 1;
            events.push(Event::Signal(fence));
            Ok::<_, std::convert::Infallible>(fence)
        })
        .unwrap();
        (events, marks, last)
    }

    #[test]
    fn barriers_cut_a_shader_read_without_a_barrier_before_sync_none() {
        use Event::*;
        let mut scopes = Scopes::default();
        // Only the keys from HostList::uses; no title barrier in the first list.
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [true, false])]);
        assert_eq!(
            submit(&scopes, &["shader read", "from undefined"], &[]),
            (
                vec![
                    Execute(vec!["shader read"]),
                    Execute(vec!["from undefined"]),
                    Signal(41)
                ],
                vec![],
                41,
            )
        );
    }

    /// The calls `execute_joined` makes of `lists`, a barrier given or not.
    fn joined(scopes: &Scopes, lists: &[&'static str], base: usize, barrier: bool) -> Vec<Vec<&'static str>> {
        let mut out = Vec::new();
        scopes.execute_joined(lists, base, || barrier.then_some("|"), |call| out.push(call.to_vec()));
        out
    }

    #[test]
    fn a_barrier_ends_a_scope_in_place_of_a_call() {
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(8, [false; 2])]);
        scopes.title(2, [(7, [true, false])]);
        scopes.title(3, [(7, [true, false])]);
        let lists = ["a", "b", "c", "d"];
        assert_eq!(joined(&scopes, &lists, 0, true), vec![vec!["a", "b", "|", "c", "|", "d"]]);
        // without a barrier list to give, a call each, as before
        assert_eq!(joined(&scopes, &lists, 0, false), vec![vec!["a", "b"], vec!["c"], vec!["d"]]);
        // from place 2 on: the cut at 2 is at the start, nothing goes ahead of it
        assert_eq!(joined(&scopes, &lists[2..], 2, true), vec![vec!["c", "|", "d"]]);
    }

    #[test]
    fn the_barriers_within_a_run_are_its_joinable_cuts() {
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.title(1, [(7, [true, false])]);
        scopes.title(2, [(7, [true, false])]);
        assert_eq!(scopes.barriers_within(0, 3), Some(2));
        assert_eq!(scopes.barriers_within(1, 2), Some(1), "the cut at its start is not within");
        assert_eq!(scopes.barriers_within(0, 1), Some(0));
        let mut rr = Scopes::default();
        rr.title_with_rr(0, [(7, [false; 2])], false, true);
        let mut lists = vec!["a"];
        rr.rr_prelude(&mut lists, "convert", &[(9, false, false)]);
        assert_eq!(rr.barriers_within(0, 2), None, "a cut for the guides is a call");
    }

    #[test]
    fn no_barrier_goes_behind_the_last_list() {
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        let mut lists = vec!["a"];
        scopes.copyback(&mut lists, "back", &[(7, true, false)]);
        assert_eq!(joined(&scopes, &lists, 0, true), vec![vec!["a", "|", "back"]]);
        // a cut at the very end of the lists sent leaves nothing behind it
        assert_eq!(joined(&scopes, &lists[..1], 0, true), vec![vec!["a"]]);
    }

    #[test]
    fn a_cut_for_the_guides_decay_stays_a_call() {
        let mut scopes = Scopes::default();
        scopes.title_with_rr(0, [(7, [false; 2])], false, true);
        let mut lists = vec!["a"];
        scopes.rr_prelude(&mut lists, "convert", &[(9, false, false)]);
        assert_eq!(joined(&scopes, &lists, 0, true), vec![vec!["a"], vec!["convert"]]);
    }

    #[test]
    fn barriers_do_not_split_work_for_an_access_before_a_group_fence() {
        use Event::*;
        let mut scopes = Scopes::default();
        scopes.title(0, [(7, [false; 2])]);
        scopes.end();
        scopes.title(1, [(8, [false; 2])]);
        scopes.title(2, [(7, [true, false])]);
        assert_eq!(
            submit(&scopes, &["read", "unrelated", "from undefined"], &[1]),
            (
                vec![
                    Execute(vec!["read"]),
                    Signal(41),
                    Execute(vec!["unrelated", "from undefined"]),
                    Signal(42)
                ],
                vec![41],
                42,
            )
        );
    }

    #[test]
    fn barriers_cut_around_a_conversion_where_a_list_discards_its_source() {
        use Event::*;
        let submitted = |before: [bool; 2], after: [bool; 2]| {
            let mut scopes = Scopes::default();
            let mut lists = vec!["draws"];
            scopes.title(0, [(7, before)]);
            scopes.rr_prelude(&mut lists, "conversion", &[(7, false, false)]);
            let start = lists.len();
            lists.extend(["fills", "dispatch"]);
            scopes.title(start, [(7, after)]);
            submit(&scopes, &lists, &[]).0
        };
        assert_eq!(
            submitted([false; 2], [false; 2]),
            [
                Execute(vec!["draws", "conversion", "fills", "dispatch"]),
                Signal(41)
            ]
        );
        // The dispatch's list discards the target: the fills stay with it.
        assert_eq!(
            submitted([false; 2], [true, false]),
            [
                Execute(vec!["draws", "conversion"]),
                Execute(vec!["fills", "dispatch"]),
                Signal(41)
            ]
        );
        // The list ahead leaves the target without a sync.
        assert_eq!(
            submitted([false, true], [false; 2]),
            [
                Execute(vec!["draws"]),
                Execute(vec!["conversion", "fills", "dispatch"]),
                Signal(41)
            ]
        );
    }

    #[test]
    fn barriers_cut_between_two_rr_conversions_in_one_submission() {
        use Event::*;
        // Prelude + prelude: cut right before the second prelude so the shared
        // guides decay from legacy read state back to COMMON.
        let mut scopes = Scopes::default();
        let mut lists = vec!["draws_a"];
        scopes.title(0, [(7, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv_1", &[(7, false, false)]);
        let start = lists.len();
        lists.push("dispatch_1");
        scopes.title_with_rr(start, [], false, true);
        let between = lists.len();
        lists.push("between");
        scopes.title(between, [(8, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv_2", &[]);
        let start2 = lists.len();
        lists.push("dispatch_2");
        scopes.title_with_rr(start2, [], false, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["draws_a", "conv_1", "dispatch_1", "between"]),
                Execute(vec!["conv_2", "dispatch_2"]),
                Signal(41)
            ]
        );

        // Inline + inline: cut right before the second inline conversion.
        let mut scopes = Scopes::default();
        let lists = vec!["inline_1", "between", "inline_2"];
        scopes.title_with_rr(0, [], true, true);
        scopes.title(1, []);
        scopes.title_with_rr(2, [], true, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["inline_1", "between"]),
                Execute(vec!["inline_2"]),
                Signal(41)
            ]
        );

        // A single RR dispatch produces zero extra cuts.
        let mut scopes = Scopes::default();
        let mut lists = vec!["draws"];
        scopes.title(0, [(7, [false; 2])]);
        scopes.rr_prelude(&mut lists, "conv", &[(7, false, false)]);
        let start = lists.len();
        lists.push("dispatch");
        scopes.title_with_rr(start, [], false, true);
        assert_eq!(
            submit(&scopes, &lists, &[]).0,
            [
                Execute(vec!["draws", "conv", "dispatch"]),
                Signal(41)
            ]
        );
    }

    #[test]
    fn barriers_cut_generated_copyback_after_discard_without_moving_fence_marks() {
        use Event::*;
        let mut lists = vec!["value write", "prelude", "discard"];
        let mut scopes = Scopes::default();
        scopes.title(1, [(7, [false, true])]);
        scopes.copyback(&mut lists, "readback", &[(7, true, true)]);
        // The late value write is marked immediately. Neither the cut before
        // the copy nor its return to UNDEFINED adds a signal of its own.
        assert_eq!(
            submit(&scopes, &lists, &[1]),
            (
                vec![
                    Execute(vec!["value write"]),
                    Signal(41),
                    Execute(vec!["prelude", "discard"]),
                    Execute(vec!["readback"]),
                    Signal(42)
                ],
                vec![41],
                42,
            )
        );
        // Synchronous, untimed: only the fence at the end of the submission.
        assert_eq!(
            submit(&scopes, &lists, &[]),
            (
                vec![
                    Execute(vec!["value write", "prelude", "discard"]),
                    Execute(vec!["readback"]),
                    Signal(41)
                ],
                vec![],
                41,
            )
        );
    }
}
