use super::*;

use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

#[test]
fn the_flow_scale_is_held_to_what_the_model_takes() {
    let before = Options::asked();
    for (asked, taken) in [(Some(50), 50), (Some(5), 25), (Some(400), 100), (None, DEFAULT_FLOW)] {
        ask_flow(asked);
        assert_eq!(Options::asked().flow_percent, taken, "{asked:?}");
    }
    ask_flow(Some(before.flow_percent));
}

#[test]
fn only_hdr_pictures_take_the_luma_of_larps_own() {
    for (format, hdr10, wanted) in [
        (DXGI_FORMAT_R8G8B8A8_UNORM, false, Encoding::Sdr),
        (DXGI_FORMAT_B8G8R8A8_UNORM, true, Encoding::Sdr),
        (DXGI_FORMAT_R10G10B10A2_UNORM, false, Encoding::Sdr),
        (DXGI_FORMAT_R10G10B10A2_UNORM, true, Encoding::Pq),
        (DXGI_FORMAT_R16G16B16A16_FLOAT, false, Encoding::Linear),
    ] {
        assert_eq!(Encoding::of(format, hdr10), wanted, "{format:?} {hdr10}");
    }
}

#[test]
fn every_pass_fits_the_table() {
    for quality in [false, true] {
        for shader in Shader::ALL {
            let interface = shader.interface(quality);
            assert!(interface.textures <= SRVS as usize && interface.storage <= UAVS as usize, "{shader:?}");
        }
    }
}

/// Under Wine, `D3DCompile` is a compiler with less to it than Microsoft's.
#[test]
fn the_luma_of_hdr_pictures_compiles_with_the_compiler_there_is() {
    let code = crate::host::compile(include_str!("luma.hlsl"), windows::core::s!("main"), windows::core::s!("cs_5_1"));
    assert!(code.is_ok_and(|code| !code.is_empty()));
}

#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH)"]
fn the_users_file_holds_both_models() {
    assert_eq!(available(), Ok(MOST));
}

const SIZE: [u32; 2] = [1920, 1080];

/// A list, its queue and fence, and timestamps around what is recorded.
struct Bench {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    sent: u64,
    stamps: ID3D12QueryHeap,
    stamps_out: ID3D12Resource,
}

fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, bytes: u64, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made = None;
    // SAFETY: plain creation of a buffer.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.expect("a buffer");
    made.expect("a buffer")
}

fn picture(device: &ID3D12Device, format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = texture_desc(SIZE, format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let mut made = None;
    // SAFETY: plain creation of a texture.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.expect("a picture");
    made.expect("a picture")
}

const PITCH: u32 = SIZE[0] * 4;
const BYTES: usize = (PITCH * SIZE[1]) as usize;

impl Bench {
    fn new(device: &ID3D12Device) -> Bench {
        // SAFETY: plain object creation and queries on a live device.
        unsafe {
            let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).expect("a queue");
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).expect("an allocator");
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None).expect("a list");
            let mut stamps = None;
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 },
                    &mut stamps,
                )
                .expect("a query heap");
            Bench {
                device: device.clone(),
                queue,
                allocator,
                list,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence"),
                sent: 0,
                stamps: stamps.expect("a query heap"),
                stamps_out: buffer(device, D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_STATE_COPY_DEST),
            }
        }
    }

    /// Runs what `record` records and waits for it; the card's milliseconds in it.
    fn run(&mut self, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> f64 {
        // SAFETY: our own objects; the list is reset once its last run has finished.
        unsafe {
            self.list.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            record(&self.list);
            self.list.EndQuery(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            self.list.ResolveQueryData(&self.stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.stamps_out, 0);
            self.list.Close().expect("a closed list");
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().expect("a list"))]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent).expect("a signal");
            let event = CreateEventW(None, false, false, None).expect("an event");
            self.fence.SetEventOnCompletion(self.sent, event).expect("a wait");
            assert_eq!(WaitForSingleObject(event, 20_000).0, 0, "the card took over 20 s");
            let _ = windows::Win32::Foundation::CloseHandle(event);
            self.device.GetDeviceRemovedReason().expect("the device was removed");
            self.allocator.Reset().expect("a reset");
            self.list.Reset(&self.allocator, None).expect("a reset");
            let mut at = std::ptr::null_mut();
            self.stamps_out.Map(0, None, Some(&mut at)).expect("a map");
            let [from, to] = *at.cast::<[u64; 2]>();
            self.stamps_out.Unmap(0, None);
            (to - from) as f64 * 1000.0 / self.queue.GetTimestampFrequency().expect("a frequency") as f64
        }
    }

    fn copy(&mut self, texture: &ID3D12Resource, format: DXGI_FORMAT, at_rest: D3D12_RESOURCE_STATES, buffer: &ID3D12Resource, up: bool) {
        let place = |of: &ID3D12Resource, buffer: bool| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer, which the copy never releases.
            pResource: unsafe { std::mem::transmute_copy(of) },
            Type: if buffer { D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT } else { D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX },
            Anonymous: if buffer {
                D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: SIZE[0], Height: SIZE[1], Depth: 1, RowPitch: PITCH },
                    },
                }
            } else {
                D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 }
            },
        };
        let (there, back) = if up {
            (D3D12_RESOURCE_STATE_COPY_DEST, (place(texture, false), place(buffer, true)))
        } else {
            (D3D12_RESOURCE_STATE_COPY_SOURCE, (place(buffer, true), place(texture, false)))
        };
        // SAFETY: an open list; live resources; a footprint of the texture's size within the buffer.
        self.run(|list| unsafe {
            list.ResourceBarrier(&[transition(texture, at_rest, there)]);
            list.CopyTextureRegion(&back.0, 0, 0, 0, &back.1, None);
            list.ResourceBarrier(&[transition(texture, there, at_rest)]);
        });
    }

    /// A picture in the state a context reads it in.
    fn upload(&mut self, pixels: &[u32], format: DXGI_FORMAT) -> ID3D12Resource {
        let from = buffer(&self.device, D3D12_HEAP_TYPE_UPLOAD, BYTES as u64, D3D12_RESOURCE_STATE_GENERIC_READ);
        let texture = picture(&self.device, format, REST);
        // SAFETY: the buffer's own bytes, as many as a picture has.
        unsafe {
            let mut at = std::ptr::null_mut();
            from.Map(0, None, Some(&mut at)).expect("a map");
            assert_eq!(pixels.len() * 4, BYTES);
            std::ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), at.cast::<u8>(), BYTES);
            from.Unmap(0, None);
        }
        self.copy(&texture, format, REST, &from, true);
        texture
    }

    fn download(&mut self, texture: &ID3D12Resource, format: DXGI_FORMAT) -> Vec<u32> {
        let to = buffer(&self.device, D3D12_HEAP_TYPE_READBACK, BYTES as u64, D3D12_RESOURCE_STATE_COPY_DEST);
        self.copy(texture, format, WRITTEN, &to, false);
        let mut pixels = vec![0_u32; BYTES / 4];
        // SAFETY: the buffer's own bytes, as many as a picture has.
        unsafe {
            let mut at = std::ptr::null_mut();
            to.Map(0, None, Some(&mut at)).expect("a map");
            std::ptr::copy_nonoverlapping(at.cast::<u8>(), pixels.as_mut_ptr().cast::<u8>(), BYTES);
            to.Unmap(0, None);
        }
        pixels
    }
}

/// Smooth noise from 0 to 1, with detail at three sizes.
fn noise(x: f32, y: f32) -> f32 {
    let hash = |x: i32, y: i32| {
        let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
        h = (h ^ h >> 15).wrapping_mul(0x2C1B_3C6D);
        ((h ^ h >> 13) & 0xFFFF) as f32 / 65535.0
    };
    let at = |scale: f32| {
        let (x, y) = (x / scale, y / scale);
        let (i, j) = (x.floor(), y.floor());
        let ease = |t: f32| t * t * (3.0 - 2.0 * t);
        let (u, v) = (ease(x - i), ease(y - j));
        let (i, j) = (i as i32, j as i32);
        let row = |j| hash(i, j) * (1.0 - u) + hash(i + 1, j) * u;
        row(j) * (1.0 - v) + row(j + 1) * v
    };
    at(64.0) * 0.5 + at(19.0) * 0.3 + at(7.0) * 0.2
}

const DISC: f32 = 150.0;

/// The test scene at frame `t`: ground that moves to the left, and a disc in front of it that moves to the right and
/// down; `interface` draws a still bar over it.
fn scene(t: f32, interface: bool, pack: impl Fn(f32) -> u32) -> Vec<u32> {
    let (cx, cy) = (700.0 + 20.0 * t, 500.0 + 10.0 * t);
    let mut pixels = Vec::with_capacity(BYTES / 4);
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            let (fx, fy) = (x as f32, y as f32);
            let value = if interface && (100..140).contains(&y) && (100..500).contains(&x) && x / 10 % 2 == 0 {
                1.0
            } else if (fx - cx).hypot(fy - cy) < DISC {
                0.5 + 0.5 * noise(fx - cx + 5000.0, fy - cy + 5000.0)
            } else {
                0.6 * noise(fx + 12.0 * t, fy)
            };
            pixels.push(pack(value));
        }
    }
    pixels
}

fn rgba8(v: f32) -> u32 {
    let v = (v * 255.0 + 0.5) as u32;
    v | v << 8 | v << 16 | 0xFF00_0000
}

/// The mean difference of the first channels, of `1 << bits` steps, in parts of the whole range.
fn difference(a: &[u32], b: &[u32], bits: u32) -> f64 {
    let most = (1_u32 << bits) - 1;
    // (Away from the edges, where there is nothing to take what comes into the picture from.)
    let inside = |n: &usize| {
        let (x, y) = (*n as u32 % SIZE[0], *n as u32 / SIZE[0]);
        x > 60 && x < SIZE[0] - 60 && y > 30 && y < SIZE[1] - 30
    };
    let sum: u64 = (0..a.len()).filter(inside).map(|n| u64::from((a[n] & most).abs_diff(b[n] & most))).sum();
    sum as f64 / (0..a.len()).filter(inside).count() as f64 / f64::from(most)
}

/// The times of `count` pictures at even steps.
fn even(count: usize) -> Vec<f32> {
    (1..=count).map(|k| k as f32 / (count + 1) as f32).collect()
}

/// A picture at any moment between two frames, as adaptive generation asks for, is the scene at that moment; also
/// after a frame nothing was generated for.
#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH) and a hardware D3D12 adapter"]
fn a_picture_is_the_scene_at_the_moment_asked_for_on_hardware() {
    let host = crate::host::host().expect("a host device");
    let mut bench = Bench::new(&host.device);
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let options = Options { quality: false, flow_percent: 75 };
    let context = Context::on(&host.device, SIZE, format, false, options).expect("a context");
    let outputs: Vec<ID3D12Resource> = (0..2).map(|_| picture(&host.device, format, WRITTEN)).collect();
    let plan: [&[f32]; 5] = [&[], &[0.5], &[], &[0.2, 0.85], &[0.667]];
    for (t, times) in plan.into_iter().enumerate() {
        let shown = bench.upload(&scene(t as f32, false, rgba8), format);
        bench.run(|list| {
            let frame = Frame { picture: &shown, bare: None, stays: None, outputs: &outputs[..times.len()], times, reset: t == 0 };
            context.generate(list, &frame).expect("a generation");
        });
        for (output, time) in outputs.iter().zip(times) {
            let made = bench.download(output, format);
            let off = |at: f32| difference(&made, &scene(at, false, rgba8), 8);
            let moment = t as f32 - 1.0 + time;
            println!("result: frame {t} at {time}: off {:.4}, from the frame {:.4}", off(moment), off(t as f32));
            assert!(off(moment) < 0.01 && off(moment) < off(moment - 0.15) && off(moment) < off(moment + 0.15));
        }
    }
}

/// Both models at each flow scale: what they generate from a scene that moves lies between its frames, the third
/// picture on; and what it costs the card. About 200 MB of the card's memory, and ten seconds.
#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH) and a hardware D3D12 adapter"]
fn generated_pictures_show_the_scene_between_its_frames_on_hardware() {
    let host = crate::host::host().expect("a host device");
    let device = &host.device;
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
    // SAFETY: a plain query into a structure of its size.
    let half = unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS4, (&raw mut options).cast(), size_of_val(&options) as u32)
    }
    .is_ok_and(|()| options.Native16BitShaderOpsSupported.as_bool());
    println!("result: half precision by the device: {half}");
    let mut bench = Bench::new(device);
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let pixels: Vec<Vec<u32>> = (0..4).map(|t| scene(t as f32, false, rgba8)).collect();
    let frames: Vec<ID3D12Resource> = pixels.iter().map(|p| bench.upload(p, format)).collect();
    let outputs: Vec<ID3D12Resource> = (0..2).map(|_| picture(device, format, WRITTEN)).collect();
    let (middle, third) = (scene(2.5, false, rgba8), scene(2.0 + 1.0 / 3.0, false, rgba8));
    let still = difference(&pixels[2], &middle, 8).min(difference(&pixels[3], &middle, 8));
    for quality in [false, true] {
        for flow_percent in [100, 75, 50] {
            let options = Options { quality, flow_percent };
            let started = std::time::Instant::now();
            let context = Context::on(device, SIZE, format, false, options).expect("a context");
            let made_ms = started.elapsed().as_millis();
            let generate = |bench: &mut Bench, t: usize, count: usize, reset: bool| {
                bench.run(|list| {
                    let frame = Frame { picture: &frames[t], bare: None, stays: None, outputs: &outputs[..count], times: &even(count), reset };
                    context.generate(list, &frame).expect("a generation");
                })
            };
            for t in 0..4 {
                generate(&mut bench, t, 1, false);
                if t == 0 {
                    assert!(bench.download(&outputs[0], format) == pixels[0], "{options:?}: the first frame is the title's own");
                }
            }
            let off = difference(&bench.download(&outputs[0], format), &middle, 8);
            // (Many to a list, for a card that is kept busy and so at its clocks; the first lists bring it there.)
            let median = |bench: &mut Bench, count: usize| {
                const EACH: usize = 12;
                let mut ms: Vec<f64> = (0..40)
                    .map(|_| {
                        bench.run(|list| {
                            for t in 0..EACH {
                                let frame =
                                    Frame { picture: &frames[t % 4], bare: None, stays: None, outputs: &outputs[..count], times: &even(count), reset: false };
                                context.generate(list, &frame).expect("a generation");
                            }
                        }) / EACH as f64
                    })
                    .collect();
                ms.drain(..15);
                ms.sort_by(f64::total_cmp);
                ms[ms.len() / 2]
            };
            let (one, two) = (median(&mut bench, 1), median(&mut bench, 2));
            for t in 0..4 {
                generate(&mut bench, t, 2, t == 0);
            }
            let off_third = difference(&bench.download(&outputs[0], format), &third, 8);
            println!(
                "result: {} {flow_percent}%: {one:.2} ms at 2x, {:.2} ms a further picture, off {:.4} and {:.4} (a frame \
                 of the title's: {still:.4}), {:.1} MB, made in {made_ms} ms",
                options.model(), two - one, off, off_third, context.memory as f64 / 1048576.0
            );
            assert!(off < still / 3.0 && off_third < still / 3.0, "{options:?}: {off} and {off_third}, {still}");
        }
    }
}

/// The interface stays in its place and its full strength, over the scene that moves.
#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH) and a hardware D3D12 adapter"]
fn the_interface_does_not_move_with_the_scene_on_hardware() {
    let host = crate::host::host().expect("a host device");
    let mut bench = Bench::new(&host.device);
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let options = Options { quality: false, flow_percent: 50 };
    let context = Context::on(&host.device, SIZE, format, false, options).expect("a context");
    let output = [picture(&host.device, format, WRITTEN)];
    for t in 0..4 {
        let shown = bench.upload(&scene(t as f32, true, rgba8), format);
        let bare = bench.upload(&scene(t as f32, false, rgba8), format);
        bench.run(|list| {
            let frame = Frame { picture: &shown, bare: Some(&bare), stays: None, outputs: &output, times: &[0.5], reset: false };
            context.generate(list, &frame).expect("a generation");
        });
    }
    let made = bench.download(&output[0], format);
    for y in 100..140_usize {
        for x in (100..500_usize).filter(|x| x / 10 % 2 == 0) {
            let v = made[y * SIZE[0] as usize + x] & 0xFF;
            assert!(v >= 250, "the bar at {x}, {y} is {v}");
        }
    }
    let wanted = scene(2.5, false, rgba8);
    let between = |made: &[u32]| {
        (100..140_usize)
            .flat_map(|y| (100..500_usize).filter(|x| x / 10 % 2 == 1).map(move |x| y * SIZE[0] as usize + x))
            .map(|n| f64::from((made[n] & 0xFF).abs_diff(wanted[n] & 0xFF)))
            .sum::<f64>()
            / (40.0 * 200.0)
    };
    println!("result: between the bars off {:.2} of 255", between(&made));
    assert!(between(&made) < 8.0);

    // A frame whose picture without the interface is missing: the title's own, not the interface half there.
    let shown = bench.upload(&scene(4.0, true, rgba8), format);
    bench.run(|list| {
        context.generate(list, &Frame { picture: &shown, bare: None, stays: None, outputs: &output, times: &[0.5], reset: false }).expect("a generation");
    });
    assert!(bench.download(&output[0], format) == scene(4.0, true, rgba8));
}

/// Pictures that stay where they are for the next generation make the same ones as pictures that are copied for it:
/// over frames on end, after a cut, and after a frame that has none without the interface (of which the title's
/// picture stays), or where no frame has one.
#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH) and a hardware D3D12 adapter"]
fn a_picture_that_stays_is_as_good_as_its_copy_on_hardware() {
    let host = crate::host::host().expect("a host device");
    let mut bench = Bench::new(&host.device);
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let options = Options { quality: false, flow_percent: 50 };
    let make = || Context::on(&host.device, SIZE, format, false, options).expect("a context");
    let output = [picture(&host.device, format, WRITTEN)];
    let rest = D3D12_RESOURCE_STATE_COPY_DEST;
    let kept = || -> Vec<ID3D12Resource> { (0..2).map(|_| picture(&host.device, format, rest)).collect() };
    for bares in [true, false] {
        let (copying, staying) = (make(), make());
        // (Two of each in turn, as the last frame's is still read: the one before it is written over.)
        let (shown_kept, bare_kept) = (kept(), kept());
        for t in 0..8_usize {
            let (has_bare, reset) = (bares && t != 5, t == 3);
            let shown = bench.upload(&scene(t as f32, true, rgba8), format);
            let bare = bench.upload(&scene(t as f32, false, rgba8), format);
            let (shown_stays, bare_stays) = (&shown_kept[t % 2], &bare_kept[t % 2]);
            for (from, to) in [(&shown, shown_stays), (&bare, bare_stays)] {
                bench.run(|list| unsafe {
                    list.ResourceBarrier(&[transition(from, REST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                    list.CopyResource(to, from);
                    list.ResourceBarrier(&[transition(from, D3D12_RESOURCE_STATE_COPY_SOURCE, REST)]);
                });
            }
            let mut made = Vec::new();
            for (context, shown, bare, stays) in
                [(&copying, &shown, &bare, None), (&staying, shown_stays, bare_stays, Some(rest))]
            {
                assert_eq!(context.goes_on(has_bare), t != 0 && !(bares && matches!(t, 5 | 6)), "frame {t}");
                let ms = bench.run(|list| unsafe {
                    let ours = [transition(shown, rest, REST), transition(bare, rest, REST)];
                    let back = [transition(shown, REST, rest), transition(bare, REST, rest)];
                    if stays.is_some() {
                        list.ResourceBarrier(&ours);
                    }
                    let bare = has_bare.then_some(bare);
                    let frame = Frame { picture: shown, bare, stays, outputs: &output, times: &[0.4], reset };
                    context.generate(list, &frame).expect("a generation");
                    if stays.is_some() {
                        list.ResourceBarrier(&back);
                    }
                });
                println!("result: without the interface {bares}, frame {t}, stays {}: {ms:.2} ms", stays.is_some());
                made.push(bench.download(&output[0], format));
            }
            assert!(made[0] == made[1], "frame {t} differs, without the interface {bares}");
        }
        assert!(staying.previous.get().is_none(), "a texture for copies was made");
    }
}

/// HDR10 pictures go through `luma.hlsl`, and the same scene comes out between its frames.
#[test]
#[ignore = "requires Lossless.dll (LARP_LSFG_PATH) and a hardware D3D12 adapter"]
fn hdr_pictures_are_generated_on_hardware() {
    let host = crate::host::host().expect("a host device");
    let mut bench = Bench::new(&host.device);
    let format = DXGI_FORMAT_R10G10B10A2_UNORM;
    // The scene's values as PQ of up to about 1000 nits.
    let pq = |v: f32| {
        let v = (0.25 + v * 0.5).mul_add(1023.0, 0.5) as u32;
        v | v << 10 | v << 20 | 3 << 30
    };
    let options = Options { quality: false, flow_percent: 75 };
    let context = Context::on(&host.device, SIZE, format, true, options).expect("a context");
    let output = [picture(&host.device, format, WRITTEN)];
    for t in 0..4 {
        let shown = bench.upload(&scene(t as f32, false, pq), format);
        bench.run(|list| {
            let frame = Frame { picture: &shown, bare: None, stays: None, outputs: &output, times: &[0.5], reset: false };
            context.generate(list, &frame).expect("a generation");
        });
    }
    let wanted = scene(2.5, false, pq);
    let still = difference(&scene(3.0, false, pq), &wanted, 10);
    let off = difference(&bench.download(&output[0], format), &wanted, 10);
    println!("result: hdr off {off:.4} (a frame of the title's: {still:.4})");
    assert!(off < still / 3.0, "{off} of {still}");
}
