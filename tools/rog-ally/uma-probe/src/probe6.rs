//! Sixth probe: a section (pagefile-backed file mapping) seen through two
//! views. Can the second view be imported, and does the GPU see writes
//! made through the first? Can a view replace part of a placeholder (as an
//! arena page would)? Does a discard or a protection change through the
//! first view leave the imported second one alone (no re-pin stall)?

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::*;

use crate::{Gpu, MB, counters, import, pattern, placed};

fn check(gpu: &mut Gpu, res: &ID3D12Resource, size: usize, f: impl Fn(usize) -> u32) -> Result<usize> {
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let back = gpu.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, res, 0, size as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, size as u64) })?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), size / 4);
        let bad = got.iter().enumerate().filter(|&(i, &w)| w != f(i)).count();
        if bad != 0 {
            println!("    GPU got {:#x?}, expected {:#x?}; zero words {}", &got[..4], (0..4).map(&f).collect::<Vec<_>>(), got.iter().filter(|&&w| w == 0).count());
        }
        back.Unmap(0, None);
        Ok(bad)
    }
}

pub fn run(gpu: &mut Gpu, dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let size = 64 * MB;
    let ok = |bad: usize| if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") };
    counters("start");
    let section = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size as u32, None)? };
    // View A: where the title would see the bytes. In a placeholder, as an arena page.
    let ph: *mut u8 = unsafe {
        VirtualAlloc2(Some(GetCurrentProcess()), None, 2 * size, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS.0, None).cast()
    };
    unsafe { VirtualFree(ph.cast(), size, VIRTUAL_FREE_TYPE(0x8000 | 0x2))? };
    let a = unsafe {
        MapViewOfFile3(section, Some(GetCurrentProcess()), Some(ph.cast()), 0, size, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE.0, None)
    };
    if a.Value.is_null() {
        println!("view A into a placeholder: FAILED {:?}", Error::from_thread());
        return Ok(());
    }
    let a = a.Value.cast::<u8>();
    println!("view A mapped into a placeholder at the placeholder's address: {}", a == ph);
    // View B: anywhere; the one imported.
    let b = unsafe { MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, size) }.Value.cast::<u8>();
    let wa = unsafe { std::slice::from_raw_parts_mut(a.cast::<u32>(), size / 4) };
    for (i, w) in wa.iter_mut().enumerate() {
        *w = pattern(i, 31);
    }
    let wb = unsafe { std::slice::from_raw_parts(b.cast::<u32>(), size / 4) };
    println!("CPU: a write through A reads back through B: {}", wb[12345] == pattern(12345, 31));
    counters("section written");
    let heap = match import(dev3, b) {
        Ok(h) => h,
        Err(e) => {
            println!("import of view B: FAILED {e:?}");
            println!("import of view A: {:?}", import(dev3, a).map(|_| "ok"));
            return Ok(());
        }
    };
    println!("import of view B: ok");
    counters("imported");
    let res = placed(&dev, &heap, size as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?;
    println!("GPU reads through B what was written through A: {}", ok(check(gpu, &res, size, |i| pattern(i, 31))?));
    for (i, w) in wa.iter_mut().enumerate().step_by(997) {
        *w = pattern(i, 77);
    }
    println!(
        "GPU sees later writes through A: {}",
        ok(check(gpu, &res, size, |i| if i % 997 == 0 { pattern(i, 77) } else { pattern(i, 31) })?)
    );

    // The GPU writes through B: does A see it?
    let up = gpu.committed(D3D12_HEAP_TYPE_UPLOAD, MB as u64, D3D12_RESOURCE_FLAG_NONE)?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        up.Map(0, None, Some(&mut p))?;
        std::ptr::write_bytes(p.cast::<u8>(), 0xab, MB);
        up.Unmap(0, None);
    }
    gpu.run(|l| unsafe { l.CopyBufferRegion(&res, 0, &up, 0, MB as u64) })?;
    println!("GPU write through B: A reads {:#x}, B reads {:#x} (0xabababab if seen)", unsafe { a.cast::<u32>().read_volatile() }, unsafe { b.cast::<u32>().read_volatile() });

    // A discard and a protection change through A: does B's import stall?
    let time = |gpu: &mut Gpu| -> Result<f64> {
        let t = Instant::now();
        let sink = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, MB as u64, D3D12_RESOURCE_FLAG_NONE)?;
        gpu.run(|l| unsafe { l.CopyBufferRegion(&sink, 0, &res, 0, MB as u64) })?;
        Ok(t.elapsed().as_secs_f64() * 1e3)
    };
    println!("submission reading B, before: {:.2} ms", time(gpu)?);
    let mut old = PAGE_PROTECTION_FLAGS::default();
    unsafe {
        VirtualProtect(a.cast(), size, PAGE_READONLY, &mut old)?;
        VirtualProtect(a.cast(), size, PAGE_READWRITE, &mut old)?;
    }
    println!("after VirtualProtect round trip on A: {:.2} ms", time(gpu)?);
    let r = unsafe { DiscardVirtualMemory(std::slice::from_raw_parts_mut(a.add(32 * MB), 16 * MB)) };
    println!("DiscardVirtualMemory on 16 MB of A: {r}; next submission {:.2} ms", time(gpu)?);
    println!("  after the discard, A reads {:#x}, B reads {:#x} (kept: {:#x})", unsafe { *a.add(32 * MB).cast::<u32>() }, unsafe { *b.add(32 * MB).cast::<u32>() }, pattern(32 * MB / 4, 31));
    counters("after discard");

    // A's view removed and the placeholder restored, as a released arena page; B stays.
    let r = unsafe { UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: a.cast() }, MEM_PRESERVE_PLACEHOLDER) };
    println!("view A unmapped back to a placeholder: {:?}; next submission {:.2} ms", r.map(|_| "ok"), time(gpu)?);
    drop(res);
    drop(heap);
    unsafe {
        let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: b.cast() });
        let _ = CloseHandle(section);
        let _ = VirtualFree(ph.cast(), 0, MEM_RELEASE);
    }
    counters("all released");
    Ok(())
}
