//! Tenth probe: where small DEFAULT heaps go under vkd3d-proton when the
//! card's own memory (the carve-out) is full, and whether churning them
//! (made, most freed soon, some kept long) leaves memory behind.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::*;

use crate::{Gpu, MB, buf_desc, counters};

fn heap(dev: &ID3D12Device, size: u64, ty: D3D12_HEAP_TYPE) -> Option<ID3D12Heap> {
    let hd = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: D3D12_HEAP_PROPERTIES { Type: ty, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut h: Option<ID3D12Heap> = None;
    unsafe { dev.CreateHeap(&hd, &mut h) }.ok()?;
    h
}

struct Mem(IDXGIAdapter3);
impl Mem {
    fn show(&self, label: &str) {
        let q = |g| {
            let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            let _ = unsafe { self.0.QueryVideoMemoryInfo(0, g, &mut i) };
            (i.CurrentUsage >> 20, i.Budget >> 20)
        };
        let (lu, lb) = q(DXGI_MEMORY_SEGMENT_GROUP_LOCAL);
        let (nu, nb) = q(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL);
        println!("  {label:<44} local {lu:>5}/{lb:<5} non-local {nu:>5}/{nb:<5}");
        counters(label);
    }
}

/// A tiny xorshift for lifetimes.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

pub fn run(gpu: &mut Gpu, _dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1()? };
    let adapter: IDXGIAdapter3 = unsafe { factory.EnumAdapterByLuid(dev.GetAdapterLuid())? };
    let m = Mem(adapter);
    m.show("start");
    let fill_mb: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(4200);
    // 1. Fill the card's own memory with 128 MB DEFAULT heaps, as heaps.rs makes.
    let mut big = Vec::new();
    while (big.len() as u64) * 128 < fill_mb {
        match heap(&dev, 128 * MB as u64, D3D12_HEAP_TYPE_DEFAULT) {
            Some(h) => big.push(h),
            None => break,
        }
        if big.len() % 8 == 0 {
            m.show(&format!("{} MB of 128 MB DEFAULT heaps", big.len() * 128));
        }
    }
    m.show(&format!("filled: {} MB in 128 MB heaps", big.len() * 128));
    // 2. Churn 256 KiB DEFAULT heaps with a buffer placed in each: most live
    //    a short while (a window of 1500), one in 40 lives to the end.
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut window: std::collections::VecDeque<(ID3D12Heap, ID3D12Resource)> = Default::default();
    let mut kept = Vec::new();
    let mut failed = 0;
    let total = 24000;
    for i in 1..=total {
        let Some(h) = heap(&dev, 256 << 10, D3D12_HEAP_TYPE_DEFAULT) else {
            failed += 1;
            continue;
        };
        let mut r: Option<ID3D12Resource> = None;
        let _ = unsafe { dev.CreatePlacedResource(&h, 0, &buf_desc(64 << 10, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COMMON, None, &mut r) };
        let r = r.unwrap();
        if rng.next() % 40 == 0 {
            kept.push((h, r));
        } else {
            window.push_back((h, r));
            if window.len() > 1500 {
                // Free a random one of the oldest half, not strictly FIFO.
                let k = (rng.next() as usize) % (window.len() / 2);
                window.remove(k);
            }
        }
        if i % 4000 == 0 {
            m.show(&format!("{i} made, {} live short + {} kept ({} MB live)", window.len(), kept.len(), (window.len() + kept.len()) / 4));
        }
    }
    println!("  heap creations refused: {failed}");
    drop(window);
    m.show(&format!("short-lived freed, {} kept ({} MB)", kept.len(), kept.len() / 4));
    drop(kept);
    m.show("all small freed");
    drop(big);
    m.show("all freed");
    Ok(())
}
