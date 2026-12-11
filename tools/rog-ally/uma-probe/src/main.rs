//! Does `ID3D12Device3::OpenExistingHeapFromAddress` work on this host
//! (vkd3d-proton on RADV, an AMD APU), and what does it cost?
//!
//! 1. Correctness: the GPU reads what the CPU wrote, the CPU sees what the
//!    GPU wrote, with no map or copy between.
//! 2. Speed: a compute shader reading 256 MB from imported memory, from a
//!    default heap (the carve-out) and from an upload heap; the copy engine
//!    too.
//! 3. Limits: an address not at an allocation's base, a reservation only
//!    partly committed, many small imports (time a call), one 2 GB import
//!    (GTT and RAM before and after, from the kernel's counters).

mod probe2;
mod probe3;
mod probe4;
mod probe5;
mod probe6;
mod probe7;
mod probe8;
mod probe9;
mod probe10;
mod probe11;
mod probe12;

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::core::*;

const MB: usize = 1 << 20;

fn sysfs(name: &str) -> Option<u64> {
    for card in 0..4 {
        let p = format!("Z:\\sys\\class\\drm\\card{card}\\device\\{name}");
        if let Ok(s) = std::fs::read_to_string(&p) {
            return s.trim().parse().ok();
        }
    }
    None
}

fn mem_available_mb() -> Option<u64> {
    let s = std::fs::read_to_string("Z:\\proc\\meminfo").ok()?;
    let line = s.lines().find(|l| l.starts_with("MemAvailable:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb >> 10)
}

fn counters(label: &str) {
    let mb = |v: Option<u64>| v.map_or("?".to_string(), |b| (b >> 20).to_string());
    println!(
        "    [{label}] vram_used {} MB, gtt_used {} MB, MemAvailable {} MB",
        mb(sysfs("mem_info_vram_used")),
        mb(sysfs("mem_info_gtt_used")),
        mem_available_mb().map_or("?".into(), |v| v.to_string())
    );
}

fn buf_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
    }
}

struct Gpu {
    dev: ID3D12Device,
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    value: u64,
    event: HANDLE,
    stamps: ID3D12QueryHeap,
    stamp_back: ID3D12Resource,
    freq: u64,
}

impl Gpu {
    fn committed(&self, kind: D3D12_HEAP_TYPE, size: u64, flags: D3D12_RESOURCE_FLAGS) -> Result<ID3D12Resource> {
        let props = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let state = match kind {
            D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
            D3D12_HEAP_TYPE_READBACK => D3D12_RESOURCE_STATE_COPY_DEST,
            _ => D3D12_RESOURCE_STATE_COMMON,
        };
        let mut r: Option<ID3D12Resource> = None;
        unsafe { self.dev.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &buf_desc(size, flags), state, None, &mut r)? };
        r.ok_or_else(Error::empty)
    }

    /// Records with `f` between two timestamps, runs, waits; GPU ms.
    fn run(&mut self, f: impl FnOnce(&ID3D12GraphicsCommandList)) -> Result<f64> {
        unsafe {
            self.alloc.Reset()?;
            self.list.Reset(&self.alloc, None)?;
            self.list.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            f(&self.list);
            self.list.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            self.list.ResolveQueryData(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.stamp_back, 0);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.value += 1;
            self.queue.Signal(&self.fence, self.value)?;
            if self.fence.GetCompletedValue() < self.value {
                self.fence.SetEventOnCompletion(self.value, self.event)?;
                WaitForSingleObject(self.event, INFINITE);
            }
            if self.dev.GetDeviceRemovedReason().is_err() {
                return Err(self.dev.GetDeviceRemovedReason().unwrap_err());
            }
            let mut p: *mut c_void = std::ptr::null_mut();
            self.stamp_back.Map(0, None, Some(&mut p))?;
            let t = std::slice::from_raw_parts(p.cast::<u64>(), 2);
            let ms = (t[1].wrapping_sub(t[0])) as f64 * 1000.0 / self.freq as f64;
            self.stamp_back.Unmap(0, None);
            Ok(ms)
        }
    }
}

fn virtual_alloc(size: usize, commit: bool) -> *mut u8 {
    let kind = if commit { MEM_RESERVE | MEM_COMMIT } else { MEM_RESERVE };
    let p = unsafe { VirtualAlloc(None, size, kind, PAGE_READWRITE) };
    assert!(!p.is_null(), "VirtualAlloc {size} failed");
    p.cast()
}

fn import(dev3: &ID3D12Device3, at: *const u8) -> Result<ID3D12Heap> {
    unsafe { dev3.OpenExistingHeapFromAddress::<ID3D12Heap>(at.cast()) }
}

fn placed(dev: &ID3D12Device, heap: &ID3D12Heap, size: u64, flags: D3D12_RESOURCE_FLAGS) -> Result<ID3D12Resource> {
    let mut r: Option<ID3D12Resource> = None;
    unsafe { dev.CreatePlacedResource(heap, 0, &buf_desc(size, flags), D3D12_RESOURCE_STATE_COMMON, None, &mut r)? };
    r.ok_or_else(Error::empty)
}

fn pattern(i: usize, seed: u32) -> u32 {
    (i as u32).wrapping_mul(2654435761).wrapping_add(seed)
}

const SHADER: &str = r#"
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
cbuffer C : register(b0) { uint vecs; uint threads; };
[numthreads(256, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint4 acc = 0;
    for (uint i = id; i < vecs; i += threads) acc ^= src.Load4(i * 16);
    dst.Store(id * 4, acc.x ^ acc.y ^ acc.z ^ acc.w);
}
"#;

fn compute_pipeline(dev: &ID3D12Device) -> Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    compute_pipeline_from(dev, SHADER)
}

fn compute_pipeline_from(dev: &ID3D12Device, source: &str) -> Result<(ID3D12RootSignature, ID3D12PipelineState)> {
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 2 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = dev.CreateRootSignature(0, bytes)?;
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let r = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = r {
            if let Some(err) = errors {
                let msg = std::slice::from_raw_parts(err.GetBufferPointer().cast::<u8>(), err.GetBufferSize());
                println!("shader: {}", String::from_utf8_lossy(msg));
            }
            return Err(e);
        }
        let code = code.ok_or_else(Error::empty)?;
        let pso: ID3D12PipelineState = dev.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() },
            ..Default::default()
        })?;
        Ok((root, pso))
    }
}

fn main() {
    if let Err(e) = run() {
        println!("FAILED: {e:?}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut dev: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev)? };
    let dev = dev.ok_or_else(Error::empty)?;
    let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
    unsafe {
        dev.CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch).cast(), size_of_val(&arch) as u32)?;
    }
    println!("device: UMA {}, CacheCoherentUMA {}", arch.UMA.as_bool(), arch.CacheCoherentUMA.as_bool());
    counters("start");

    let queue: ID3D12CommandQueue = unsafe {
        dev.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?
    };
    let alloc: ID3D12CommandAllocator = unsafe { dev.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)? };
    let list: ID3D12GraphicsCommandList = unsafe { dev.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)? };
    unsafe { list.Close()? };
    let fence: ID3D12Fence = unsafe { dev.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
    let event = unsafe { CreateEventW(None, false, false, None)? };
    let mut stamps: Option<ID3D12QueryHeap> = None;
    unsafe {
        dev.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut stamps)?
    };
    let freq = unsafe { queue.GetTimestampFrequency()? };
    let mut gpu = Gpu {
        dev: dev.clone(),
        queue,
        alloc,
        list,
        fence,
        value: 0,
        event,
        stamps: stamps.ok_or_else(Error::empty)?,
        stamp_back: {
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut r: Option<ID3D12Resource> = None;
            unsafe {
                dev.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &buf_desc(16, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COPY_DEST, None, &mut r)?
            };
            r.ok_or_else(Error::empty)?
        },
        freq,
    };

    let dev3: ID3D12Device3 = match dev.cast() {
        Ok(d) => d,
        Err(e) => {
            println!("ID3D12Device3: not available ({e:?}) -> no OpenExistingHeapFromAddress");
            return Ok(());
        }
    };

    if std::env::args().nth(1).as_deref() == Some("2") {
        return probe2::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("3") {
        return probe3::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("4") {
        return probe4::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("5") {
        return probe5::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("6") {
        return probe6::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("7") {
        return probe7::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("12") {
        return probe12::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("11") {
        return probe11::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("10") {
        return probe10::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("9") {
        return probe9::run(&mut gpu, &dev3);
    }
    if std::env::args().nth(1).as_deref() == Some("8") {
        return probe8::run(&mut gpu, &dev3);
    }

    // ---- 1. correctness
    println!("\n== 1. correctness (64 MB)");
    let size = 64 * MB;
    let mem = virtual_alloc(size, true);
    let words = unsafe { std::slice::from_raw_parts_mut(mem.cast::<u32>(), size / 4) };
    for (i, w) in words.iter_mut().enumerate() {
        *w = pattern(i, 1);
    }
    let t = Instant::now();
    let heap = match import(&dev3, mem) {
        Ok(h) => h,
        Err(e) => {
            println!("OpenExistingHeapFromAddress: FAILED {e:?}");
            return Ok(());
        }
    };
    println!("OpenExistingHeapFromAddress(64 MB): ok in {:.3} ms", t.elapsed().as_secs_f64() * 1e3);
    let hd = unsafe { heap.GetDesc() };
    println!(
        "  heap: size {} MB, type {:?}, cpu page {:?}, pool {:?}, flags {:?}",
        hd.SizeInBytes >> 20,
        hd.Properties.Type,
        hd.Properties.CPUPageProperty,
        hd.Properties.MemoryPoolPreference,
        hd.Flags
    );
    let mut imported = None;
    for (name, flags) in [
        ("NONE", D3D12_RESOURCE_FLAG_NONE),
        ("ALLOW_CROSS_ADAPTER", D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER),
        ("ALLOW_CROSS_ADAPTER|UAV", D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
        ("UAV", D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS),
    ] {
        match placed(&dev, &heap, size as u64, flags) {
            Ok(r) => {
                println!("  placed buffer, flags {name}: ok");
                imported.get_or_insert(r);
            }
            Err(e) => println!("  placed buffer, flags {name}: FAILED {e:?}"),
        }
    }
    let Some(imported) = imported else { return Ok(()) };
    let dst = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    let back = gpu.committed(D3D12_HEAP_TYPE_READBACK, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &imported, 0, size as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, size as u64) })?;
    let bad = unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), size / 4);
        let bad = got.iter().enumerate().filter(|&(i, &w)| w != pattern(i, 1)).count();
        back.Unmap(0, None);
        bad
    };
    println!("  GPU reads CPU-written memory: {}", if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") });

    // CPU writes after import, without any call between: the GPU must see them.
    for (i, w) in words.iter_mut().enumerate() {
        *w = pattern(i, 7);
    }
    gpu.run(|l| unsafe { l.CopyBufferRegion(&dst, 0, &imported, 0, size as u64) })?;
    gpu.run(|l| unsafe { l.CopyBufferRegion(&back, 0, &dst, 0, size as u64) })?;
    let bad = unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p))?;
        let got = std::slice::from_raw_parts(p.cast::<u32>(), size / 4);
        let bad = got.iter().enumerate().filter(|&(i, &w)| w != pattern(i, 7)).count();
        back.Unmap(0, None);
        bad
    };
    println!("  GPU reads CPU writes made after the import: {}", if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") });

    let up = gpu.committed(D3D12_HEAP_TYPE_UPLOAD, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    unsafe {
        let mut p: *mut c_void = std::ptr::null_mut();
        up.Map(0, None, Some(&mut p))?;
        let w = std::slice::from_raw_parts_mut(p.cast::<u32>(), size / 4);
        for (i, x) in w.iter_mut().enumerate() {
            *x = pattern(i, 99);
        }
        up.Unmap(0, None);
    }
    gpu.run(|l| unsafe { l.CopyBufferRegion(&imported, 0, &up, 0, size as u64) })?;
    let bad = words.iter().enumerate().filter(|&(i, &w)| unsafe { std::ptr::read_volatile(&w) } != pattern(i, 99)).count();
    println!("  CPU sees GPU writes in its own memory: {}", if bad == 0 { "OK".to_string() } else { format!("{bad} WRONG words") });
    drop((imported, heap, dst, back, up));
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };

    // ---- 2. speed
    println!("\n== 2. GPU read speed (256 MB, best of 6)");
    let size = 256 * MB;
    let (root, pso) = compute_pipeline(&dev)?;
    let threads: u32 = 256 * 1024;
    let out = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, threads as u64 * 4, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)?;
    let mem = virtual_alloc(size, true);
    unsafe { std::ptr::write_bytes(mem, 0x5a, size) };
    let heap = import(&dev3, mem)?;
    let sources: Vec<(&str, ID3D12Resource)> = vec![
        ("imported (process memory)", placed(&dev, &heap, size as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?),
        ("default heap", gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?),
        ("upload heap", gpu.committed(D3D12_HEAP_TYPE_UPLOAD, size as u64, D3D12_RESOURCE_FLAG_NONE)?),
    ];
    let sink = gpu.committed(D3D12_HEAP_TYPE_DEFAULT, size as u64, D3D12_RESOURCE_FLAG_NONE)?;
    for (name, src) in &sources {
        let mut shader = vec![];
        let mut copy = vec![];
        for _ in 0..6 {
            shader.push(gpu.run(|l| unsafe {
                l.SetComputeRootSignature(&root);
                l.SetPipelineState(&pso);
                l.SetComputeRoot32BitConstant(0, (size / 16) as u32, 0);
                l.SetComputeRoot32BitConstant(0, threads, 1);
                l.SetComputeRootShaderResourceView(1, src.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                l.Dispatch(threads / 256, 1, 1);
            })?);
            copy.push(gpu.run(|l| unsafe { l.CopyBufferRegion(&sink, 0, src, 0, size as u64) })?);
        }
        let best = |v: &[f64]| v.iter().cloned().fold(f64::MAX, f64::min);
        let gbs = |ms: f64| size as f64 / (ms / 1e3) / 1e9;
        println!(
            "  {name:<27} shader read {:6.1} GB/s ({:.2} ms)   copy {:6.1} GB/s ({:.2} ms)",
            gbs(best(&shader)),
            best(&shader),
            gbs(best(&copy)),
            best(&copy)
        );
    }
    drop((sources, heap, sink));
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };

    // ---- 3. limits
    println!("\n== 3. limits");
    let mem = virtual_alloc(64 * MB, true);
    match import(&dev3, unsafe { mem.add(64 << 10) }) {
        Ok(h) => println!("  address 64 KiB into an allocation: ok, heap size {} MB", unsafe { h.GetDesc() }.SizeInBytes >> 20),
        Err(e) => println!("  address 64 KiB into an allocation: FAILED {e:?}"),
    }
    match import(&dev3, unsafe { mem.add(4096) }) {
        Ok(h) => println!("  address 4 KiB into an allocation: ok, heap size {} MB", unsafe { h.GetDesc() }.SizeInBytes >> 20),
        Err(e) => println!("  address 4 KiB into an allocation: FAILED {e:?}"),
    }
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };

    // Reservation of 64 MB, the first 32 committed.
    let mem = virtual_alloc(64 * MB, false);
    unsafe { VirtualAlloc(Some(mem.cast()), 32 * MB, MEM_COMMIT, PAGE_READWRITE) };
    match import(&dev3, mem) {
        Ok(h) => println!("  64 MB reserved, first 32 committed: ok, heap size {} MB", unsafe { h.GetDesc() }.SizeInBytes >> 20),
        Err(e) => println!("  64 MB reserved, first 32 committed: FAILED {e:?}"),
    }
    // Reserved, the middle 32 committed: import at the committed part.
    let mem2 = virtual_alloc(64 * MB, false);
    unsafe { VirtualAlloc(Some(mem2.add(16 * MB).cast()), 32 * MB, MEM_COMMIT, PAGE_READWRITE) };
    match import(&dev3, unsafe { mem2.add(16 * MB) }) {
        Ok(h) => println!("  64 MB reserved, 16..48 committed, import at 16: ok, heap size {} MB", unsafe { h.GetDesc() }.SizeInBytes >> 20),
        Err(e) => println!("  64 MB reserved, 16..48 committed, import at 16: FAILED {e:?}"),
    }
    unsafe {
        VirtualFree(mem.cast(), 0, MEM_RELEASE)?;
        VirtualFree(mem2.cast(), 0, MEM_RELEASE)?;
    }

    // Many 64 KiB imports, each its own allocation.
    let n = 512;
    let blocks: Vec<*mut u8> = (0..n).map(|_| virtual_alloc(64 << 10, true)).collect();
    let t = Instant::now();
    let mut heaps = vec![];
    let mut failed = 0;
    for &b in &blocks {
        match import(&dev3, b) {
            Ok(h) => heaps.push(h),
            Err(_) => failed += 1,
        }
    }
    let import_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let res: Vec<_> = heaps.iter().filter_map(|h| placed(&dev, h, 64 << 10, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER).ok()).collect();
    let place_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "  {n} imports of 64 KiB: {failed} failed, {:.1} us each; placed buffers {:.1} us each ({} made)",
        import_ms * 1e3 / n as f64,
        place_ms * 1e3 / heaps.len().max(1) as f64,
        res.len()
    );
    let t = Instant::now();
    drop(res);
    drop(heaps);
    println!("  releasing them: {:.1} us each", t.elapsed().as_secs_f64() * 1e6 / n as f64);
    for b in blocks {
        unsafe { VirtualFree(b.cast(), 0, MEM_RELEASE)? };
    }

    // One 2 GB import: what it does to GTT and RAM.
    println!("  2 GB import:");
    counters("before");
    let big = 2048 * MB;
    let mem = virtual_alloc(big, true);
    unsafe { std::ptr::write_bytes(mem, 1, big) };
    counters("allocated and written");
    let t = Instant::now();
    match import(&dev3, mem) {
        Ok(heap) => {
            println!("    import ok in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
            counters("imported");
            let r = placed(&dev, &heap, big as u64, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER)?;
            gpu.run(|l| unsafe {
                l.SetComputeRootSignature(&root);
                l.SetPipelineState(&pso);
                l.SetComputeRoot32BitConstant(0, (big / 16) as u32, 0);
                l.SetComputeRoot32BitConstant(0, threads, 1);
                l.SetComputeRootShaderResourceView(1, r.GetGPUVirtualAddress());
                l.SetComputeRootUnorderedAccessView(2, out.GetGPUVirtualAddress());
                l.Dispatch(threads / 256, 1, 1);
            })?;
            counters("read by the GPU");
            drop(r);
            drop(heap);
            counters("heap released");
        }
        Err(e) => println!("    import FAILED {e:?}"),
    }
    unsafe { VirtualFree(mem.cast(), 0, MEM_RELEASE)? };
    counters("memory freed");
    println!("\ndone");
    Ok(())
}
