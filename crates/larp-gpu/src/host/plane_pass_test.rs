use super::*;
use crate::resource::{HostTexture, Twin};
use std::sync::Arc;

const SIZE: [u32; 2] = [960, 544];
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

/// The title's depth texture of `format` that its shaders write as well, with its twins.
fn depth_texture(format: i32) -> (windows::core::IUnknown, Arc<HostTexture>, Arc<Twin>) {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(SIZE[0]),
        Height: SIZE[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT(format),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut raw = std::ptr::null();
    let (heap, desc) = ((&raw const heap).cast(), (&raw const desc).cast());
    let iid = &crate::resource::PAGEABLE_IIDS[0];
    let made = crate::resource::create_committed(std::ptr::null(), heap, 0, desc, 0, std::ptr::null(), iid, &mut raw);
    assert_eq!(made, crate::object::S_OK);
    let (copy, twin) = crate::resource::host_side(raw).expect("a host texture");
    // SAFETY: the title's object, whose one reference is ours; it has the slots of IUnknown.
    let owner = unsafe { windows::core::IUnknown::from_raw(raw.cast_mut().cast()) };
    (owner, copy, twin.expect("its twins"))
}

/// Runs what `record` records and waits for it.
fn run(host: &Host, record: impl FnOnce(&HostList)) {
    let list = host.new_list().expect("a list");
    record(&list);
    list.close();
    host.execute(&[&list]);
    // SAFETY: a fence of ours on a live queue.
    unsafe {
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
        host.queues[crate::queues::GRAPHICS].Signal(&fence, 1).expect("a signal");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while fence.GetCompletedValue() < 1 {
            assert!(std::time::Instant::now() < until, "the card took over 10 s");
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        host.device.GetDeviceRemovedReason().expect("the device was removed");
    }
}

/// Gives `texture`, a twin of `bytes` a texel, the value `of` each texel.
fn fill(host: &Host, texture: &ID3D12Resource, bytes: usize, of: impl Fn(usize) -> u32) {
    // SAFETY: plain creation, a footprint of the texture, and our buffer's own bytes.
    unsafe {
        let desc = texture.GetDesc();
        let (mut place, mut total) = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(), 0);
        host.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut place), None, None, Some(&mut total));
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let of_buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: total,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        host.device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &of_buffer, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut buffer)
            .expect("a buffer");
        let buffer = buffer.expect("a buffer");
        let mut at = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut at)).expect("a map");
        for y in 0..SIZE[1] as usize {
            let row = at.cast::<u8>().add(y * place.Footprint.RowPitch as usize);
            for x in 0..SIZE[0] as usize {
                let value = of(y * SIZE[0] as usize + x).to_le_bytes();
                std::ptr::copy_nonoverlapping(value.as_ptr(), row.add(x * bytes), bytes);
            }
        }
        buffer.Unmap(0, None);
        run(host, |list| {
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: place },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.list().ResourceBarrier(&[transition(texture, REST, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.list().CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.list().ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_DEST, REST)]);
        });
    }
}

/// The bytes of both planes of `depth`, rows end to end.
fn planes(host: &Host, depth: &ID3D12Resource) -> [Vec<u8>; 2] {
    [0, 1].map(|plane| {
        let mut back = None;
        run(host, |list| {
            let (common, source) = (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            // SAFETY: an open list and a live texture.
            unsafe { list.list().ResourceBarrier(&[transition(depth, common, source)]) };
            back = crate::capture::read_back_of(&host.device, &list.list(), depth, plane);
            // SAFETY: as above.
            unsafe { list.list().ResourceBarrier(&[transition(depth, source, common)]) };
        });
        let (buffer, place) = back.expect("a copy back");
        let row = SIZE[0] as usize * if plane == 0 { 4 } else { 1 };
        let mut out = Vec::with_capacity(row * SIZE[1] as usize);
        // SAFETY: our buffer, with the rows of its footprint.
        unsafe {
            let mut at = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut at)).expect("a map");
            for y in 0..SIZE[1] as usize {
                let from = at.cast::<u8>().add(y * place.Footprint.RowPitch as usize);
                out.extend_from_slice(std::slice::from_raw_parts(from, row));
            }
            buffer.Unmap(0, None);
        }
        out
    })
}

/// The one pass gives both planes the bits the stencil's copy through a buffer and the depth's pass give them, for the
/// console's 16-bit depth and for floats; and what each takes the card.
#[test]
#[ignore = "requires a hardware D3D12 adapter"]
fn one_pass_writes_both_planes_as_the_copy_and_the_pass_do_on_hardware() {
    let host = host().expect("a host device");
    for (format, float) in [(118, false), (20, true)] {
        let (_owner, depth, twin) = depth_texture(format);
        let plane = twin.plane.as_ref().expect("the depth plane's twin");
        assert!(plane_pass_with_stencil(&depth.texture, &plane.texture), "the card writes no stencil from shaders");
        let mixed = |n: usize| (n as u32).wrapping_mul(0x9E37_79B1);
        // Every step of 16 bits is among them.
        fill(host, &plane.texture, if float { 4 } else { 2 }, |n| if float { (mixed(n) as f32 / u32::MAX as f32).to_bits() } else { n as u32 });
        fill(host, &twin.colour.texture, 1, |n| mixed(n) >> 24);
        let clear = |list: &HostList| {
            let (common, write) = (D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_DEPTH_WRITE);
            let view = D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: plane_kind(&depth.texture, &plane.texture).1,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            // SAFETY: an open list and a live texture.
            unsafe {
                list.list().ResourceBarrier(&[transition(&depth.texture, common, write)]);
                let target = host.dsv(&depth.texture, Some(&view));
                list.list().ClearDepthStencilView(target, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 0.3, 77, None);
                list.list().ResourceBarrier(&[transition(&depth.texture, write, common)]);
            }
        };
        let apart = |list: &HostList| {
            assert!(list.twin_copy(&depth, &twin, crate::barriers::WHOLE, false));
            let [write, back] = crate::barriers::depth_written(&depth);
            crate::barriers::record_textures(&list.list(), &[write]);
            list.own_use(plane, 0x80);
            record_plane_pass(list, &depth.texture, &plane.texture, None);
            list.own_use(plane, 0x8);
            crate::barriers::record_textures(&list.list(), &[back]);
        };
        let together = |list: &HostList| list.twin_out(&depth, &twin, crate::barriers::WHOLE);
        run(host, clear);
        run(host, apart);
        let before = planes(host, &depth.texture);
        run(host, clear);
        assert!(planes(host, &depth.texture) != before, "the clear leaves the planes as they were");
        run(host, together);
        let after = planes(host, &depth.texture);
        assert!(before[1].iter().enumerate().all(|(n, &s)| u32::from(s) == mixed(n) >> 24), "the stencil is the twin's");
        assert!(after[0] == before[0], "format {format}: the depth planes differ");
        assert!(after[1] == before[1], "format {format}: the stencil planes differ");
        let mut ms = [Vec::new(), Vec::new()];
        for _ in 0..9 {
            ms[0].push(timed(host, &apart));
            ms[1].push(timed(host, &together));
        }
        let ms = ms.map(|mut of| {
            of.sort_by(f64::total_cmp);
            of[of.len() / 2]
        });
        println!("result: format {format}: {:.3} ms apart, {:.3} ms together", ms[0], ms[1]);
    }
}

/// The card's milliseconds in what `record` records, of many in a list.
fn timed(host: &Host, record: &dyn Fn(&HostList)) -> f64 {
    const TIMES: usize = 100;
    const STAMP: D3D12_QUERY_TYPE = D3D12_QUERY_TYPE_TIMESTAMP;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 16,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let (mut stamps, mut out): (Option<ID3D12QueryHeap>, Option<ID3D12Resource>) = (None, None);
    // SAFETY: plain creation.
    unsafe {
        let of = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
        host.device.CreateQueryHeap(&of, &mut stamps).expect("a query heap");
        host.device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut out)
            .expect("a buffer");
    }
    let (stamps, out) = (stamps.expect("a query heap"), out.expect("a buffer"));
    run(host, |list| {
        (0..TIMES).for_each(|_| record(list));
        // SAFETY: an open list and objects of ours.
        unsafe { list.list().EndQuery(&stamps, STAMP, 0) };
        (0..TIMES).for_each(|_| record(list));
        // SAFETY: as above.
        unsafe {
            list.list().EndQuery(&stamps, STAMP, 1);
            list.list().ResolveQueryData(&stamps, STAMP, 0, 2, &out, 0);
        }
    });
    let mut at = std::ptr::null_mut();
    // SAFETY: our buffer of two timestamps, written by a list that has run.
    let [from, to] = unsafe {
        out.Map(0, None, Some(&mut at)).expect("a map");
        let stamps = at.cast::<[u64; 2]>().read_unaligned();
        out.Unmap(0, None);
        stamps
    };
    let frequency = host.queue_clock(crate::queues::GRAPHICS).expect("a clock").1;
    (to - from) as f64 * 1e3 / frequency as f64 / TIMES as f64
}
