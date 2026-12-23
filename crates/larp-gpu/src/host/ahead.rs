//! Lists of the layer's own that go ahead of a submission's lists, sent in
//! one `ExecuteCommandLists` call with what follows them on the graphics
//! queue.
//!
//! Under vkd3d-proton each call is a job of its own for the kernel, and
//! amdgpu keeps two jobs on the card at a time (`sched_hw_submission`): the
//! next goes there when a kernel thread has woken for the end of the first.
//! A job of a few copies is over before that, and the card stands idle with
//! work queued behind it. Nearly every submission has such a list ahead of
//! it, so they are held here until the next call to the queue, whichever it
//! is ([`super::Host::with_queue`]): another call takes them in front of its
//! own lists, anything else (a signal, tile mappings, a present) comes behind
//! a call for them alone. Their place in the queue's order is the one they
//! were given, but for waits on the queue: a wait goes ahead of them and
//! they stay held ([`super::Host::queue_wait`]), as the lists the wait is for
//! are behind them anyway.
//!
//! What vkd3d-proton does between two calls is one barrier, all work and
//! memory before against all after, at the end of each
//! (`d3d12_command_queue_ExecuteCommandLists`); each list held ends with the
//! same ([`close`]). On Windows' own D3D12 the end of a call also takes
//! buffers back to the common state, which no barrier does, so there every
//! list goes at once, as a call of its own ([`holds`]).

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// Whether lists are held for the call behind them.
pub(crate) fn holds() -> bool {
    super::on_wine()
}

/// Whether a list put behind `lists`, what a submission has so far, runs right
/// behind the barrier at the end of a call or of a list held for this one: a
/// wait for all earlier work on the queue is done there already, and a list of
/// that wait alone would be a job of nothing.
pub(super) fn behind_a_call<T>(lists: &[T]) -> bool {
    holds() && lists.is_empty()
}

/// Ends and closes `list`, to be held: behind everything in it stands what
/// vkd3d-proton puts at the end of a call.
pub(super) fn close(list: &ID3D12GraphicsCommandList) -> windows::core::Result<ID3D12CommandList> {
    let all = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    };
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &all },
    };
    // SAFETY: an open list of the caller's; the barrier outlives the call.
    unsafe {
        list.cast::<ID3D12GraphicsCommandList7>()?.Barrier(&[group]);
        list.Close()?;
    }
    list.cast()
}

/// What went to the graphics queue since the last report.
pub(super) enum Count {
    /// Calls with a submission's lists.
    Calls,
    /// Of them, those beyond one for each group: cuts at barriers (`super::scopes`).
    Cuts,
    /// Lists of the layer's own that went in such a call.
    Joined,
    /// Calls for held lists alone.
    Alone,
    /// Value writes not signalled behind, no other queue being there to wait.
    Unmarked,
    /// Submissions not split (`super::sendprep`), the card being behind.
    Whole,
}

static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(super) fn count(what: Count, n: usize) {
    COUNTS[what as usize].fetch_add(n as u64, Ordering::Relaxed);
}

/// The report's line, behind the card's times (`crate::cardzones`).
pub(crate) fn report(frames: f64) {
    let [calls, cuts, joined, alone, unmarked, whole] =
        COUNTS.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::info!(
        "calls to the graphics queue (LARP_CARD_TIMES), per frame over {frames:.0} frames: {calls:.1} with submissions' \
         lists, {cuts:.1} of them cut off at a barrier; the layer's own lists ahead of them: {joined:.1} in those calls, \
         {alone:.1} calls for them alone; {unmarked:.1} value writes with no signal of their own, {whole:.1} submissions \
         not split with the card behind"
    );
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// A chain of copies over held lists and the calls behind them: each
    /// reads what the one before wrote, in one call or not.
    #[test]
    fn held_lists_run_in_their_place() {
        // Alone in a process: the lists held ahead and the submissions' numbers are the
        // process's, which the other tests of the binary send to and set.
        crate::host::alone_in_process::alone(module_path!(), "held_lists_run_in_their_place", &[], || {
            let Some(host) = host() else { return };
            if !super::holds() {
                return;
            }
            let buffer = |name: &str| {
                let made = host.uav_buffer(Pool::Copies, 1 << 20).expect("a buffer");
                super::super::name(&made, || name.into());
                made
            };
            let (a, b, c) = (buffer("a"), buffer("b"), buffer("c"));
            let (up, at) = host.upload_buffer(Pool::Upload, 1 << 20).expect("upload memory");
            for round in 0..8u32 {
                let words = |i: usize| round.wrapping_mul(0x9e37_79b9) ^ i as u32;
                // SAFETY: the upload buffer's mapped memory, which no list reads now.
                let mapped = unsafe { std::slice::from_raw_parts_mut(at.cast::<u32>(), 1 << 18) };
                mapped.iter_mut().enumerate().for_each(|(i, w)| *w = words(i));
                let back = host.read_back_buffer(Pool::Copies, 1 << 20).expect("read-back memory");
                let copy = |to: &ID3D12Resource, from: &ID3D12Resource| {
                    let (allocator, list) = host.own_pair().expect("a list");
                    // SAFETY: a closed list of ours on its allocator; live buffers.
                    unsafe {
                        allocator.Reset().unwrap();
                        list.Reset(&allocator, None).unwrap();
                        list.CopyBufferRegion(to, 0, from, 0, 1 << 20);
                    }
                    (allocator, list)
                };
                let (first, second, third, last) = (copy(&a, &up), copy(&b, &a), copy(&c, &b), copy(&back, &c));
                host.send_ahead(&first.1).unwrap();
                host.send_ahead(&second.1).unwrap();
                // SAFETY: an open list of ours.
                unsafe { last.1.Close() }.unwrap();
                let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
                if round % 2 == 1 {
                    // A signal between: those held so far go ahead of it.
                    host.signal(&mut submitted, crate::queues::GRAPHICS).unwrap();
                    assert!(host.ahead.lock().unwrap().is_empty(), "a signal went past held lists");
                }
                host.send_ahead(&third.1).unwrap();
                assert!(!host.ahead.lock().unwrap().is_empty());
                let lists = [last.1.cast().ok()];
                let value = host
                    .send_lists(&mut submitted, crate::queues::GRAPHICS, &lists, &scopes::Scopes::default(), 0)
                    .unwrap();
                assert!(host.ahead.lock().unwrap().is_empty(), "a call left held lists behind");
                drop(submitted);
                // SAFETY: the fence is live; a null event waits in the call.
                unsafe { host.fences[crate::queues::GRAPHICS].SetEventOnCompletion(value, HANDLE::default()) }.unwrap();
                let mut mapped = std::ptr::null_mut();
                // SAFETY: a read-back buffer of this size; its copy has run.
                let read = unsafe {
                    back.Map(0, None, Some(&mut mapped)).unwrap();
                    std::slice::from_raw_parts(mapped.cast::<u32>(), 1 << 18)
                };
                assert!(read.iter().enumerate().all(|(i, &w)| w == words(i)), "round {round}: a list ran out of its place");
            }
        });
    }

    /// A title list of waits alone, submitted again with no reset, adds no
    /// list at a submission's start, and what is sent behind it still runs
    /// behind what was sent before it.
    #[test]
    fn a_repeated_wait_at_the_start_of_a_call_is_the_call_before() {
        // Alone in a process: the lists held ahead and the submissions' numbers are the
        // process's, which the other tests of the binary send to and set.
        crate::host::alone_in_process::alone(module_path!(), "a_repeated_wait_at_the_start_of_a_call_is_the_call_before", &[], || {
            let Some(host) = host() else { return };
            assert_eq!(super::behind_a_call::<()>(&[]), super::holds());
            assert!(!super::behind_a_call(&[()]), "a wait behind lists of its own call was left out");
            let copies = host.uav_buffer(Pool::Copies, 1 << 20).expect("a buffer");
            let (up, at) = host.upload_buffer(Pool::Upload, 1 << 20).expect("upload memory");
            for round in 0..8u32 {
                let words = |i: usize| round.wrapping_mul(0x9e37_79b9) ^ i as u32;
                // SAFETY: the upload buffer's mapped memory, which no list reads now.
                let mapped = unsafe { std::slice::from_raw_parts_mut(at.cast::<u32>(), 1 << 18) };
                mapped.iter_mut().enumerate().for_each(|(i, w)| *w = words(i));
                let back = host.read_back_buffer(Pool::Copies, 1 << 20).expect("read-back memory");
                let copy = |to: &ID3D12Resource, from: &ID3D12Resource| {
                    let list = host.new_list().expect("a list");
                    // SAFETY: an open list; live buffers.
                    unsafe { list.list().CopyBufferRegion(to, 0, from, 0, 1 << 20) };
                    list.close();
                    list
                };
                let (first, last) = (copy(&copies, &up), copy(&back, &copies));
                let waits = host.new_closed_list().expect("a list");
                waits.mark(Repeat { syncs: true, again: true, worked: false });
                assert!(waits.released());
                host.execute(&[&first]);
                host.execute(&[&waits]);
                host.execute(&[&last]);
                let mut mapped = std::ptr::null_mut();
                // SAFETY: a read-back buffer of this size; its copy has run.
                let read = unsafe {
                    back.Map(0, None, Some(&mut mapped)).unwrap();
                    std::slice::from_raw_parts(mapped.cast::<u32>(), 1 << 18)
                };
                assert!(read.iter().enumerate().all(|(i, &w)| w == words(i)), "round {round}: work passed the wait");
            }
        });
    }

    /// What a title's frame does with what the layer sends ahead of it: a
    /// texture made in this round and filled, in memory another texture had
    /// the round before; constants, words and the arguments of an indirect
    /// dispatch copied up; read by a shader in the call behind them, with
    /// work of the round before still on the card.
    #[test]
    fn held_uploads_reach_every_reader() {
        // Alone in a process: the lists held ahead and the submissions' numbers are the
        // process's, which the other tests of the binary send to and set.
        crate::host::alone_in_process::alone(module_path!(), "held_uploads_reach_every_reader", &[], || {
            use windows::Win32::Graphics::Direct3D::{Fxc::D3DCompile, ID3DBlob};
            let Some(host) = host() else { return };
            if !super::holds() {
                return;
            }
            const CODE: &str = "Texture2D<uint> image : register(t0); ByteAddressBuffer words : register(t1);
                cbuffer C : register(b0) { uint4 c[64]; } cbuffer R : register(b1) { uint at; };
                RWByteAddressBuffer o : register(u0);
                [numthreads(64,1,1)] void main(uint3 i : SV_DispatchThreadID) {
                    o.Store4(at + i.x * 16, uint4(image[uint2(i.x % 256, i.x / 256)], words.Load(i.x * 4), c[i.x % 64].x, i.y + 1)); }";
            const WORDS: usize = 256 * 256;
            const OUT: u64 = WORDS as u64 * 16;
            let device = &host.device;
            // SAFETY: plain D3D12 calls on live objects, sizes as asked for here.
            unsafe {
                let mut code: Option<ID3DBlob> = None;
                D3DCompile(CODE.as_ptr().cast(), CODE.len(), None, None, None, windows::core::s!("main"), windows::core::s!("cs_5_1"), 0, 0, &mut code, None).unwrap();
                let code = code.unwrap();
                let range = D3D12_DESCRIPTOR_RANGE { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: 1, ..Default::default() };
                let root = |kind, register| D3D12_ROOT_PARAMETER {
                    ParameterType: kind,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                };
                let parameters = [
                    D3D12_ROOT_PARAMETER {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                        Anonymous: D3D12_ROOT_PARAMETER_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range } },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                    },
                    root(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
                    root(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
                    root(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
                    D3D12_ROOT_PARAMETER {
                        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                        Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 1, RegisterSpace: 0, Num32BitValues: 1 } },
                        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                    },
                ];
                let mut blob = None;
                D3D12SerializeRootSignature(&D3D12_ROOT_SIGNATURE_DESC { NumParameters: 5, pParameters: parameters.as_ptr(), ..Default::default() }, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
                let blob = blob.unwrap();
                let signature: ID3D12RootSignature = device.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize())).unwrap();
                let pipeline: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&signature),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() },
                    ..Default::default()
                }).unwrap();
                // A root constant and a dispatch: vkd3d-proton makes commands of
                // its own from such arguments, ahead of the list.
                let arguments = [
                    D3D12_INDIRECT_ARGUMENT_DESC {
                        Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT,
                        Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 { Constant: D3D12_INDIRECT_ARGUMENT_DESC_0_1 { RootParameterIndex: 4, DestOffsetIn32BitValues: 0, Num32BitValuesToSet: 1 } },
                    },
                    D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() },
                ];
                let mut commands: Option<ID3D12CommandSignature> = None;
                device.CreateCommandSignature(&D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 16, NumArgumentDescs: 2, pArgumentDescs: arguments.as_ptr(), NodeMask: 0 }, &signature, &mut commands).unwrap();
                let commands = commands.unwrap();
                let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 64, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0 }).unwrap();
                let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
                let memory: ID3D12Heap = {
                    let mut made = None;
                    device.CreateHeap(&D3D12_HEAP_DESC {
                        SizeInBytes: 1 << 20,
                        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        Alignment: 0,
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES,
                    }, &mut made).unwrap();
                    made.unwrap()
                };
                let size = WORDS as u64 * 4;
                let card = host.uav_buffer(Pool::Copies, 1 << 20).unwrap();
                let out = host.uav_buffer(Pool::Copies, OUT).unwrap();
                let shape = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Alignment: 0, Width: 256, Height: 256, DepthOrArraySize: 1, MipLevels: 1,
                    Format: DXGI_FORMAT_R32_UINT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, Flags: D3D12_RESOURCE_FLAG_NONE,
                };
                let open = || {
                    let (allocator, list) = host.own_pair().unwrap();
                    allocator.Reset().unwrap();
                    list.Reset(&allocator, None).unwrap();
                    (allocator, list)
                };
                let mut kept = Vec::new();
                let mut reads = Vec::new();
                for round in 0..64u32 {
                    let word = |i: usize| (round + 1).wrapping_mul(0x9e37_79b9) ^ i as u32;
                    let (up, at) = host.upload_buffer(Pool::Upload, 2 << 20).unwrap();
                    let mapped = std::slice::from_raw_parts_mut(at.cast::<u32>(), (2 << 20) / 4);
                    mapped.iter_mut().enumerate().for_each(|(i, w)| *w = word(i));
                    // Behind the words: constants, and the arguments.
                    let (constants, indirect) = (size as usize / 4, size as usize / 4 + 1024);
                    mapped[indirect..indirect + 4].copy_from_slice(&[0, WORDS as u32 / 64, 1, 1]);
                    let mut texture: Option<ID3D12Resource> = None;
                    device.CreatePlacedResource(&memory, 0, &shape, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut texture).unwrap();
                    let texture = texture.unwrap();
                    let mut cpu = views.GetCPUDescriptorHandleForHeapStart();
                    cpu.ptr += (round * step) as usize;
                    let mut gpu = views.GetGPUDescriptorHandleForHeapStart();
                    gpu.ptr += u64::from(round * step);
                    device.CreateShaderResourceView(&texture, None, cpu);

                    let (buffers, textures, title) = (open(), open(), open());
                    buffers.1.CopyBufferRegion(&card, 0, &up, 0, size + 8192);
                    let to = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::transmute_copy(&texture), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 } };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: std::mem::transmute_copy(&up),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32_UINT, Width: 256, Height: 256, Depth: 1, RowPitch: 1024 },
                        } },
                    };
                    textures.1.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    textures.1.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE)]);

                    let read = host.read_back_buffer(Pool::Copies, OUT).unwrap();
                    let t = &title.1;
                    t.SetDescriptorHeaps(&[Some(views.clone())]);
                    t.SetComputeRootSignature(&signature);
                    t.SetPipelineState(&pipeline);
                    t.SetComputeRootDescriptorTable(0, gpu);
                    t.SetComputeRootShaderResourceView(1, card.GetGPUVirtualAddress());
                    t.SetComputeRootConstantBufferView(2, card.GetGPUVirtualAddress() + constants as u64 * 4);
                    t.SetComputeRootUnorderedAccessView(3, out.GetGPUVirtualAddress());
                    t.ExecuteIndirect(&commands, 1, &card, indirect as u64 * 4, None, 0);
                    t.ResourceBarrier(&[transition(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    t.CopyBufferRegion(&read, 0, &out, 0, OUT);
                    t.ResourceBarrier(&[transition(&out, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                    t.Close().unwrap();

                    host.send_ahead(&textures.1).unwrap();
                    host.send_ahead(&buffers.1).unwrap();
                    let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
                    let value = host.send_lists(&mut submitted, crate::queues::GRAPHICS, &[t.cast().ok()], &scopes::Scopes::default(), 0).unwrap();
                    drop(submitted);
                    kept.push((buffers, textures, title, texture, up));
                    reads.push((read, value));
                }
                let mut wrong = [0usize; 4];
                for (round, (read, value)) in reads.iter().enumerate() {
                    host.fences[crate::queues::GRAPHICS].SetEventOnCompletion(*value, HANDLE::default()).unwrap();
                    let word = |i: usize| (round as u32 + 1).wrapping_mul(0x9e37_79b9) ^ i as u32;
                    let mut data = std::ptr::null_mut();
                    read.Map(0, None, Some(&mut data)).unwrap();
                    let got = std::slice::from_raw_parts(data.cast::<[u32; 4]>(), WORDS);
                    for (i, g) in got.iter().enumerate() {
                        let want = [word(i), word(i), word(size as usize / 4 + (i % 64) * 4), 1];
                        (0..4).for_each(|k| wrong[k] += usize::from(g[k] != want[k]));
                    }
                }
                assert_eq!(wrong, [0; 4], "texels, words, constants, groups that are not their round's");
            }
        });
    }

    /// A texture object filled ahead of a list whose barrier names it with
    /// nothing to wait for (`SyncBefore` NONE: legal for the first use in a
    /// call only). Folded, the fill is an earlier use in the same call.
    #[test]
    fn a_held_fill_is_done_before_a_barrier_that_waits_for_nothing() {
        // Alone in a process: the lists held ahead and the submissions' numbers are the
        // process's, which the other tests of the binary send to and set.
        crate::host::alone_in_process::alone(module_path!(), "a_held_fill_is_done_before_a_barrier_that_waits_for_nothing", &[], || {
            let Some(host) = host() else { return };
            if !super::holds() {
                return;
            }
            const SIDE: u32 = 2048;
            const BYTES: u64 = SIDE as u64 * SIDE as u64 * 4;
            let mut wrong = Vec::new();
            for flags in [D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS] {
                for folded in [false, true] {
                    // SAFETY: plain D3D12 calls on live objects, sizes as asked for here.
                    unsafe {
                        let shape = D3D12_RESOURCE_DESC1 {
                            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: SIDE.into(), Height: SIDE, DepthOrArraySize: 1, MipLevels: 1,
                            Format: DXGI_FORMAT_R8G8B8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Flags: flags, ..Default::default()
                        };
                        let mut texture: Option<ID3D12Resource> = None;
                        host.device.cast::<ID3D12Device10>().unwrap().CreateCommittedResource3(
                            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &shape,
                            D3D12_BARRIER_LAYOUT_SHADER_RESOURCE, None, None, None, &mut texture).unwrap();
                        let texture = texture.unwrap();
                        let barrier = |sync: [D3D12_BARRIER_SYNC; 2], access: [D3D12_BARRIER_ACCESS; 2], layout: [D3D12_BARRIER_LAYOUT; 2]| D3D12_TEXTURE_BARRIER {
                            SyncBefore: sync[0], SyncAfter: sync[1], AccessBefore: access[0], AccessAfter: access[1], LayoutBefore: layout[0], LayoutAfter: layout[1],
                            pResource: std::mem::transmute_copy(&texture),
                            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
                            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
                        };
                        let place = |buffer: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(buffer),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                                Offset: 0,
                                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: SIDE, Height: SIDE, Depth: 1, RowPitch: SIDE * 4 },
                            } },
                        };
                        let whole = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::transmute_copy(&texture), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 } };
                        let put = |list: &ID3D12GraphicsCommandList, one: D3D12_TEXTURE_BARRIER| list.cast::<ID3D12GraphicsCommandList7>().unwrap().Barrier(&[D3D12_BARRIER_GROUP {
                            Type: D3D12_BARRIER_TYPE_TEXTURE, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &one },
                        }]);
                        let (sampled, dest, source) = (D3D12_BARRIER_LAYOUT_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_COPY_DEST, D3D12_BARRIER_LAYOUT_COPY_SOURCE);
                        let mut kept = Vec::new();
                        for round in 0..24u32 {
                            let (up, at) = host.upload_buffer(Pool::Upload, BYTES).unwrap();
                            std::slice::from_raw_parts_mut(at.cast::<u32>(), (BYTES / 4) as usize).iter_mut().enumerate().for_each(|(i, w)| *w = (round + 1).wrapping_mul(0x0101_0101) ^ i as u32);
                            let read = host.read_back_buffer(Pool::Copies, BYTES).unwrap();
                            let lists = [(); 2].map(|_| {
                                let (allocator, list) = host.own_pair().unwrap();
                                allocator.Reset().unwrap();
                                list.Reset(&allocator, None).unwrap();
                                (allocator, list)
                            });
                            let [(_, fill), (_, title)] = &lists;
                            put(fill, barrier([D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_COPY], [D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_ACCESS_COPY_DEST], [sampled, dest]));
                            fill.CopyTextureRegion(&whole, 0, 0, 0, &place(&up), None);
                            put(fill, barrier([D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_SYNC_ALL], [D3D12_BARRIER_ACCESS_COPY_DEST, D3D12_BARRIER_ACCESS_COMMON], [dest, sampled]));
                            put(title, barrier([D3D12_BARRIER_SYNC_NONE, D3D12_BARRIER_SYNC_COPY], [D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_ACCESS_COPY_SOURCE], [sampled, source]));
                            title.CopyTextureRegion(&place(&read), 0, 0, 0, &whole, None);
                            put(title, barrier([D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_SYNC_ALL], [D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_ACCESS_COMMON], [source, sampled]));
                            title.Close().unwrap();
                            host.send_ahead(fill).unwrap();
                            if !folded {
                                host.with_queue(crate::queues::GRAPHICS, |_| ());
                            }
                            let mut submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
                            let value = host.send_lists(&mut submitted, crate::queues::GRAPHICS, &[title.cast().ok()], &scopes::Scopes::default(), 0).unwrap();
                            drop(submitted);
                            kept.push((lists, up, read, value));
                        }
                        let mut texels = 0;
                        for (round, (_, _, read, value)) in kept.iter().enumerate() {
                            host.fences[crate::queues::GRAPHICS].SetEventOnCompletion(*value, HANDLE::default()).unwrap();
                            let mut data = std::ptr::null_mut();
                            read.Map(0, None, Some(&mut data)).unwrap();
                            texels += std::slice::from_raw_parts(data.cast::<u32>(), (BYTES / 4) as usize).iter().enumerate()
                                .filter(|&(i, w)| *w != (round as u32 + 1).wrapping_mul(0x0101_0101) ^ i as u32).count();
                        }
                        wrong.push((flags.0, folded, texels));
                    }
                }
            }
            println!("(flags, folded, wrong texels) {wrong:?}");
            assert!(wrong.iter().all(|w| w.2 == 0), "(flags, folded, wrong texels) {wrong:?}");
        });
    }
}
