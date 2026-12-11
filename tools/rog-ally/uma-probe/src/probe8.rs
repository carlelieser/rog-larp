//! Eighth probe: protect + discard + fault-in on write-watched memory under Wine.

use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::*;

use crate::{Gpu, MB, counters, pattern};

static BASE: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static LEN: AtomicU64 = AtomicU64::new(0);
static SAVED: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static FAULTS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    unsafe {
        let r = &*(*info).ExceptionRecord;
        if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let at = r.ExceptionInformation[1];
        let base = BASE.load(Ordering::Relaxed) as usize;
        if at < base || at >= base + LEN.load(Ordering::Relaxed) as usize {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let page = at & !4095;
        let mut old = PAGE_PROTECTION_FLAGS::default();
        if VirtualProtect(page as *const _, 4096, PAGE_READWRITE, &mut old).is_err() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        std::ptr::copy_nonoverlapping(SAVED.load(Ordering::Relaxed).add(page - base), page as *mut u8, 4096);
        FAULTS.fetch_add(1, Ordering::Relaxed);
        EXCEPTION_CONTINUE_EXECUTION
    }
}

pub fn run(_gpu: &mut Gpu, _dev3: &ID3D12Device3) -> Result<()> {
    let size = 512 * MB;
    let mem: *mut u8 = unsafe { VirtualAlloc(None, size, MEM_RESERVE | MEM_COMMIT | VIRTUAL_ALLOCATION_TYPE(0x0020_0000), PAGE_READWRITE).cast() };
    println!("write-watched 512 MB: {}", !mem.is_null());
    let w = unsafe { std::slice::from_raw_parts_mut(mem.cast::<u32>(), size / 4) };
    for (i, x) in w.iter_mut().enumerate() {
        *x = pattern(i, 9);
    }
    let saved = w.to_vec();
    SAVED.store(saved.as_ptr() as *mut u8, Ordering::Relaxed);
    BASE.store(mem, Ordering::Relaxed);
    LEN.store(size as u64, Ordering::Relaxed);
    unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
    counters("written");
    let t = Instant::now();
    let mut old = PAGE_PROTECTION_FLAGS::default();
    unsafe { VirtualProtect(mem.cast(), size, PAGE_NOACCESS, &mut old)? };
    let d = unsafe { DiscardVirtualMemory(std::slice::from_raw_parts_mut(mem, size)) };
    println!("protect + discard 512 MB: discard result {d}, {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    counters("protected and discarded");
    let mut buf = vec![0u8; 4096];
    let mut done = 0;
    let rpm = unsafe { ReadProcessMemory(GetCurrentProcess(), mem.add(8192).cast(), buf.as_mut_ptr().cast(), 4096, Some(&mut done)) };
    println!("ReadProcessMemory of a protected page: {:?} ({done} bytes)", rpm.map(|_| "ok"));
    // Reads of every 16th page fault in.
    let t = Instant::now();
    let mut bad = 0;
    let n = size / 4096 / 16;
    for k in 0..n {
        let i = k * 16 * 1024 + 7;
        if unsafe { std::ptr::read_volatile(mem.cast::<u32>().add(i)) } != pattern(i, 9) {
            bad += 1;
        }
    }
    let el = t.elapsed().as_secs_f64();
    println!(
        "{n} reads of protected pages: {} faults handled, {bad} wrong, {:.1} us per fault",
        FAULTS.load(Ordering::Relaxed),
        el * 1e6 / n as f64
    );
    counters("after the faults");
    // A write to another protected page.
    unsafe { mem.add(4096 * 3 + 5).write_volatile(0x42) };
    println!("write to a protected page: kept {} (0x42), rest of page intact {}", unsafe { *mem.add(4096 * 3 + 5) }, unsafe { *mem.cast::<u32>().add(1024 * 3) } == pattern(1024 * 3, 9));
    // GetWriteWatch over it still answers.
    let mut found = vec![std::ptr::null_mut::<std::ffi::c_void>(); 200000];
    let mut count = found.len();
    let mut gran = 0u32;
    let r = unsafe { GetWriteWatch(0, mem.cast(), size, Some(found.as_mut_ptr()), Some(&mut count), Some(&mut gran)) };
    println!("GetWriteWatch afterwards: result {r}, {count} pages written");
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };
    let _ = HANDLE::default();
    Ok(())
}
