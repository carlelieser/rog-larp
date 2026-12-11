//! Streamed buffers held once on a card that shares the PC's memory.
//!
//! **Why.** A buffer whose memory lies in the streaming allocator's arena
//! (`crate::pager`) has a piece on the card (`crate::pieces`): its bytes,
//! copied from the arena when the title makes the buffer. On a card with
//! memory of its own those are two memories. On a card that shares the PC's
//! memory (UMA: an APU such as the ROG Ally's Z1 Extreme) they are the same
//! memory twice: a run on the Ally held 628 MB of pieces beside the same
//! bytes in the arena when it ran out of memory, with the title's streaming
//! pool held under its own budget for want of room.
//!
//! The arena's bytes cannot be the piece's: the GPU reads a process's own
//! memory only through `OpenExistingHeapFromAddress`, which needs a whole
//! committed allocation (the arena is one reservation), pins every page of
//! it (a block's texture pages, given back once the textures are on the
//! card, came back), stalls the next submission after any change to its
//! page tables (a discard, a protection change, a reset of the write watch:
//! 12 ms for 64 MB) and costs every submission 2.6 us per imported
//! allocation (10,000 pages: 29 ms). All measured on the Ally under
//! GE-Proton 11-17 (vkd3d-proton 3.2, RADV).
//!
//! **What is done instead.** The piece is the one copy, and the arena's
//! is given back, as the loaded textures' are (`crate::streamed::placed`):
//! - The pieces' buffers' chunks lie in heaps the CPU maps write-back
//!   (`crate::heaps::Kind::Shared`; the GPU reads them as fast as its own
//!   heaps there: a copy at 20.9 GB/s), and a piece's bytes are copied
//!   into them by the CPU at its making and at each fill, with no upload
//!   memory and no copy on a queue (`crate::pieces`).
//! - When the title has placed a streamed resource, the arena's 4 KiB
//!   pages that lie wholly in placed buffers' system copies, each byte of
//!   them in a piece, are made inaccessible and their content given back
//!   to the system, the pages left committed ([`give_up`]).
//! - A page is given its bytes back from the pieces, and its access, when
//!   anything reaches it: a fault of the title's or of the layer's own code
//!   ([`on_fault`]), a read or write of the layer's through the kernel
//!   (which fails on such a page instead of faulting: [`ensure`] first),
//!   and when a piece it was copied from is released while the arena still
//!   holds the page ([`piece_gone`]). A page the arena takes back is only
//!   made accessible again ([`forget`]): the allocator has decommitted it,
//!   or will. So a page somebody reads is held twice again, and only such
//!   pages.
//!
//! The title's CPU writes no placed buffer's bytes after the load (the
//! pieces' premise, `crate::pieces`); a write it would make anyway is
//! taken as on a page given its bytes back, and the piece, as before, does
//! not see it.
//!
//! On by default where the host device shares the PC's memory
//! (`crate::host::Host::is_uma`); `LARP_UMA_ONE_COPY=0` turns it off.
//!
//! Lock order: [`TABLE`] is taken under `crate::pieces`' state and never
//! before it; under it no other lock of the layer is taken. The fault
//! handler takes only [`TABLE`], and no code holding it touches a page it
//! has made inaccessible.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// The unit given back and restored: the kernel's page.
pub(crate) const PAGE: usize = 4096;

/// 0: not decided yet (the host device is not made); 1 off; 2 on.
static DECIDED: AtomicU8 = AtomicU8::new(0);

/// Whether streamed buffers are held once ([module comment](self)). Decided
/// at the first question asked with the host device made, and fixed then.
pub(crate) fn on() -> bool {
    match DECIDED.load(Relaxed) {
        1 => false,
        2 => true,
        _ => decide(),
    }
}

fn decide() -> bool {
    let Some(host) = crate::host::host_if_initialized() else { return false };
    let asked = std::env::var_os("LARP_UMA_ONE_COPY").is_some();
    let on = host.is_uma() && (!asked || larp_core::switch::on("LARP_UMA_ONE_COPY"));
    if DECIDED.compare_exchange(0, if on { 2 } else { 1 }, Relaxed, Relaxed).is_ok() {
        if on {
            tracing::info!(
                "streamed buffers held once: the card shares the PC's memory, so a streamed buffer's piece is the \
                 one copy of its bytes and the streaming arena's is given back (LARP_UMA_ONE_COPY=0 to keep both)"
            );
        } else if host.is_uma() {
            tracing::info!("LARP_UMA_ONE_COPY=0: streamed buffers keep their system copy beside their piece");
        }
    }
    DECIDED.load(Relaxed) == 2
}

/// A part of a page given back: `len` bytes at `off` in it, whose bytes are
/// at `src` (a piece's, in a mapped heap), and the piece's address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seg {
    pub(crate) off: u32,
    pub(crate) len: u32,
    pub(crate) src: usize,
    pub(crate) piece: u64,
}

#[derive(Default)]
struct Table {
    /// Pages given back, by address: where their bytes are.
    pages: BTreeMap<usize, Vec<Seg>>,
    /// The pages each piece gave bytes for (a page may be gone from `pages`
    /// since: passed over).
    by_piece: BTreeMap<u64, Vec<usize>>,
}

static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn table() -> std::sync::MutexGuard<'static, Option<Table>> {
    TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pages given back now; and since the start: pages given back, pages
/// restored by a fault, by a read or write through the kernel, by a piece's
/// release, pages made accessible with no bytes (the arena took them back),
/// pages the system refused to protect.
static HELD: AtomicUsize = AtomicUsize::new(0);
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
const GIVEN: usize = 0;
const FAULTS: usize = 1;
const ENSURED: usize = 2;
const RELEASED: usize = 3;
const FORGOTTEN: usize = 4;
const REFUSED: usize = 5;

/// `pages` (4 KiB, sorted, each with the parts that make all of its bytes)
/// are given back: made inaccessible, then their content let go, the range
/// left committed. A page given back already is passed over. Called by
/// `crate::pieces` when the title has placed a streamed resource, under the
/// pieces' state.
pub(crate) fn give_up(pages: Vec<(usize, Vec<Seg>)>) {
    if pages.is_empty() {
        return;
    }
    install();
    let mut g = table();
    let t = g.get_or_insert_with(Table::default);
    let fresh: Vec<(usize, Vec<Seg>)> = pages.into_iter().filter(|(p, _)| !t.pages.contains_key(p)).collect();
    // In runs of pages side by side: one protection and one discard a run.
    let mut i = 0;
    while i < fresh.len() {
        let mut j = i + 1;
        while j < fresh.len() && fresh[j].0 == fresh[j - 1].0 + PAGE {
            j += 1;
        }
        let (at, len) = (fresh[i].0, (j - i) * PAGE);
        if protect(at, len, false) {
            // SAFETY: committed arena pages made inaccessible just now: no
            // access reads them until the fault handler, which waits for
            // this lock, has given their bytes back.
            unsafe { discard(at, len) };
            for (page, segs) in &fresh[i..j] {
                for s in segs {
                    let list = t.by_piece.entry(s.piece).or_default();
                    if list.last() != Some(page) {
                        list.push(*page);
                    }
                }
                t.pages.insert(*page, segs.clone());
            }
            HELD.fetch_add(j - i, Relaxed);
            COUNTS[GIVEN].fetch_add((j - i) as u64, Relaxed);
        } else {
            COUNTS[REFUSED].fetch_add((j - i) as u64, Relaxed);
        }
        i = j;
    }
}

/// `[at, at + len)` inaccessible, or readable and writable again; whether
/// the system did it. `quiet`: a refusal is expected (pages the arena has
/// decommitted).
fn protect(at: usize, len: usize, open: bool) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_NOACCESS, PAGE_READWRITE, VirtualProtect};
    let mut old = 0;
    let to = if open { PAGE_READWRITE } else { PAGE_NOACCESS };
    // SAFETY: arena pages, committed by the streaming allocator.
    unsafe { VirtualProtect(at as *const _, len, to, &mut old) != 0 }
}

/// The content of committed pages `[at, at + len)` goes back to the system
/// (as `crate::streamed`'s `give_up` does for textures' pages).
///
/// # Safety
/// Nothing may need their bytes: they are made inaccessible first.
unsafe fn discard(at: usize, len: usize) {
    use windows_sys::Win32::System::Memory::{DiscardVirtualMemory, MEM_RESET, PAGE_NOACCESS, VirtualAlloc};
    // SAFETY: by the caller.
    if unsafe { DiscardVirtualMemory(at as *mut _, len) } != 0 {
        // SAFETY: as above; the protection is ignored for a reset.
        unsafe { VirtualAlloc(at as *const _, len, MEM_RESET, PAGE_NOACCESS) };
    }
}

/// Gives `page` its bytes and its access back, out of the table. With the
/// lock held.
fn restore(t: &mut Table, page: usize) -> bool {
    let Some(segs) = t.pages.remove(&page) else { return false };
    HELD.fetch_sub(1, Relaxed);
    if !protect(page, PAGE, true) {
        return false;
    }
    for s in &segs {
        // SAFETY: the page is accessible again; `src` is a piece's bytes in a
        // mapped heap, held while the piece is (a piece released gives its
        // pages back first: [`piece_gone`]).
        unsafe { std::ptr::copy_nonoverlapping(s.src as *const u8, (page + s.off as usize) as *mut u8, s.len as usize) };
    }
    true
}

/// Gives the pages given back in `[at, at + len)` their bytes and access
/// back: before the layer reads or writes them through the kernel, which
/// fails on an inaccessible page instead of faulting.
pub(crate) fn ensure(at: usize, len: usize) {
    if HELD.load(Relaxed) == 0 || !ours(at, len.max(1)) {
        return;
    }
    let mut g = table();
    let Some(t) = g.as_mut() else { return };
    let first = at & !(PAGE - 1);
    let pages: Vec<usize> = t.pages.range(first..at + len.max(1)).map(|(&p, _)| p).collect();
    for page in pages {
        if restore(t, page) {
            COUNTS[ENSURED].fetch_add(1, Relaxed);
        }
    }
}

/// The piece at `piece` is released: the pages it gave bytes for get them
/// back now (`restore`, while its bytes are still there), or only their
/// access where the arena takes them back (`restore` false: their content
/// is let go with them).
pub(crate) fn piece_gone(piece: u64, restore_bytes: bool) {
    if HELD.load(Relaxed) == 0 {
        return;
    }
    let mut g = table();
    let Some(t) = g.as_mut() else { return };
    let Some(pages) = t.by_piece.remove(&piece) else { return };
    for page in pages {
        if restore_bytes {
            if restore(t, page) {
                COUNTS[RELEASED].fetch_add(1, Relaxed);
            }
        } else if t.pages.remove(&page).is_some() {
            HELD.fetch_sub(1, Relaxed);
            // Refused where the arena has decommitted the page already.
            let _ = protect(page, PAGE, true);
            COUNTS[FORGOTTEN].fetch_add(1, Relaxed);
        }
    }
}

/// The arena takes `[at, at + len)` back: pages given back there are made
/// accessible again with no bytes (the arena has decommitted them, or will).
pub(crate) fn forget(at: usize, len: usize) {
    if HELD.load(Relaxed) == 0 {
        return;
    }
    let mut g = table();
    let Some(t) = g.as_mut() else { return };
    let first = at & !(PAGE - 1);
    let pages: Vec<usize> = t.pages.range(first..at + len.max(1)).map(|(&p, _)| p).collect();
    for page in pages {
        t.pages.remove(&page);
        HELD.fetch_sub(1, Relaxed);
        let _ = protect(page, PAGE, true);
        COUNTS[FORGOTTEN].fetch_add(1, Relaxed);
    }
}

/// Whether `[at, at + len)` lies where pages are given back: the arena; in
/// tests, also memory a test names.
fn ours(at: usize, len: usize) -> bool {
    #[cfg(test)]
    {
        let [a, n] = [TEST_RANGE[0].load(Relaxed), TEST_RANGE[1].load(Relaxed)];
        if n != 0 && at >= a && at + len <= a + n {
            return true;
        }
    }
    crate::pager::in_arena(at, len)
}

#[cfg(test)]
static TEST_RANGE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// Whether `page` is committed, readable and writable now.
fn open_now(page: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualQuery};
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query into a structure of its size.
    let n = unsafe { VirtualQuery(page as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
    n != 0 && info.State == MEM_COMMIT && (info.Protect == PAGE_READWRITE || info.Protect == PAGE_EXECUTE_READWRITE)
}

/// An access violation at a page given back: its bytes and access come
/// back, and the access runs again. One at a page another thread restored
/// meanwhile runs again too. Anything else is not ours.
unsafe extern "system" fn on_fault(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH};
    // SAFETY: the system passes the exception being dispatched.
    let r = unsafe { &*(*info).ExceptionRecord };
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let at = r.ExceptionInformation[1];
    if COUNTS[GIVEN].load(Relaxed) == 0 || !ours(at, 1) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let page = at & !(PAGE - 1);
    {
        let mut g = table();
        if let Some(t) = g.as_mut()
            && t.pages.contains_key(&page)
        {
            if restore(t, page) {
                COUNTS[FAULTS].fetch_add(1, Relaxed);
                return EXCEPTION_CONTINUE_EXECUTION;
            }
            return EXCEPTION_CONTINUE_SEARCH;
        }
    }
    // Restored by another thread between the fault and the lock.
    if open_now(page) { EXCEPTION_CONTINUE_EXECUTION } else { EXCEPTION_CONTINUE_SEARCH }
}

fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: the handler takes only access violations at pages it gave
    // back, restores them and runs the access again.
    ONCE.call_once(|| unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(on_fault));
    });
}

/// For the layer's memory line (`crate::hostmem`): what is held once now,
/// and what came back since the start; empty while nothing was given back.
pub(crate) fn line() -> String {
    let c = |i: usize| COUNTS[i].load(Relaxed);
    if c(GIVEN) == 0 {
        return String::new();
    }
    let mb = |pages: u64| format!("{:.1}", (pages * PAGE as u64) as f64 / 1048576.0);
    format!(
        "; streamed buffers held once (LARP_UMA_ONE_COPY): the arena's copies given back now {} MB, since the start {} \
         MB; given their bytes back since the start {} MB by a fault, {} MB for a read through the kernel, {} MB at a \
         buffer's end; let go with the arena {} MB; refused {} MB",
        mb(HELD.load(Relaxed) as u64),
        mb(c(GIVEN)),
        mb(c(FAULTS)),
        mb(c(ENSURED)),
        mb(c(RELEASED)),
        mb(c(FORGOTTEN)),
        mb(c(REFUSED))
    )
}

/// The pages of `[start, end)` that lie wholly in `parts` (system ranges,
/// each with where its bytes are and its piece: `(from, to, src, piece)`),
/// with the parts that make each: every byte of such a page from the first
/// part, in `parts`' order, that holds it.
pub(crate) fn covered(start: usize, end: usize, parts: &[(usize, usize, usize, u64)]) -> Vec<(usize, Vec<Seg>)> {
    let mut out = Vec::new();
    let mut page = start.next_multiple_of(PAGE);
    while page + PAGE <= end {
        let mut segs = Vec::new();
        let mut at = page;
        let stop = page + PAGE;
        while at < stop {
            // The part holding `at` that reaches furthest.
            let Some(&(from, to, src, piece)) =
                parts.iter().filter(|&&(from, to, ..)| from <= at && at < to).max_by_key(|&&(_, to, ..)| to)
            else {
                break;
            };
            let until = to.min(stop);
            segs.push(Seg { off: (at - page) as u32, len: (until - at) as u32, src: src + (at - from), piece });
            at = until;
        }
        if at == stop {
            out.push((page, segs));
        }
        page += PAGE;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_counts_only_when_its_every_byte_lies_in_a_part() {
        let p = PAGE;
        // One part over two pages and a half: the two whole pages.
        let parts = [(p, 3 * p + 100, 0x10_0000, 1)];
        let got = covered(0, 8 * p, &parts);
        assert_eq!(got.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [p, 2 * p]);
        assert_eq!(got[1].1, [Seg { off: 0, len: p as u32, src: 0x10_0000 + p, piece: 1 }]);
    }

    #[test]
    fn parts_side_by_side_make_a_page_together() {
        let p = PAGE;
        // Two buffers meeting inside a page, from two pieces.
        let parts = [(p, p + 1000, 0x10_0000, 1), (p + 1000, 2 * p, 0x20_0000, 2)];
        let got = covered(0, 4 * p, &parts);
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].1,
            [
                Seg { off: 0, len: 1000, src: 0x10_0000, piece: 1 },
                Seg { off: 1000, len: (p - 1000) as u32, src: 0x20_0000, piece: 2 },
            ]
        );
    }

    #[test]
    fn a_gap_leaves_the_page_out() {
        let p = PAGE;
        let parts = [(p, p + 1000, 0x10_0000, 1), (p + 1001, 2 * p, 0x20_0000, 2)];
        assert!(covered(0, 4 * p, &parts).is_empty());
    }

    #[test]
    fn overlapping_parts_take_the_one_reaching_furthest() {
        let p = PAGE;
        // Two buffer objects over the same bytes, one longer.
        let parts = [(p, p + 100, 0x10_0000, 1), (p, 2 * p, 0x20_0000, 2)];
        let got = covered(0, 2 * p, &parts);
        assert_eq!(got[0].1, [Seg { off: 0, len: p as u32, src: 0x20_0000, piece: 2 }]);
    }

    /// Real memory: pages given back read their bytes back through a fault,
    /// a kernel read after `ensure`, a piece's end; one the arena takes back
    /// is open with no bytes.
    #[test]
    fn pages_given_back_come_back_whole() {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let n = 8 * PAGE;
        // SAFETY: a fresh allocation of ours.
        let mem = unsafe { VirtualAlloc(std::ptr::null(), n, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(mem, 0);
        let fill = |i: usize| (i * 7 + i / 4096) as u8;
        for i in 0..n {
            // SAFETY: inside the allocation.
            unsafe { *((mem + i) as *mut u8) = fill(i) };
        }
        // The "piece": a copy elsewhere, two pieces over pages 1-4.
        let copy: Vec<u8> = (0..n).map(fill).collect();
        let src = copy.as_ptr() as usize;
        TEST_RANGE[0].store(mem, Relaxed);
        TEST_RANGE[1].store(n, Relaxed);
        let parts = [(mem + PAGE, mem + 3 * PAGE + 100, src + PAGE, 7), (mem + 3 * PAGE + 100, mem + 5 * PAGE, src + 3 * PAGE + 100, 8)];
        let pages = covered(mem, mem + n, &parts);
        assert_eq!(pages.len(), 4);
        give_up(pages);
        assert!(!open_now(mem + PAGE) && !open_now(mem + 4 * PAGE) && open_now(mem));
        // A fault: page 1 read in place.
        // SAFETY: inside the allocation; the handler opens it.
        let got = unsafe { std::ptr::read_volatile((mem + PAGE + 5) as *const u8) };
        assert_eq!(got, fill(PAGE + 5));
        assert!(open_now(mem + PAGE));
        // A kernel read of page 2 fails, unless `ensure` ran first.
        let mut out = vec![0u8; PAGE];
        let mut done = 0;
        let read = |out: &mut Vec<u8>, done: &mut usize| unsafe {
            ReadProcessMemory(GetCurrentProcess(), (mem + 2 * PAGE) as *const _, out.as_mut_ptr().cast(), PAGE, done) != 0
        };
        assert!(!read(&mut out, &mut done));
        ensure(mem + 2 * PAGE, PAGE);
        assert!(read(&mut out, &mut done));
        assert_eq!(out, copy[2 * PAGE..3 * PAGE]);
        // Piece 8 ends: pages 3 (its part and piece 7's) and 4 come back.
        piece_gone(8, true);
        for page in [3, 4] {
            assert!(open_now(mem + page * PAGE));
            // SAFETY: open again.
            let bytes = unsafe { std::slice::from_raw_parts((mem + page * PAGE) as *const u8, PAGE) };
            assert_eq!(bytes, &copy[page * PAGE..(page + 1) * PAGE]);
        }
        assert_eq!(HELD.load(Relaxed), 0);
        // Given back again, then taken back by the arena: open, no bytes.
        give_up(covered(mem, mem + n, &parts));
        forget(mem, n);
        assert!(open_now(mem + 2 * PAGE));
        // SAFETY: open again.
        assert_eq!(unsafe { *((mem + 2 * PAGE + 9) as *const u8) }, 0);
        piece_gone(7, true);
        piece_gone(8, true);
        TEST_RANGE[1].store(0, Relaxed);
        // SAFETY: ours, nothing in it is used any more.
        unsafe { VirtualFree(mem as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn pages_outside_the_range_are_not_given() {
        let p = PAGE;
        let parts = [(0, 10 * p, 0x10_0000, 1)];
        // The range is a chunk inside the part: only its whole pages.
        let got = covered(p + 1, 4 * p, &parts);
        assert_eq!(got.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [2 * p, 3 * p]);
    }
}
