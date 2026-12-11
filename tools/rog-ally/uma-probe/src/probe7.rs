//! Seventh probe: a reserved buffer's tiles on a heap the CPU can read.
//! For each heap kind: a placed buffer over the whole heap, mapped (the
//! CPU's view); a reserved buffer whose tiles map onto the heap (the GPU's).
//! CPU writes seen by the GPU, GPU writes seen by the CPU, read speeds.

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::*;

use crate::{Gpu, MB, buf_desc, pattern};

fn reserved(dev: &ID3D12Device, size: u64) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC { Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..buf_desc(size, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) };
    let _ = DXGI_FORMAT_UNKNOWN;
    let mut r: Option<ID3D12Resource> = None;
    unsafe { dev.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)? };
    r.ok_or_else(Error::empty)
}

pub fn run(gpu: &mut Gpu, _dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let size = 64 * MB;
    let tiles = (size / (64 << 10)) as u32;
    let kinds: [(&str, D3D12_HEAP_PROPERTIES); 4] = [
        ("UPLOAD", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() }),
        ("CUSTOM write-back L0", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, MemoryPoolPreference: D3D12_MEMORY_POOL_L0, ..Default::default() }),
        ("CUSTOM write-combine L0", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, MemoryPoolPreference: D3D12_MEMORY_POOL_L0, ..Default::default() }),
        ("GPU_UPLOAD", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE(5), ..Default::default() }),
    ];
    let src = gpu.committed(D3D12_HEAP_TYPE_UPLOAD, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        src.Map(0, None, Some(&mut p))?;
        let w = std::slice::from_raw_parts_mut(p.cast::<u32>(), size / 4);
        for (i, x) in w.iter_mut().enumerate() {
            *x = pattern(i, 55);
        }
        src.Unmap(0, None);
    }
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let back = gpu.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    for (name, props) in kinds {
        println!("\n== {name}");
        let desc = D3D12_HEAP_DESC { SizeInBytes: size as u64, Properties: props, Alignment: 0, Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS };
        let mut made: Option<ID3D12Heap> = None;
        let heap: ID3D12Heap = match unsafe { dev.CreateHeap(&desc, &mut made) }.and_then(|_| made.ok_or_else(Error::empty)) {
            Ok(h) => h,
            Err(e) => {
                println!("  heap: FAILED {e:?}");
                continue;
            }
        };
        let state = if props.Type == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
        let mut cpu_view: Option<ID3D12Resource> = None;
        if let Err(e) = unsafe { dev.CreatePlacedResource(&heap, 0, &buf_desc(size as u64, D3D12_RESOURCE_FLAG_NONE), state, None, &mut cpu_view) } {
            println!("  placed buffer over the heap: FAILED {e:?}");
            continue;
        }
        let cpu_view = cpu_view.unwrap();
        let mut p: *mut c_void = std::ptr::null_mut();
        if let Err(e) = unsafe { cpu_view.Map(0, None, Some(&mut p)) } {
            println!("  map: FAILED {e:?}");
            continue;
        }
        let cpu = p.cast::<u32>();
        let res = reserved(&dev, size as u64)?;
        let coord = D3D12_TILED_RESOURCE_COORDINATE::default();
        let rsize = D3D12_TILE_REGION_SIZE { NumTiles: tiles, UseBox: false.into(), Width: tiles, Height: 1, Depth: 1 };
        let flags = D3D12_TILE_RANGE_FLAG_NONE;
        let zero = 0u32;
        unsafe { gpu.queue.UpdateTileMappings(&res, 1, Some(&coord), Some(&rsize), &heap, 1, Some(&flags), Some(&zero), Some(&tiles), D3D12_TILE_MAPPING_FLAG_NONE) };
        if let Err(e) = gpu.run(|_| {}) {
            println!("  tile mapping onto it: FAILED {e:?}");
            continue;
        }
        // CPU writes, GPU reads through the reserved buffer.
        let words = unsafe { std::slice::from_raw_parts_mut(cpu, size / 4) };
        for (i, w) in words.iter_mut().enumerate() {
            *w = pattern(i, 66);
        }
        gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &res, 0, size as u64) })?;
        gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, size as u64) })?;
        let bad = unsafe {
            let mut q: *mut c_void = std::ptr::null_mut();
            back.Map(0, None, Some(&mut q))?;
            let got = std::slice::from_raw_parts(q.cast::<u32>(), size / 4);
            let bad = got.iter().enumerate().filter(|&(i, &w)| w != pattern(i, 66)).count();
            back.Unmap(0, None);
            bad
        };
        println!("  GPU reads CPU writes through the tiles: {}", if bad == 0 { "OK".into() } else { format!("{bad} WRONG") });
        // GPU writes through the reserved buffer, CPU reads.
        let r = gpu.run(|l| unsafe { l.CopyBufferRegion(&res, 0, &src, 0, size as u64) });
        match r {
            Ok(_) => {
                let bad = words.iter().enumerate().filter(|&(i, &w)| unsafe { std::ptr::read_volatile(&w) } != pattern(i, 55)).count();
                println!("  CPU reads GPU writes: {}", if bad == 0 { "OK".into() } else { format!("{bad} WRONG") });
            }
            Err(e) => println!("  GPU write through the tiles: FAILED {e:?}"),
        }
        // CPU read speed of 64 KiB pages (a fault-in) and of all of it.
        let mut out = vec![0u8; size];
        let t = Instant::now();
        unsafe { std::ptr::copy_nonoverlapping(cpu.cast::<u8>(), out.as_mut_ptr(), size) };
        let s = t.elapsed().as_secs_f64();
        println!("  CPU read of 64 MB: {:.1} GB/s ({:.0} us for a 64 KiB page)", size as f64 / s / 1e9, s / (size as f64 / 65536.0) * 1e6);
        let t = Instant::now();
        unsafe { std::ptr::copy_nonoverlapping(out.as_ptr(), cpu.cast::<u8>(), size) };
        println!("  CPU write of 64 MB: {:.1} GB/s", size as f64 / t.elapsed().as_secs_f64() / 1e9);
        let t = Instant::now();
        gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &res, 0, size as u64) })?;
        println!("  GPU copy from it: {:.1} GB/s", size as f64 / t.elapsed().as_secs_f64() / 1e9);
    }
    Ok(())
}
