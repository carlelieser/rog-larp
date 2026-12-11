//! Eleventh probe: where command-recording memory counts (local or
//! non-local) under vkd3d-proton on the Ally, and whether an allocator's
//! Reset keeps it. Records many dispatches with root constants (as draws
//! with root arguments record) on several allocators.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::*;

use crate::{Gpu, compute_pipeline, counters};

fn mem(a: &IDXGIAdapter3) -> (u64, u64) {
    let q = |g| {
        let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let _ = unsafe { a.QueryVideoMemoryInfo(0, g, &mut i) };
        i.CurrentUsage >> 20
    };
    (q(DXGI_MEMORY_SEGMENT_GROUP_LOCAL), q(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL))
}

pub fn run(gpu: &mut Gpu, _dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1()? };
    let a: IDXGIAdapter3 = unsafe { factory.EnumAdapterByLuid(dev.GetAdapterLuid())? };
    let show = |label: &str| {
        let (l, n) = mem(&a);
        println!("  {label:<52} local {l:>5}  non-local {n:>5}");
    };
    show("start");
    counters("start");
    let (root, pso) = compute_pipeline(&dev)?;
    let out = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)?;
    let src = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_NONE)?;
    let record = |alloc: &ID3D12CommandAllocator, n: u32| -> Result<ID3D12GraphicsCommandList> {
        let list: ID3D12GraphicsCommandList = unsafe { dev.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc, None)? };
        unsafe {
            list.SetComputeRootSignature(&root);
            list.SetPipelineState(&pso);
            for i in 0..n {
                list.SetComputeRoot32BitConstant(0, 0, 0);
                list.SetComputeRoot32BitConstant(0, 1 + (i & 7), 1);
                list.SetComputeRootShaderResourceView(1, src.GetGPUVirtualAddress() + u64::from(i & 255) * 256);
                list.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
            }
            list.Close()?;
        }
        Ok(list)
    };
    let fence: ID3D12Fence = unsafe { dev.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
    let mut value = 0u64;
    let mut submit = |lists: &[ID3D12GraphicsCommandList]| -> Result<()> {
        let l: Vec<Option<ID3D12CommandList>> = lists.iter().map(|x| Some(x.cast().unwrap())).collect();
        unsafe {
            gpu.queue.ExecuteCommandLists(&l);
            value += 1;
            gpu.queue.Signal(&fence, value)?;
            fence.SetEventOnCompletion(value, gpu.event)?;
            WaitForSingleObject(gpu.event, INFINITE);
        }
        Ok(())
    };
    // 16 allocators, each records 4 lists of 50,000 dispatches.
    let allocs: Vec<ID3D12CommandAllocator> =
        (0..16).map(|_| unsafe { dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }).collect::<Result<_>>()?;
    show("16 allocators made");
    let mut lists = Vec::new();
    for (k, al) in allocs.iter().enumerate() {
        for _ in 0..4 {
            lists.push(record(al, 50_000)?);
        }
        if k % 4 == 3 {
            show(&format!("{} allocators recorded 4 x 50k dispatches", k + 1));
        }
    }
    submit(&lists)?;
    show("all submitted and finished");
    counters("submitted");
    drop(lists);
    show("lists released");
    for al in &allocs {
        unsafe { al.Reset()? };
    }
    show("allocators reset");
    counters("reset");
    // Record light lists on them again: does the memory stay at the peak?
    let mut lists = Vec::new();
    for al in &allocs {
        lists.push(record(al, 100)?);
    }
    submit(&lists)?;
    drop(lists);
    for al in &allocs {
        unsafe { al.Reset()? };
    }
    show("reset, light use, reset again");
    // The same lists recycled (Reset onto the allocator) instead of new ones.
    drop(allocs);
    show("allocators released");
    counters("released");
    Ok(())
}
