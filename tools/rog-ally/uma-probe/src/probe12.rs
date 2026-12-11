//! Twelfth probe: does an allocator reused frame after frame ratchet its
//! kept memory up when heavy lists land on different positions, and does
//! replacing it now and then bound that? The layer's pattern: one thread's
//! allocator per frame, many lists reset onto it in turn, reset once the
//! frame's work is done.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::*;

use crate::{Gpu, compute_pipeline};

fn nonlocal(a: &IDXGIAdapter3) -> u64 {
    let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    let _ = unsafe { a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut i) };
    i.CurrentUsage >> 20
}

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
    let a: IDXGIAdapter3 = unsafe { factory.EnumAdapterByLuid(dev.GetAdapterLuid())? };
    let (root, pso) = compute_pipeline(&dev)?;
    let out = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)?;
    let src = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_NONE)?;
    let fence: ID3D12Fence = unsafe { dev.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
    let base = nonlocal(&a);
    // Modes: never replace; replace the allocator after `every` resets.
    for (mode, every) in [("kept forever (as now)", u32::MAX), ("replaced every 60 resets", 60), ("replaced every 20 resets", 20)] {
        println!("== allocators {mode}");
        const ALLOCS: usize = 3; // frames in flight, one thread
        const LISTS: usize = 24;
        let lists: Vec<ID3D12GraphicsCommandList> = (0..LISTS)
            .map(|_| unsafe { dev.cast::<ID3D12Device4>().unwrap().CreateCommandList1(0, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_FLAG_NONE) })
            .collect::<Result<_>>()?;
        let mut allocs: Vec<(ID3D12CommandAllocator, u32)> =
            (0..ALLOCS).map(|_| (unsafe { dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.unwrap(), 0)).collect();
        let mut rng = Rng(12345);
        let mut value = 0u64;
        let mut made = 0;
        let mut replace_ms = 0.0;
        let mut rec = Vec::new();
        for frame in 0..300usize {
            let k = frame % ALLOCS;
            // Wait for the frame that last used this allocator, then reset or replace it.
            unsafe {
                if fence.GetCompletedValue() < value {
                    fence.SetEventOnCompletion(value, gpu.event)?;
                    WaitForSingleObject(gpu.event, INFINITE);
                }
            }
            if allocs[k].1 >= every {
                let t = std::time::Instant::now();
                allocs[k] = (unsafe { dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)? }, 0);
                replace_ms += t.elapsed().as_secs_f64() * 1e3;
                made += 1;
            } else {
                unsafe { allocs[k].0.Reset()? };
                allocs[k].1 += 1;
            }
            // Most lists light (500 dispatches); two heavy ones (20k) at random positions.
            let heavy = [(rng.next() as usize) % LISTS, (rng.next() as usize) % LISTS];
            let t0 = std::time::Instant::now();
            for (i, list) in lists.iter().enumerate() {
                let n = if heavy.contains(&i) { 20_000 } else { 500 };
                unsafe {
                    list.Reset(&allocs[k].0, None)?;
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&pso);
                    for j in 0..n {
                        list.SetComputeRoot32BitConstant(0, 0, 0);
                        list.SetComputeRoot32BitConstant(0, 1 + (j & 7), 1);
                        list.SetComputeRootShaderResourceView(1, src.GetGPUVirtualAddress() + u64::from(j & 255) * 256);
                        list.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                        list.Dispatch(1, 1, 1);
                    }
                    list.Close()?;
                }
            }
            if frame >= 50 {
                rec.push(t0.elapsed().as_secs_f64() * 1e3);
            }
            let l: Vec<Option<ID3D12CommandList>> = lists.iter().map(|x| Some(x.cast().unwrap())).collect();
            unsafe {
                gpu.queue.ExecuteCommandLists(&l);
                value += 1;
                gpu.queue.Signal(&fence, value)?;
            }
            if frame % 50 == 49 {
                println!("  frame {:>3}: non-local +{} MB", frame + 1, nonlocal(&a) - base);
            }
        }
        unsafe {
            fence.SetEventOnCompletion(value, gpu.event)?;
            WaitForSingleObject(gpu.event, INFINITE);
        }
        rec.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "  recording a frame (after frame 50): mean {:.2} ms, 99th {:.2}, max {:.2}",
            rec.iter().sum::<f64>() / rec.len() as f64,
            rec[rec.len() * 99 / 100],
            rec[rec.len() - 1]
        );
        println!("  allocators replaced {made}, {:.3} ms each to make", if made > 0 { replace_ms / made as f64 } else { 0.0 });
        drop(allocs);
        drop(lists);
        println!("  released: non-local +{} MB", nonlocal(&a) - base);
    }
    Ok(())
}
