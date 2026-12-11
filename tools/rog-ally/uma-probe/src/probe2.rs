//! Second probe: what the pager's arena would need for imported pieces.
//! 1. Placeholders: split, replace with a committed allocation, import,
//!    release back to a placeholder, coalesce; cycles timed.
//! 2. A write-watched allocation imported: correct after resets, and what
//!    a reset costs the next submissions.
//! 3. VirtualProtect cycles on imported memory: the same.

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::*;

use crate::{Gpu, MB, import, pattern, placed};

const MEM_WRITE_WATCH: VIRTUAL_ALLOCATION_TYPE = VIRTUAL_ALLOCATION_TYPE(0x0020_0000);
const PRESERVE: VIRTUAL_FREE_TYPE = VIRTUAL_FREE_TYPE(0x8000 | 0x2);
const COALESCE: VIRTUAL_FREE_TYPE = VIRTUAL_FREE_TYPE(0x8000 | 0x1);

fn alloc2(base: *const u8, size: usize, kind: VIRTUAL_ALLOCATION_TYPE, protect: u32) -> *mut u8 {
    unsafe {
        VirtualAlloc2(Some(GetCurrentProcess()), Some(base.cast()), size, kind, protect, None).cast()
    }
}

fn read_check(gpu: &mut Gpu, src: &ID3D12Resource, size: usize, seed: u32, dst: &ID3D12Resource, back: &ID3D12Resource) -> Result<usize> {
    gpu.run(|l| unsafe { l.CopyBufferRegion(dst, 0, src, 0, size as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(back, 0, dst, 0, size as u64) })?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), size / 4);
        let bad = got.iter().enumerate().filter(|&(i, &w)| w != pattern(i, seed)).count();
        back.Unmap(0, None);
        Ok(bad)
    }
}

fn fill(mem: *mut u8, size: usize, seed: u32) {
    let w = unsafe { std::slice::from_raw_parts_mut(mem.cast::<u32>(), size / 4) };
    for (i, x) in w.iter_mut().enumerate() {
        *x = pattern(i, seed);
    }
}

pub fn run(gpu: &mut Gpu, dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let size = 32 * MB;
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let back = gpu.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let ok = |bad: usize| if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") };

    // ---- 1. placeholders
    println!("\n== P1. placeholders");
    let whole = 64 * MB;
    let base = alloc2(std::ptr::null(), whole, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS.0);
    if base.is_null() {
        println!("  placeholder reserve: FAILED {:?}", Error::from_thread());
        return Ok(());
    }
    println!("  placeholder reserve 64 MB: ok");
    let mid = unsafe { base.add(16 * MB) };
    let r = unsafe { VirtualFree(mid.cast(), size, PRESERVE) };
    println!("  split [16, 48) MB: {:?}", r.as_ref().map(|_| "ok"));
    for (name, kind) in [
        ("MEM_REPLACE_PLACEHOLDER|COMMIT|WRITE_WATCH", MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER | MEM_WRITE_WATCH),
        ("MEM_REPLACE_PLACEHOLDER|COMMIT", MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER),
    ] {
        let at = alloc2(mid, size, kind, PAGE_READWRITE.0);
        if at.is_null() {
            println!("  replace with {name}: FAILED {:?}", Error::from_thread());
            continue;
        }
        println!("  replace with {name}: ok at +{} MB", (at as usize - base as usize) / MB);
        fill(at, size, 3);
        match import(dev3, at) {
            Ok(heap) => {
                println!("    import: ok, heap {} MB", unsafe { heap.GetDesc() }.SizeInBytes / MB as u64);
                let res = placed(&dev, &heap, size as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?;
                println!("    GPU reads it: {}", ok(read_check(gpu, &res, size, 3, &dst, &back)?));
                drop(res);
                drop(heap);
            }
            Err(e) => println!("    import: FAILED {e:?}"),
        }
        let r = unsafe { VirtualFree(at.cast(), size, PRESERVE) };
        println!("    back to a placeholder: {:?}", r.as_ref().map(|_| "ok"));
    }
    let r = unsafe { VirtualFree(base.cast(), whole, COALESCE) };
    println!("  coalesce the three placeholders: {:?}", r.as_ref().map(|_| "ok"));

    // Cycles as a pager would do them: blocks of 64 KiB .. 1 MB at
    // different places of one placeholder, each split, replaced, imported,
    // a buffer placed, released, made a placeholder again, coalesced.
    let n = 2000;
    let (mut t_split, mut t_alloc, mut t_import, mut t_release, mut t_free) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut failures = 0;
    for i in 0..n {
        let len = (64 << 10) << (i % 5);
        let at = unsafe { base.add(((i * 7919) % 900) * (64 << 10)) };
        let t = Instant::now();
        // The whole is one placeholder again here: split [at, at+len).
        if unsafe { VirtualFree(at.cast(), len, PRESERVE) }.is_err() {
            failures += 1;
            continue;
        }
        t_split += t.elapsed().as_secs_f64();
        let t = Instant::now();
        let p = alloc2(at, len, MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE.0);
        t_alloc += t.elapsed().as_secs_f64();
        if p.is_null() {
            failures += 1;
            continue;
        }
        unsafe { p.write_volatile(1) };
        let t = Instant::now();
        let heap = import(dev3, p);
        let res = heap.as_ref().ok().and_then(|h| placed(&dev, h, len as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER).ok());
        t_import += t.elapsed().as_secs_f64();
        if res.is_none() {
            failures += 1;
        }
        let t = Instant::now();
        drop(res);
        drop(heap);
        t_release += t.elapsed().as_secs_f64();
        let t = Instant::now();
        let a = unsafe { VirtualFree(p.cast(), len, PRESERVE) };
        let b = unsafe { VirtualFree(base.cast(), whole, COALESCE) };
        t_free += t.elapsed().as_secs_f64();
        if a.is_err() || b.is_err() {
            failures += 1;
            println!("  cycle {i}: placeholder back {a:?}, coalesce {b:?}");
            break;
        }
    }
    let us = |s: f64| s * 1e6 / n as f64;
    println!(
        "  {n} block cycles (64 KiB..1 MB): {failures} failed; per cycle: split {:.1} us, commit {:.1} us, import+place {:.1} us, release {:.1} us, back to placeholder+coalesce {:.1} us",
        us(t_split),
        us(t_alloc),
        us(t_import),
        us(t_release),
        us(t_free)
    );
    unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE)? };

    // ---- 2./3. write watch and protection on imported memory
    let reads = 64 * MB;
    let sink = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, reads as u64, D3D12_RESOURCE_FLAG_NONE)?;
    for mode in ["plain", "write-watched, reset each frame", "VirtualProtect each frame"] {
        println!("\n== {mode}");
        let mut kind = MEM_RESERVE | MEM_COMMIT;
        if mode.starts_with("write") {
            kind |= MEM_WRITE_WATCH;
        }
        let mem = alloc2(std::ptr::null(), reads, kind, PAGE_READWRITE.0);
        fill(mem, reads, 5);
        let heap = import(dev3, mem)?;
        let res = placed(&dev, &heap, reads as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?;
        let mut wall = vec![];
        let mut gpu_ms = vec![];
        let mut bad_total = 0;
        for frame in 0..120u32 {
            // The CPU writes some pages, as the title does to its memory.
            let words = unsafe { std::slice::from_raw_parts_mut(mem.cast::<u32>(), reads / 4) };
            for k in 0..64 {
                let i = ((frame as usize * 64 + k) * 4099) % (reads / 4);
                words[i] = pattern(i, 5);
            }
            match mode {
                m if m.starts_with("write") => {
                    let mut found = vec![std::ptr::null_mut::<c_void>(); 16384];
                    let mut count = found.len();
                    let mut gran = 0u32;
                    let r = unsafe { GetWriteWatch(1, mem.cast(), reads, Some(found.as_mut_ptr()), Some(&mut count), Some(&mut gran)) };
                    if frame == 1 {
                        println!("  GetWriteWatch: result {r}, {count} pages written since the last reset");
                    }
                }
                m if m.starts_with("Virtual") => {
                    let mut old = PAGE_PROTECTION_FLAGS::default();
                    unsafe {
                        VirtualProtect(mem.cast(), reads, PAGE_READONLY, &mut old)?;
                        VirtualProtect(mem.cast(), reads, PAGE_READWRITE, &mut old)?;
                    }
                }
                _ => {}
            }
            let t = Instant::now();
            gpu_ms.push(gpu.run(|l| unsafe { l.CopyBufferRegion(&sink, 0, &res, 0, reads as u64) })?);
            wall.push(t.elapsed().as_secs_f64() * 1e3);
            if frame % 40 == 39 {
                bad_total += read_check(gpu, &res, 32 * MB, 5, &dst, &back)?;
            }
        }
        wall.sort_by(|a, b| a.partial_cmp(b).unwrap());
        gpu_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "  120 frames reading 64 MB: submit-to-done median {:.2} ms, worst {:.2} ms; GPU time median {:.2} ms; reads checked: {}",
            wall[60],
            wall[119],
            gpu_ms[60],
            ok(bad_total)
        );
        drop(res);
        drop(heap);
        unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };
    }
    Ok(())
}
