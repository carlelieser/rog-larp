//! Third probe: residency. Does an import fault in (pin) untouched pages?
//! What does DiscardVirtualMemory do to imported pages, and to the next
//! GPU submission that reads them?

use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::*;
use windows::core::*;

use crate::{Gpu, MB, counters, import, placed};

pub fn run(gpu: &mut Gpu, dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let size = 1024 * MB;
    println!("\n== R1. import of 1 GB committed, never touched");
    counters("before");
    let mem: *mut u8 = unsafe { VirtualAlloc(None, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() };
    counters("committed, untouched");
    let heap = import(dev3, mem)?;
    counters("imported");
    let res = placed(&dev, &heap, size as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?;
    let sink = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 64 * MB as u64, D3D12_RESOURCE_FLAG_NONE)?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&sink, 0, &res, 0, 64 * MB as u64) })?;
    counters("after a GPU read");

    println!("\n== R2. write all of it, then discard the second half (as give_up does)");
    unsafe { std::ptr::write_bytes(mem, 7, size) };
    counters("written");
    let half = unsafe { mem.add(size / 2) };
    let t = Instant::now();
    let r = unsafe { DiscardVirtualMemory(std::slice::from_raw_parts_mut(half, size / 2)) };
    println!("    DiscardVirtualMemory(512 MB): {r} in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    counters("discarded");
    let mut times = vec![];
    for _ in 0..3 {
        let t = Instant::now();
        gpu.run(|l| unsafe { l.CopyBufferRegion(&sink, 0, &res, 0, 64 * MB as u64) })?;
        times.push(t.elapsed().as_secs_f64() * 1e3);
    }
    println!("    next submissions reading the first 64 MB, submit-to-done: {times:.2?} ms");
    counters("after those submissions");
    let first = unsafe { *half };
    println!("    a discarded byte reads {first} (7 if the pages were kept)");
    drop(res);
    drop(heap);
    counters("heap released");
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };
    counters("freed");
    Ok(())
}
