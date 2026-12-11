//! Fourth probe: can a reserved (tiled) buffer's tiles map onto imported
//! process memory? Pieces' large buffers are reserved buffers mapped in
//! tiles; mapping them onto the arena's own 64 KiB pages would give a piece
//! the arena's bytes with no copy and leave texture-only pages unimported.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Memory::*;
use windows::core::*;

use crate::{Gpu, MB, import, pattern};

const TILE: usize = 64 << 10;

fn reserved(dev: &ID3D12Device, size: u64, flags: D3D12_RESOURCE_FLAGS) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        Alignment: 0,
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe { dev.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)? };
    r.ok_or_else(Error::empty)
}

/// Maps `count` tiles of `res` from tile `at` onto `heap` from its tile `from`.
fn map(gpu: &Gpu, res: &ID3D12Resource, at: u32, heap: &ID3D12Heap, from: u32, count: u32) {
    let coord = D3D12_TILED_RESOURCE_COORDINATE { X: at, Y: 0, Z: 0, Subresource: 0 };
    let size = D3D12_TILE_REGION_SIZE { NumTiles: count, UseBox: false.into(), Width: count, Height: 1, Depth: 1 };
    let flags = D3D12_TILE_RANGE_FLAG_NONE;
    unsafe {
        gpu.queue.UpdateTileMappings(
            res,
            1,
            Some(&coord),
            Some(&size),
            heap,
            1,
            Some(&flags),
            Some(&from),
            Some(&count),
            D3D12_TILE_MAPPING_FLAG_NONE,
        )
    };
}

pub fn run(gpu: &mut Gpu, dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    unsafe { dev.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut opts).cast(), size_of_val(&opts) as u32)? };
    println!("tiled resources tier {:?}", opts.TiledResourcesTier);

    // Two separate allocations, as two arena blocks would be.
    let a_len = 4 * MB;
    let a: *mut u8 = unsafe { VirtualAlloc(None, a_len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() };
    let b: *mut u8 = unsafe { VirtualAlloc(None, a_len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() };
    let wa = unsafe { std::slice::from_raw_parts_mut(a.cast::<u32>(), a_len / 4) };
    let wb = unsafe { std::slice::from_raw_parts_mut(b.cast::<u32>(), a_len / 4) };
    for (i, w) in wa.iter_mut().enumerate() {
        *w = pattern(i, 11);
    }
    for (i, w) in wb.iter_mut().enumerate() {
        *w = pattern(i, 22);
    }
    let ha = import(dev3, a)?;
    let hb = import(dev3, b)?;

    let size = 64 * MB as u64;
    let mut res = None;
    for (name, flags) in [
        ("NONE", D3D12_RESOURCE_FLAG_NONE),
        ("ALLOW_CROSS_ADAPTER", D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER),
        ("UAV", D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
    ] {
        match reserved(&dev, size, flags) {
            Ok(r) => {
                println!("reserved buffer, flags {name}: ok");
                res.get_or_insert(r);
            }
            Err(e) => println!("reserved buffer, flags {name}: FAILED {e:?}"),
        }
    }
    let Some(res) = res else { return Ok(()) };

    // Resource tiles 0..3 <- a's tiles 10..13; resource tiles 3..5 <- b's
    // tiles 0..2 (two heaps back to back); resource tile 7 <- a's tile 2.
    map(gpu, &res, 0, &ha, 10, 3);
    map(gpu, &res, 3, &hb, 0, 2);
    map(gpu, &res, 7, &ha, 2, 1);
    let fence_ok = gpu.run(|_| {});
    println!("UpdateTileMappings onto imported heaps, then a submission: {:?}", fence_ok.as_ref().map(|_| "ok"));
    if let Err(e) = unsafe { dev.GetDeviceRemovedReason() } {
        println!("device removed: {e:?}");
        return Ok(());
    }

    let back = gpu.committed(D3D12_HEAP_TYPE_READBACK, 8 * TILE as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 8 * TILE as u64, D3D12_RESOURCE_FLAG_NONE)?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &res, 0, 8 * TILE as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, 8 * TILE as u64) })?;
    let per_tile = TILE / 4;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), 8 * per_tile);
        let check = |tile: usize, seed: u32, src_tile: usize| -> usize {
            (0..per_tile).filter(|&k| got[tile * per_tile + k] != pattern(src_tile * per_tile + k, seed)).count()
        };
        let bad = check(0, 11, 10) + check(1, 11, 11) + check(2, 11, 12) + check(3, 22, 0) + check(4, 22, 1) + check(7, 11, 2);
        println!("GPU reads through the tiles: {}", if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") });
        back.Unmap(0, None);
    }

    // CPU writes after the mapping are seen.
    wb[5] = 0xdead_beef;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &res, 0, 8 * TILE as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, 8 * TILE as u64) })?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), 8 * per_tile);
        println!("CPU write after mapping seen by the GPU: {}", got[3 * per_tile + 5] == 0xdead_beef);
        back.Unmap(0, None);
    }

    // Unmap the tiles (NULL), release the heaps: the device stays.
    let coord = D3D12_TILED_RESOURCE_COORDINATE::default();
    let rsize = D3D12_TILE_REGION_SIZE { NumTiles: 8, UseBox: false.into(), Width: 8, Height: 1, Depth: 1 };
    let flags = D3D12_TILE_RANGE_FLAG_NULL;
    unsafe {
        gpu.queue.UpdateTileMappings(&res, 1, Some(&coord), Some(&rsize), None, 1, Some(&flags), None, Some(&8), D3D12_TILE_MAPPING_FLAG_NONE)
    };
    gpu.run(|_| {})?;
    drop(ha);
    drop(hb);
    gpu.run(|_| {})?;
    println!("tiles unmapped and heaps released: device {}", if unsafe { dev.GetDeviceRemovedReason() }.is_ok() { "ok" } else { "REMOVED" });
    drop(res);
    unsafe {
        VirtualFree(a.cast(), 0, MEM_RELEASE)?;
        VirtualFree(b.cast(), 0, MEM_RELEASE)?;
    }
    Ok(())
}
