//! Host objects let go off the title's threads. What a title list's reset
//! evicts (bind buffers its thread's spares keep no room for,
//! `crate::host::RecycledBindBuffers`) is a release of a host resource,
//! which frees its memory in the host driver and can take milliseconds on
//! the thread that does it. Those go here, each tagged with the last
//! submission started when it was handed over, and are released on a
//! thread of this module's once that submission has finished
//! (`crate::host::finished`): whatever submission last used them, it began
//! no later than that, so the card is done with them, even were a reset
//! ever to come before its list's last submission finished.
//!
//! Only objects whose release has no effect but the release go here: the
//! host resources hold their own references to what they need (a placed
//! resource to its heap), so the order of the releases does not count.
//!
//! [`run_soon`] is the same off-thread place for host work already allowed
//! now, that the thread asking need not wait for: a command allocator's
//! reset and return to its thread's pool (`crate::allocators`), which resets
//! every command buffer recorded from it in the host driver (RADV frees
//! each one's extra command stream chunks and upload buffers there). Jobs
//! run one at a time, in the order asked.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

/// Something let go once submission `.0` has finished.
struct Held(u64, Box<dyn Send>);

struct Queue {
    held: VecDeque<Held>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { held: VecDeque::new() });
static MOVED: Condvar = Condvar::new();

/// How often the thread looks at the finished count while it holds
/// something (the count moves at landings, which do not wake it).
const LOOK: Duration = Duration::from_millis(2);

/// `what`, released on this module's thread once the submission started
/// last has finished.
pub(crate) fn later<T: Send + 'static>(what: T) {
    later_after(crate::host::started(), what);
}

fn later_after<T: Send + 'static>(after: u64, what: T) {
    start();
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.held.push_back(Held(after, Box::new(what)));
    drop(q);
    MOVED.notify_one();
}

fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("larp: releases".into()).spawn(|| loop {
            let gone = take_due(crate::host::finished(), &QUEUE, Some(&MOVED));
            drop(gone);
        });
    });
}

/// The held things due once `finished` has finished, in the order handed
/// over; waits for one to come while none is held (`moved`, or returns
/// at once without it).
fn take_due(finished: u64, queue: &Mutex<Queue>, moved: Option<&Condvar>) -> Vec<Box<dyn Send>> {
    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(moved) = moved {
        if q.held.is_empty() {
            q = moved.wait(q).unwrap_or_else(|e| e.into_inner());
        } else {
            q = moved.wait_timeout(q, LOOK).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
    let mut due = Vec::new();
    // Tags only grow in the order handed over (`started` is monotonic), so
    // the due ones are a prefix.
    while q.held.front().is_some_and(|h| h.0 <= finished) {
        if let Some(Held(_, what)) = q.held.pop_front() {
            due.push(what);
        }
    }
    due
}

/// Jobs for [`run_soon`]'s thread, in the order asked.
static JOBS: Mutex<VecDeque<Box<dyn FnOnce() + Send>>> = Mutex::new(VecDeque::new());
static JOB_ADDED: Condvar = Condvar::new();

/// `job`, run on this module's jobs thread, after the jobs asked before it.
pub(crate) fn run_soon(job: impl FnOnce() + Send + 'static) {
    static STARTED: OnceLock<bool> = OnceLock::new();
    let started = *STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("larp: allocator resets".into())
            .spawn(|| loop {
                let job = next_job(&JOBS, &JOB_ADDED);
                job();
            })
            .is_ok()
    });
    if !started {
        // No thread to run it on: here, as before.
        job();
        return;
    }
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).push_back(Box::new(job));
    JOB_ADDED.notify_one();
}

/// The next job, waiting for one while there is none.
fn next_job(jobs: &Mutex<VecDeque<Box<dyn FnOnce() + Send>>>, added: &Condvar) -> Box<dyn FnOnce() + Send> {
    let mut q = jobs.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(job) = q.pop_front() {
            return job;
        }
        q = added.wait(q).unwrap_or_else(|e| e.into_inner());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counts its drop.
    struct Dropped(Arc<AtomicUsize>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Jobs run in the order asked, each once.
    #[test]
    fn jobs_run_once_each_in_the_order_asked() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..32u32 {
            let tx = tx.clone();
            run_soon(move || tx.send(i).unwrap());
        }
        let got: Vec<u32> = (0..32).map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        assert_eq!(got, (0..32).collect::<Vec<_>>());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "each runs once");
    }

    /// Nothing is released before the submission it waits for has
    /// finished; then everything up to it, in the order handed over.
    #[test]
    fn nothing_is_released_before_its_submission_finished() {
        let queue = Mutex::new(Queue { held: VecDeque::new() });
        let gone = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(Vec::new()));
        struct Named(u32, Arc<Mutex<Vec<u32>>>, #[allow(dead_code)] Dropped);
        impl Drop for Named {
            fn drop(&mut self) {
                self.1.lock().unwrap().push(self.0);
            }
        }
        for (i, after) in [(1u32, 5u64), (2, 5), (3, 7), (4, 9)] {
            queue.lock().unwrap().held.push_back(Held(
                after,
                Box::new(Named(i, order.clone(), Dropped(gone.clone()))),
            ));
        }
        drop(take_due(4, &queue, None));
        assert_eq!(gone.load(Ordering::SeqCst), 0, "submission 5 has not finished");
        drop(take_due(6, &queue, None));
        assert_eq!(gone.load(Ordering::SeqCst), 2);
        drop(take_due(8, &queue, None));
        assert_eq!(gone.load(Ordering::SeqCst), 3);
        drop(take_due(9, &queue, None));
        assert_eq!(gone.load(Ordering::SeqCst), 4);
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 3, 4]);
        assert!(queue.lock().unwrap().held.is_empty());
    }
}
