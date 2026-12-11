//! Ninth probe: shader read speed through a reserved buffer's tiles on each
//! heap kind (as the pieces map them), with GPU timestamps, two shapes of
//! reader: one 16-byte load a step (probe 1's) and four loads a step from
//! four streams, more threads.

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::*;

use crate::{Gpu, MB, buf_desc, compute_pipeline, compute_pipeline_from};

const WIDE: &str = r#"
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
cbuffer C : register(b0) { uint vecs; uint threads; };
[numthreads(256, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint4 a = 0, b = 0, c = 0, d = 0;
    uint q = vecs / 4;
    for (uint i = id; i < q; i += threads) {
        a ^= src.Load4(i * 16);
        b ^= src.Load4((i + q) * 16);
        c ^= src.Load4((i + 2 * q) * 16);
        d ^= src.Load4((i + 3 * q) * 16);
    }
    uint4 x = a ^ b ^ c ^ d;
    dst.Store(id * 4, x.x ^ x.y ^ x.z ^ x.w);
}
"#;

pub fn run(gpu: &mut Gpu, _dev3: &ID3D12Device3) -> Result<()> {
    let dev = gpu.dev.clone();
    let size = 256 * MB;
    let tiles = (size / (64 << 10)) as u32;
    let custom = |page, pool| D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: page, MemoryPoolPreference: pool, ..Default::default() };
    let kinds: Vec<(&str, D3D12_HEAP_PROPERTIES)> = vec![
        ("DEFAULT (the card's, as now)", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }),
        ("CUSTOM write-back L0 (this build)", custom(D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_MEMORY_POOL_L0)),
        ("CUSTOM write-combine L0", custom(D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, D3D12_MEMORY_POOL_L0)),
        ("CUSTOM not-available L1", custom(D3D12_CPU_PAGE_PROPERTY_NOT_AVAILABLE, D3D12_MEMORY_POOL_L1)),
        ("UPLOAD", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() }),
        ("GPU_UPLOAD", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE(5), ..Default::default() }),
    ];
    let narrow = compute_pipeline(&dev)?;
    let wide = compute_pipeline_from(&dev, WIDE)?;
    let shapes: [(&str, &(ID3D12RootSignature, ID3D12PipelineState), u32); 4] =
        [("1 load, 256K thr", &narrow, 256 * 1024), ("1 load, 1M thr", &narrow, 1024 * 1024), ("4 loads, 256K thr", &wide, 256 * 1024), ("4 loads, 64K thr", &wide, 64 * 1024)];
    let out = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, 1024 * 1024 * 4, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)?;
    println!("shader read of 256 MB through reserved-buffer tiles, best of 8, GB/s");
    print!("  {:<36}", "heap");
    for (n, ..) in &shapes {
        print!("{n:>20}");
    }
    println!();
    for (name, props) in &kinds {
        let hd = D3D12_HEAP_DESC { SizeInBytes: size as u64, Properties: *props, Alignment: 0, Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS };
        let mut heap: Option<ID3D12Heap> = None;
        if let Err(e) = unsafe { dev.CreateHeap(&hd, &mut heap) } {
            println!("  {name:<36} heap refused: {e}");
            continue;
        }
        let heap = heap.unwrap();
        let desc = D3D12_RESOURCE_DESC { Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..buf_desc(size as u64, D3D12_RESOURCE_FLAG_NONE) };
        let mut r: Option<ID3D12Resource> = None;
        unsafe { dev.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut r)? };
        let res = r.unwrap();
        let coord = D3D12_TILED_RESOURCE_COORDINATE::default();
        let region = D3D12_TILE_REGION_SIZE { NumTiles: tiles, UseBox: false.into(), ..Default::default() };
        let flags = D3D12_TILE_RANGE_FLAG_NONE;
        let (start, count) = (0u32, tiles);
        unsafe {
            gpu.queue.UpdateTileMappings(&res, 1, Some(&coord), Some(&region), &heap, 1, Some(&flags), Some(&start), Some(&count), D3D12_TILE_MAPPING_FLAG_NONE);
        }
        print!("  {name:<36}");
        for (_, (root, pso), threads) in &shapes {
            let mut v = vec![];
            for _ in 0..8 {
                v.push(gpu.run(|l| unsafe {
                    l.SetComputeRootSignature(root);
                    l.SetPipelineState(pso);
                    l.SetComputeRoot32BitConstant(0, (size / 16) as u32, 0);
                    l.SetComputeRoot32BitConstant(0, *threads, 1);
                    l.SetComputeRootShaderResourceView(1, res.GetGPUVirtualAddress());
                    l.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                    l.Dispatch(threads / 256, 1, 1);
                })?);
            }
            let best = v.iter().cloned().fold(f64::MAX, f64::min);
            print!("{:>20.1}", size as f64 / (best / 1e3) / 1e9);
        }
        println!();
    }
    // Committed default, for reference (probe 1's 49.1 GB/s at 1 load, 256K).
    let c = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    print!("  {:<36}", "DEFAULT committed (no tiles)");
    for (_, (root, pso), threads) in &shapes {
        let mut v = vec![];
        for _ in 0..8 {
            v.push(gpu.run(|l| unsafe {
                l.SetComputeRootSignature(root);
                l.SetPipelineState(pso);
                l.SetComputeRoot32BitConstant(0, (size / 16) as u32, 0);
                l.SetComputeRoot32BitConstant(0, *threads, 1);
                l.SetComputeRootShaderResourceView(1, c.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                l.Dispatch(threads / 256, 1, 1);
            })?);
        }
        let best = v.iter().cloned().fold(f64::MAX, f64::min);
        print!("{:>20.1}", size as f64 / (best / 1e3) / 1e9);
    }
    println!();
    Ok(())
}
