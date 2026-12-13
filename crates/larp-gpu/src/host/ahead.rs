//! Lists of the layer's own that go ahead of a submission's lists, sent in
//! one `ExecuteCommandLists` call with what follows them on the graphics
//! queue.
//!
//! Under vkd3d-proton each call is a job of its own for the kernel, and
//! amdgpu keeps two jobs on the card at a time (`sched_hw_submission`): the
//! next goes there when a kernel thread has woken for the end of the first.
//! A job of a few copies is over before that, and the card stands idle with
//! work queued behind it. Nearly every submission has such a list ahead of
//! it, so they are held here until the next call to the queue, whichever it
//! is ([`super::Host::with_queue`]): another call takes them in front of its
//! own lists, anything else (a signal, a wait, tile mappings, a present)
//! comes behind a call for them alone. Their place in the queue's order is
//! the one they were given.
//!
//! What vkd3d-proton does between two calls is one barrier, all work and
//! memory before against all after, at the end of each
//! (`d3d12_command_queue_ExecuteCommandLists`); each list held ends with the
//! same ([`close`]). On Windows' own D3D12 the end of a call also takes
//! buffers back to the common state, which no barrier does, so there every
//! list goes at once, as a call of its own ([`holds`]).

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// Whether lists are held for the call behind them.
pub(crate) fn holds() -> bool {
    super::on_wine()
}

/// Ends and closes `list`, to be held: behind everything in it stands what
/// vkd3d-proton puts at the end of a call.
pub(super) fn close(list: &ID3D12GraphicsCommandList) -> windows::core::Result<ID3D12CommandList> {
    let all = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    };
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &all },
    };
    // SAFETY: an open list of the caller's; the barrier outlives the call.
    unsafe {
        list.cast::<ID3D12GraphicsCommandList7>()?.Barrier(&[group]);
        list.Close()?;
    }
    list.cast()
}

/// What went to the graphics queue since the last report.
pub(super) enum Count {
    /// Calls with a submission's lists.
    Calls,
    /// Of them, those beyond one for each group: cuts at barriers (`super::scopes`).
    Cuts,
    /// Lists of the layer's own that went in such a call.
    Joined,
    /// Calls for held lists alone.
    Alone,
    /// Value writes not signalled behind, no other queue being there to wait.
    Unmarked,
    /// Submissions not split (`super::sendprep`), the card being behind.
    Whole,
}

static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(super) fn count(what: Count, n: usize) {
    COUNTS[what as usize].fetch_add(n as u64, Ordering::Relaxed);
}

/// The report's line, behind the card's times (`crate::cardzones`).
pub(crate) fn report(frames: f64) {
    let [calls, cuts, joined, alone, unmarked, whole] =
        COUNTS.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::info!(
        "calls to the graphics queue (LARP_CARD_TIMES), per frame over {frames:.0} frames: {calls:.1} with submissions' \
         lists, {cuts:.1} of them cut off at a barrier; the layer's own lists ahead of them: {joined:.1} in those calls, \
         {alone:.1} calls for them alone; {unmarked:.1} value writes with no signal of their own, {whole:.1} submissions \
         not split with the card behind"
    );
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// A chain of copies over held lists and the calls behind them: each
    /// reads what the one before wrote, in one call or not.
    #[test]
    fn held_lists_run_in_their_place() {
        let Some(host) = host() else { return };
        if !super::holds() {
            return;
        }
        let buffer = |name: &str| {
            let made = host.uav_buffer(Pool::Copies, 1 << 20).expect("a buffer");
            super::super::name(&made, || name.into());
            made
        };
        let (a, b, c) = (buffer("a"), buffer("b"), buffer("c"));
        let (up, at) = host.upload_buffer(Pool::Upload, 1 << 20).expect("upload memory");
        for round in 0..8u32 {
            let words = |i: usize| round.wrapping_mul(0x9e37_79b9) ^ i as u32;
            // SAFETY: the upload buffer's mapped memory, which no list reads now.
            let mapped = unsafe { std::slice::from_raw_parts_mut(at.cast::<u32>(), 1 << 18) };
            mapped.iter_mut().enumerate().for_each(|(i, w)| *w = words(i));
            let back = host.read_back_buffer(Pool::Copies, 1 << 20).expect("read-back memory");
            let copy = |to: &ID3D12Resource, from: &ID3D12Resource| {
                let (allocator, list) = host.own_pair().expect("a list");
                // SAFETY: a closed list of ours on its allocator; live buffers.
                unsafe {
                    allocator.Reset().unwrap();
                    list.Reset(&allocator, None).unwrap();
                    list.CopyBufferRegion(to, 0, from, 0, 1 << 20);
                }
                (allocator, list)
            };
            let (first, second, third, last) = (copy(&a, &up), copy(&b, &a), copy(&c, &b), copy(&back, &c));
            host.send_ahead(&first.1).unwrap();
            host.send_ahead(&second.1).unwrap();
            // SAFETY: an open list of ours.
            unsafe { last.1.Close() }.unwrap();
            let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            if round % 2 == 1 {
                // A signal between: those held so far go ahead of it.
                host.signal(&mut submitted, crate::queues::GRAPHICS).unwrap();
                assert!(host.ahead.lock().unwrap().is_empty(), "a signal went past held lists");
            }
            host.send_ahead(&third.1).unwrap();
            assert!(!host.ahead.lock().unwrap().is_empty());
            let lists = [last.1.cast().ok()];
            let value = host
                .send_lists(&mut submitted, crate::queues::GRAPHICS, &lists, &scopes::Scopes::default(), 0)
                .unwrap();
            assert!(host.ahead.lock().unwrap().is_empty(), "a call left held lists behind");
            drop(submitted);
            // SAFETY: the fence is live; a null event waits in the call.
            unsafe { host.fences[crate::queues::GRAPHICS].SetEventOnCompletion(value, HANDLE::default()) }.unwrap();
            let mut mapped = std::ptr::null_mut();
            // SAFETY: a read-back buffer of this size; its copy has run.
            let read = unsafe {
                back.Map(0, None, Some(&mut mapped)).unwrap();
                std::slice::from_raw_parts(mapped.cast::<u32>(), 1 << 18)
            };
            assert!(read.iter().enumerate().all(|(i, &w)| w == words(i)), "round {round}: a list ran out of its place");
        }
    }
}
