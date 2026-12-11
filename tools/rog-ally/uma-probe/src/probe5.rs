//! Fifth probe: does submission time grow with the number of live imported
//! 64 KiB heaps (each its own buffer object for the kernel)?

use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::*;
use windows::core::*;

use crate::{Gpu, MB, import, placed};

pub fn run(gpu: &mut Gpu, dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let src = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, MB as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, MB as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let mut blocks: Vec<*mut u8> = vec![];
    let mut heaps: Vec<(ID3D12Heap, ID3D12Resource)> = vec![];
    for target in [0usize, 1000, 4000, 10000, 20000, 35000] {
        let t = Instant::now();
        while heaps.len() < target {
            let p: *mut u8 = unsafe { VirtualAlloc(None, 64 << 10, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() };
            if p.is_null() {
                println!("VirtualAlloc failed at {}", heaps.len());
                break;
            }
            unsafe { p.write_volatile(1) };
            blocks.push(p);
            match import(dev3, p).and_then(|h| Ok((placed(&dev, &h, 64 << 10, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?, h))) {
                Ok((r, h)) => heaps.push((h, r)),
                Err(e) => {
                    println!("import {} failed: {e:?}", heaps.len());
                    break;
                }
            }
        }
        let made_ms = t.elapsed().as_secs_f64() * 1e3;
        let mut times = vec![];
        for _ in 0..30 {
            let t = Instant::now();
            gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &src, 0, 4096) })?;
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "{:6} live imports (+{:.0} ms to make): a small submission, submit-to-done median {:.3} ms, worst {:.3} ms",
            heaps.len(),
            made_ms,
            times[15],
            times[29]
        );
        if heaps.len() < target {
            break;
        }
    }
    let t = Instant::now();
    heaps.clear();
    println!("released all in {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    for b in blocks {
        unsafe { VirtualFree(b.cast(), 0, MEM_RELEASE)? };
    }
    Ok(())
}
