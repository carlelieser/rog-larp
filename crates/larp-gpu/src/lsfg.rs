//! Frame generation by LSFG, the frame generation of Lossless Scaling, as one of [`crate::dlssfg`]'s generators: one
//! to five frames to each of the title's (2x to 6x), on any card.
//!
//! It needs the title's pictures alone, no depth, motion vectors or camera, so it also runs without an upscaler of
//! the layer's. It finds the motion in the pictures themselves, with the programs of the LSFG 3.1 model out of the
//! user's own `Lossless.dll` ([`dll`]), which larp neither carries nor runs: the file is read for its compute
//! shaders, and the passes around them are larp's ([`graph`]).
//!
//! The model comes in two sizes, one for quality and one for speed, and finds the motion at a part of the picture's
//! size, the flow scale; both are the user's to choose while the title runs ([`ask_quality`], [`ask_flow`]), and a
//! change makes a new [`Context`].
//!
//! The interface: where the title's picture without it is there ([`crate::hudless`]), the frames are generated from
//! that, and the interface is put back over them, unmoved ([`crate::mvfg::interface`]).
//!
//! The first frame after a context is made, after a reset (a cut to another view) or where the picture without the
//! interface starts or stops being there has no frame before: the
//! title's own picture is shown in the place of the generated ones, and its features are taken for those of the
//! frames before it, so that the model finds no change where it knows none.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::transition;
use crate::mvfg::{read_format, texture_desc, write_format};

mod dll;
mod graph;

use dll::{Programs, SHADERS, Shader};
use graph::{Graph, KEPT, LEVELS, Pixel, Read, Stage, Write};

/// The most frames generated to one of the title's.
pub(crate) const MOST: u32 = 5;

/// The larger model, and the flow's size in percent of the picture's, unless asked otherwise.
const DEFAULT_QUALITY: bool = false;
const DEFAULT_FLOW: u32 = 75;
/// The pictures a second adaptive generation makes up to, unless asked otherwise; and the rates taken.
const DEFAULT_TARGET: u32 = 30;
const TARGETS: std::ops::RangeInclusive<u32> = 20..=240;
/// The flow's sizes taken, in percent.
const FLOWS: std::ops::RangeInclusive<u32> = 25..=100;

static QUALITY: AtomicBool = AtomicBool::new(DEFAULT_QUALITY);
static FLOW: AtomicU32 = AtomicU32::new(DEFAULT_FLOW);
static TARGET: AtomicU32 = AtomicU32::new(DEFAULT_TARGET);

/// Asks for the larger model or the faster one (`None`: the default), from any thread at any time; taken at the
/// title's next present, as [`ask_flow`]'s.
pub fn ask_quality(quality: Option<bool>) {
    QUALITY.store(quality.unwrap_or(DEFAULT_QUALITY), Relaxed);
}

/// Asks for the size the motion is found at, in percent of the picture's (`None`: the default).
pub fn ask_flow(percent: Option<u32>) {
    FLOW.store(percent.map_or(DEFAULT_FLOW, |p| p.clamp(*FLOWS.start(), *FLOWS.end())), Relaxed);
}

/// Asks for the pictures a second adaptive generation makes up to (`None`: the default), as [`ask_flow`].
pub fn ask_target(rate: Option<u32>) {
    TARGET.store(rate.map_or(DEFAULT_TARGET, |r| r.clamp(*TARGETS.start(), *TARGETS.end())), Relaxed);
}

/// The pictures a second asked for with [`ask_target`].
pub(crate) fn target() -> u32 {
    TARGET.load(Relaxed)
}

/// What a context is made for, besides its pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub quality: bool,
    pub flow_percent: u32,
}

impl Options {
    /// What is asked for now.
    pub(crate) fn asked() -> Options {
        Options { quality: QUALITY.load(Relaxed), flow_percent: FLOW.load(Relaxed) }
    }

    pub(crate) fn model(self) -> &'static str {
        if self.quality { "quality" } else { "performance" }
    }
}

/// The programs of both models, out of the user's file.
static PROGRAMS: OnceLock<Result<[Programs; 2], String>> = OnceLock::new();

fn programs() -> Result<&'static [Programs; 2], String> {
    PROGRAMS
        .get_or_init(|| {
            let path = dll::find()?;
            let programs = dll::read(&path)?;
            tracing::info!("LSFG frame generation: its shaders read from {}", path.display());
            Ok(programs)
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The most frames it generates to one of the title's, or why it is not there. The first call reads the file.
pub(crate) fn available() -> Result<u32, String> {
    programs().map(|_| MOST)
}

/// How the pictures' values stand for light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Sdr,
    /// HDR10: PQ of BT.2020.
    Pq,
    /// Light itself, 1 at 80 nits.
    Linear,
}

impl Encoding {
    fn of(format: DXGI_FORMAT, hdr10: bool) -> Encoding {
        match read_format(format) {
            DXGI_FORMAT_R16G16B16A16_FLOAT => Encoding::Linear,
            DXGI_FORMAT_R10G10B10A2_UNORM if hdr10 => Encoding::Pq,
            _ => Encoding::Sdr,
        }
    }
}

/// The programs' constants (their `cbuffer`, register b0).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    input_offset: [u32; 2],
    /// 1 for the first pass of a chain of motions, which has no coarser level's to go on from; and the blending's.
    first: u32,
    first_blend: u32,
    /// [`Encoding`], for `luma.hlsl`; the model's own programs are given SDR.
    encoding: u32,
    hdr: u32,
    /// The picture's size by the flow's.
    inverse_flow: f32,
    /// Where between the two frames the generated one lies, from 0 to 1.
    time: f32,
    interface_threshold: f32,
    pad: [u32; 3],
}
const CONSTANTS: u32 = 12;
const _: () = assert!(size_of::<Constants>() == CONSTANTS as usize * 4);
const _: () = assert!(std::mem::offset_of!(Constants, inverse_flow) == 24);

/// The descriptors of one pass: its textures, then its storage textures.
const SRVS: u32 = 12;
const UAVS: u32 = 7;
const TABLE: u32 = SRVS + UAVS;

/// The frames whose tables with the title's pictures are kept apart: each lasts until its list has run.
const FRAMES: u32 = 16;
/// Those tables of one frame: the luma's, and one a generated picture.
const FRAME_TABLES: u32 = 1 + MOST;

/// What is read past the edge of a texture through the programs' first sampler; the second goes on with the edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outside {
    Zero,
    One,
}

impl Outside {
    fn of(shader: Shader) -> Outside {
        match shader {
            Shader::Change(0) | Shader::Motion(0) | Shader::Second(0) | Shader::Blend(0) => Outside::One,
            _ => Outside::Zero,
        }
    }
}

/// The root signatures, by [`Outside`], made once for the run.
struct Roots([ID3D12RootSignature; 2]);

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Roots {}
// SAFETY: as above.
unsafe impl Sync for Roots {}

fn roots(device: &ID3D12Device) -> Result<&'static Roots, String> {
    static ROOTS: OnceLock<Result<Roots, String>> = OnceLock::new();
    ROOTS
        .get_or_init(|| Ok(Roots([root(device, Outside::Zero)?, root(device, Outside::One)?])))
        .as_ref()
        .map_err(Clone::clone)
}

fn root(device: &ID3D12Device, outside: Outside) -> Result<ID3D12RootSignature, String> {
    let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: at,
    };
    let ranges =
        [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, UAVS, SRVS)];
    let params = [
        crate::host::root_param_constants(0, CONSTANTS),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let sampler = |register, address| D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: address,
        AddressV: address,
        AddressW: address,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: match outside {
            Outside::Zero => D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
            Outside::One => D3D12_STATIC_BORDER_COLOR_OPAQUE_WHITE,
        },
        MaxLOD: f32::MAX,
        ShaderRegister: register,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        ..Default::default()
    };
    let samplers = [sampler(0, D3D12_TEXTURE_ADDRESS_MODE_BORDER), sampler(1, D3D12_TEXTURE_ADDRESS_MODE_CLAMP)];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: samplers.len() as u32,
        pStaticSamplers: samplers.as_ptr(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let failed = |e: windows::core::Error| format!("its root signature ({e})");
    // SAFETY: the description points at the live parameters, ranges and samplers; the blob's bytes are used before
    // it is dropped.
    unsafe {
        let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).map_err(failed)?;
        let blob = blob.ok_or("its root signature (no blob)")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(failed)
    }
}

fn pipeline(device: &ID3D12Device, root: &ID3D12RootSignature, code: &[u8]) -> windows::core::Result<ID3D12PipelineState> {
    // SAFETY: the description points at the live code and root signature through the call.
    unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    }
}

/// One model's pipelines, by [`Shader::index`].
struct Pipelines(Vec<ID3D12PipelineState>);

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pipelines {}
// SAFETY: as above.
unsafe impl Sync for Pipelines {}

/// The pipelines of a model, made once for the run, on a few threads: the caller is the thread that presents.
fn pipelines(device: &ID3D12Device, quality: bool) -> Result<&'static Pipelines, String> {
    static MADE: [OnceLock<Result<Pipelines, String>>; 2] = [const { OnceLock::new() }; 2];
    const THREADS: usize = 4;
    MADE[usize::from(quality)]
        .get_or_init(|| {
            let started = std::time::Instant::now();
            let (roots, programs) = (roots(device)?, &programs()?[usize::from(quality)]);
            let make = |shader: Shader| {
                let root = &roots.0[Outside::of(shader) as usize];
                pipeline(device, root, &programs[shader.index()]).map_err(|e| format!("its pipeline {shader:?} ({e})"))
            };
            let made: Vec<Vec<(usize, Result<ID3D12PipelineState, String>)>> = std::thread::scope(|scope| {
                let threads: Vec<_> = (0..THREADS)
                    .map(|n| {
                        scope.spawn(move || {
                            Shader::ALL.into_iter().skip(n).step_by(THREADS).map(|s| (s.index(), make(s))).collect()
                        })
                    })
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap_or_default()).collect()
            });
            let mut made: Vec<_> = made.into_iter().flatten().collect();
            made.sort_by_key(|&(index, _)| index);
            if made.len() != SHADERS {
                return Err("its pipelines (a thread that made them failed)".to_owned());
            }
            let made = made.into_iter().map(|(_, pipeline)| pipeline).collect::<Result<Vec<_>, _>>()?;
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "LSFG frame generation: the {} model's {SHADERS} pipelines made",
                Options { quality, flow_percent: 0 }.model()
            );
            Ok(Pipelines(made))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// `luma.hlsl`'s pipeline, for HDR pictures, made once for the run.
fn hdr_luma(device: &ID3D12Device) -> Result<&'static ID3D12PipelineState, String> {
    static MADE: OnceLock<Result<Pipelines, String>> = OnceLock::new();
    MADE.get_or_init(|| {
        let code = crate::host::compile(include_str!("lsfg/luma.hlsl"), windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("its luma of HDR pictures did not compile ({e})"))?;
        let root = &roots(device)?.0[Outside::Zero as usize];
        let made = pipeline(device, root, &code).map_err(|e| format!("its luma of HDR pictures ({e})"))?;
        Ok(Pipelines(vec![made]))
    })
    .as_ref()
    .map(|made| &made.0[0])
    .map_err(Clone::clone)
}

/// The state the model's textures and the picture before are in but for the stage that writes them.
const REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

fn pixel_format(pixel: Pixel) -> DXGI_FORMAT {
    match pixel {
        Pixel::Luma => DXGI_FORMAT_R8_UNORM,
        Pixel::Features => DXGI_FORMAT_R8G8B8A8_UNORM,
        Pixel::Motion => DXGI_FORMAT_R16G16B16A16_FLOAT,
    }
}

/// One texture of the model, and the format it is read and written through.
struct Held {
    texture: ID3D12Resource,
    format: DXGI_FORMAT,
}

/// Textures of `descs` in one heap of their own, in the state of rest; and the heap's size.
fn placed(device: &ID3D12Device, descs: &[D3D12_RESOURCE_DESC]) -> Result<(Vec<ID3D12Resource>, u64), String> {
    let mut end = 0_u64;
    let mut places = Vec::with_capacity(descs.len());
    for desc in descs {
        // (Small textures at 4 KB, where the device takes them so.)
        let sized = |alignment: u32| {
            let desc = D3D12_RESOURCE_DESC { Alignment: u64::from(alignment), ..*desc };
            // SAFETY: a plain query of a live device.
            let info = unsafe { device.GetResourceAllocationInfo(0, &[desc]) };
            (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((desc, info))
        };
        let (desc, info) = sized(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT)
            .filter(|(_, info)| info.Alignment == u64::from(D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT))
            .or_else(|| sized(0))
            .ok_or("the device takes no such textures")?;
        let at = end.next_multiple_of(info.Alignment);
        places.push((desc, at));
        end = at + info.SizeInBytes;
    }
    let bytes = end.next_multiple_of(u64::from(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT));
    let heap_desc = D3D12_HEAP_DESC {
        SizeInBytes: bytes,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: u64::from(D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT),
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation of a heap.
    unsafe { device.CreateHeap(&heap_desc, &mut heap) }.map_err(|e| format!("its memory ({} MB: {e})", bytes >> 20))?;
    let heap = heap.ok_or("its memory")?;
    crate::hostmem::heap(crate::hostmem::Pool::FrameGen, &heap);
    crate::residency::set_heap(device, &heap, crate::residency::Priority::Critical);
    let textures = places
        .iter()
        .map(|(desc, at)| {
            let mut made: Option<ID3D12Resource> = None;
            // SAFETY: a place in the heap that no other texture has, of the size the device named for the texture;
            // the texture holds the heap.
            unsafe { device.CreatePlacedResource(&heap, *at, desc, REST, None, &mut made) }
                .map_err(|e| format!("its textures ({e})"))?;
            made.ok_or_else(|| "its textures".to_owned())
        })
        .collect::<Result<_, String>>()?;
    Ok((textures, bytes))
}

/// The descriptors of a context, in a heap of its own.
struct Tables {
    device: ID3D12Device,
    heap: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: usize,
}

impl Tables {
    fn new(device: &ID3D12Device, tables: u32) -> Result<Tables, String> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain creation of a heap, and queries of it and the device.
        unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: tables * TABLE,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(|e| format!("its descriptors ({e})"))?;
            Ok(Tables {
                cpu: heap.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: heap.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind) as usize,
                heap,
                device: device.clone(),
            })
        }
    }

    fn handle(&self, table: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + (table * TABLE) as u64 * self.step as u64 }
    }

    /// Writes a table whole: `reads` from t0 and `writes` from u0, each with its format, and nothing in the rest.
    /// No list that names the table may be on its way to the card or on it.
    fn write(&self, table: u32, reads: &[Option<(&ID3D12Resource, DXGI_FORMAT)>], writes: &[(&ID3D12Resource, DXGI_FORMAT)]) {
        let at = |n: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((table * TABLE) as usize + n) * self.step };
        let nothing = DXGI_FORMAT_R16G16B16A16_FLOAT;
        for n in 0..SRVS as usize {
            let read = reads.get(n).copied().flatten();
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: read.map_or(nothing, |(_, format)| format),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            // SAFETY: a live resource or none, and a slot of our heap.
            unsafe { self.device.CreateShaderResourceView(read.map(|(texture, _)| texture), Some(&desc), at(n)) };
        }
        for n in 0..UAVS as usize {
            let write = writes.get(n).copied();
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: write.map_or(nothing, |(_, format)| format),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            // SAFETY: as above.
            unsafe {
                self.device.CreateUnorderedAccessView(
                    write.map(|(texture, _)| texture),
                    None::<&ID3D12Resource>,
                    Some(&desc),
                    at(SRVS as usize + n),
                );
            }
        }
    }
}

/// What one generation is given.
pub(crate) struct Frame<'a> {
    /// The title's picture, and the same without its interface where there is one, both in the state of a shader's
    /// read outside the pixel stage; and the generated ones' textures, in that of unordered access. Each is left as
    /// it was.
    pub picture: &'a ID3D12Resource,
    pub bare: Option<&'a ID3D12Resource>,
    /// Nothing writes what is generated from (`bare`, or `picture` where there is none) until the generation after
    /// this one has been sent to the card, and it rests in this state between the two: the next generation reads it
    /// once more as the frame before's, and no copy is taken.
    pub stays: Option<D3D12_RESOURCE_STATES>,
    pub outputs: &'a [ID3D12Resource],
    /// Where each of the generated ones lies between the frame before (0) and this one (1).
    pub times: &'a [f32],
    /// There is nothing to generate from before this frame.
    pub reset: bool,
}

/// What was generated from last.
struct History {
    /// The frames given so far: [`Context::phase`] goes by it.
    frames: u64,
    /// There is a frame before.
    valid: bool,
    /// That frame's picture was the one without the interface.
    bare: bool,
    /// By frame, the pictures that stayed ([`Frame::stays`]) and their states of rest; none for a frame whose
    /// picture was copied to [`Context::previous`]. Held for as many frames as may be on their way through the card.
    stayed: [Option<(ID3D12Resource, D3D12_RESOURCE_STATES)>; FRAMES as usize],
}

/// A frame generation context: for pictures of one size and format.
pub(crate) struct Context {
    size: [u32; 2],
    format: DXGI_FORMAT,
    encoding: Encoding,
    pub(crate) options: Options,
    graph: Graph,
    roots: &'static Roots,
    pipelines: &'static Pipelines,
    luma: &'static ID3D12PipelineState,
    /// By [`Graph::slots`].
    slots: Vec<Held>,
    /// By [`Context::feature`].
    features: Vec<Held>,
    /// A copy of the frame before's picture, made with the first that did not stay.
    previous: OnceLock<ID3D12Resource>,
    device: ID3D12Device,
    tables: Tables,
    history: Mutex<History>,
    /// The card memory it took, in bytes.
    pub(crate) memory: u64,
}

// SAFETY: D3D12 objects are free-threaded; the history is behind its lock.
unsafe impl Send for Context {}
// SAFETY: as above.
unsafe impl Sync for Context {}

impl Context {
    /// A context for pictures of `size` and `format`.
    pub(crate) fn make(size: [u32; 2], format: DXGI_FORMAT, options: Options) -> Result<Context, String> {
        let host = crate::host::host().ok_or("no host device")?;
        Context::on(&host.device, size, format, crate::hdr::hdr_active(), options)
    }

    fn on(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT, hdr10: bool, options: Options) -> Result<Context, String> {
        let pipelines = pipelines(device, options.quality)?;
        let encoding = Encoding::of(format, hdr10);
        let luma = match encoding {
            Encoding::Sdr => &pipelines.0[Shader::Luma.index()],
            Encoding::Pq | Encoding::Linear => hdr_luma(device)?,
        };
        let graph = Graph::new(size, options.flow_percent, options.quality);
        let writable = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let mut descs: Vec<_> =
            graph.slots.iter().map(|slot| texture_desc(slot.size, pixel_format(slot.pixel), writable)).collect();
        for size in graph.features {
            descs.extend(std::iter::repeat_n(texture_desc(size, pixel_format(Pixel::Features), writable), graph.parts * KEPT));
        }
        let (textures, memory) = placed(device, &descs)?;
        let mut held = textures.into_iter().zip(&descs).map(|(texture, desc)| Held { texture, format: desc.Format });
        let slots: Vec<Held> = held.by_ref().take(graph.slots.len()).collect();
        let features: Vec<Held> = held.collect();
        let passes = graph.passes.len() as u32;
        let context = Context {
            size,
            format,
            encoding,
            options,
            roots: roots(device)?,
            pipelines,
            luma,
            slots,
            features,
            previous: OnceLock::new(),
            device: device.clone(),
            tables: Tables::new(device, passes * KEPT as u32 + FRAMES * FRAME_TABLES)?,
            history: Mutex::new(History { frames: 0, valid: false, bare: false, stayed: [const { None }; FRAMES as usize] }),
            memory,
            graph,
        };
        // The passes between the model's own textures: one table a phase, written once.
        for phase in 0..KEPT {
            for pass in 0..context.graph.passes.len() {
                if !context.of_pictures(pass) {
                    context.write_table(context.table(pass, phase), pass, phase, &[], None);
                }
            }
        }
        Ok(context)
    }

    /// The pass reads or writes a picture of the title's, or the generated one: its table is written each frame.
    fn of_pictures(&self, pass: usize) -> bool {
        matches!(self.graph.passes[pass].shader, Shader::Luma | Shader::Picture)
    }

    /// The table of `pass` in the frames of `phase`.
    fn table(&self, pass: usize, phase: usize) -> u32 {
        (phase * self.graph.passes.len() + pass) as u32
    }

    /// The table of a pass of the title's pictures, of frame `frame`: the luma's first, then the generated ones'.
    fn frame_table(&self, frame: u64, which: u32) -> u32 {
        let before = (self.graph.passes.len() * KEPT) as u32;
        before + (frame % u64::from(FRAMES)) as u32 * FRAME_TABLES + which
    }

    /// The texture of a part of a level's features of `age` frames ago, in the frames of `phase`.
    fn feature(&self, level: usize, part: usize, age: usize, phase: usize) -> &Held {
        &self.features[(level * self.graph.parts + part) * KEPT + (phase + KEPT - age) % KEPT]
    }

    fn slot(&self, texture: usize) -> &Held {
        &self.slots[self.graph.slot_of[texture]]
    }

    /// Writes the table of `pass`; `pictures` are the title's by age, `output` the generated one.
    fn write_table(&self, table: u32, pass: usize, phase: usize, pictures: &[&ID3D12Resource], output: Option<&ID3D12Resource>) {
        let pass = &self.graph.passes[pass];
        let view = |held: &'_ Held| (held.texture.clone(), held.format);
        let reads: Vec<Option<(ID3D12Resource, DXGI_FORMAT)>> = pass
            .reads
            .iter()
            .map(|read| match *read {
                Read::Texture(t) => Some(view(self.slot(t))),
                Read::Features { level, part, age } => Some(view(self.feature(level, part, age, phase))),
                Read::Picture { age } => pictures.get(age).map(|&p| (p.clone(), read_format(self.format))),
                Read::Nothing => None,
            })
            .collect();
        let writes: Vec<(ID3D12Resource, DXGI_FORMAT)> = pass
            .writes
            .iter()
            .filter_map(|write| match *write {
                Write::Texture(t) => Some(view(self.slot(t))),
                Write::Features { level, part } => Some(view(self.feature(level, part, 0, phase))),
                Write::Generated => output.map(|o| (o.clone(), write_format(self.format))),
            })
            .collect();
        let reads: Vec<_> = reads.iter().map(|read| read.as_ref().map(|(t, f)| (t, *f))).collect();
        let writes: Vec<_> = writes.iter().map(|(t, f)| (t, *f)).collect();
        self.tables.write(table, &reads, &writes);
    }

    /// The model's textures that `stage` writes, in the frames of `phase`.
    fn written<'a>(&'a self, stage: &'a Stage, phase: usize) -> impl Iterator<Item = &'a ID3D12Resource> {
        stage.iter().flat_map(|&pass| &self.graph.passes[pass].writes).filter_map(move |write| match *write {
            Write::Texture(t) => Some(&self.slot(t).texture),
            Write::Features { level, part } => Some(&self.feature(level, part, 0, phase).texture),
            Write::Generated => None,
        })
    }

    /// Records `stages` on `list`: a stage's passes side by side, and one batch of barriers between two stages.
    /// `frame_table` names the table of the pass of the pictures.
    fn record(&self, list: &ID3D12GraphicsCommandList, stages: &[Stage], phase: usize, frame_table: u32, time: f32) {
        let mut barriers: Vec<D3D12_RESOURCE_BARRIER> = Vec::new();
        for (n, stage) in stages.iter().enumerate() {
            barriers.extend(self.written(stage, phase).map(|t| transition(t, REST, WRITTEN)));
            // SAFETY: an open list; barriers of live textures of ours, each from the state it is in.
            if !barriers.is_empty() {
                unsafe { list.ResourceBarrier(&barriers) };
            }
            for &index in stage {
                let pass = &self.graph.passes[index];
                let own_luma = pass.shader == Shader::Luma && self.encoding != Encoding::Sdr;
                let pipeline = if own_luma { self.luma } else { &self.pipelines.0[pass.shader.index()] };
                let blend = matches!(pass.shader, Shader::Blend(_));
                let constants = Constants {
                    first: u32::from(pass.first && !blend),
                    first_blend: u32::from(pass.first && blend),
                    encoding: if own_luma { self.encoding as u32 } else { 0 },
                    inverse_flow: 100.0 / self.options.flow_percent as f32,
                    time,
                    interface_threshold: 0.5,
                    ..Default::default()
                };
                let table = if self.of_pictures(index) { frame_table } else { self.table(index, phase) };
                // SAFETY: an open list with our descriptor heap set; root signature, pipeline, tables and textures
                // live until the list has run (the caller keeps the context until then).
                unsafe {
                    list.SetComputeRootSignature(&self.roots.0[Outside::of(pass.shader) as usize]);
                    list.SetPipelineState(pipeline);
                    list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const constants).cast(), 0);
                    list.SetComputeRootDescriptorTable(1, self.tables.handle(table));
                    list.Dispatch(pass.groups[0], pass.groups[1], 1);
                }
            }
            barriers.clear();
            barriers.extend(self.written(stage, phase).map(|t| transition(t, WRITTEN, REST)));
            if n + 1 == stages.len() && !barriers.is_empty() {
                // SAFETY: as above.
                unsafe { list.ResourceBarrier(&barriers) };
            }
        }
    }

    /// The texture the pictures that do not stay are copied to, in the state of rest.
    fn own_previous(&self) -> Result<&ID3D12Resource, String> {
        if let Some(previous) = self.previous.get() {
            return Ok(previous);
        }
        let (mut made, _) = placed(&self.device, &[texture_desc(self.size, self.format, D3D12_RESOURCE_FLAG_NONE)])?;
        let made = made.pop().ok_or("its textures")?;
        Ok(self.previous.get_or_init(|| made))
    }

    /// A frame with (`bare`) or without a picture free of the interface goes on from the one before: its
    /// [`Frame::picture`] is only read by shaders, and not copied as for a frame with none before it.
    pub(crate) fn goes_on(&self, bare: bool) -> bool {
        let history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        history.valid && history.bare == bare
    }

    /// Records on `list` the generation of `f.outputs` at `f.times` between the frame before and `f`'s (of none:
    /// `f`'s frame is only taken in, for the next); Err: what failed, with nothing recorded.
    pub(crate) fn generate(&self, list: &ID3D12GraphicsCommandList, f: &Frame) -> Result<(), String> {
        let source = f.bare.unwrap_or(f.picture);
        for texture in [f.picture, source].into_iter().chain(f.outputs) {
            // SAFETY: a live resource.
            let desc = unsafe { texture.GetDesc() };
            if (desc.Width, desc.Height) != (u64::from(self.size[0]), self.size[1]) || read_format(desc.Format) != read_format(self.format) {
                return Err(format!(
                    "a picture ({}x{} format {}) does not fit the context ({}x{} format {})",
                    desc.Width, desc.Height, desc.Format.0, self.size[0], self.size[1], self.format.0
                ));
            }
        }
        let outputs = &f.outputs[..f.outputs.len().min(f.times.len()).min(MOST as usize)];
        let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
        let History { frames, valid, bare, .. } = *history;
        let place = |frame: u64| (frame % u64::from(FRAMES)) as usize;
        let phase = (frames % KEPT as u64) as usize;
        // (Between a picture with the interface and one without, the interface would come out half there.)
        let start = !valid || f.reset || bare != f.bare.is_some();
        let stays = f.stays.map(|rest| (source, rest));
        let own = if stays.is_none() { Some(self.own_previous()?) } else { self.previous.get() };
        let before = if start { None } else { history.stayed[place(frames.wrapping_sub(1))].clone() };
        // (Of a start the one before is not read.)
        let pictures = [source, before.as_ref().map(|(t, _)| t).or(own).unwrap_or(source)];
        let pass_of = |shader: Shader| self.graph.passes.iter().position(|p| p.shader == shader);
        let (Some(luma), Some(picture)) = (pass_of(Shader::Luma), pass_of(Shader::Picture)) else {
            return Err("no passes".to_owned());
        };
        let shared_table = self.frame_table(frames, 0);
        self.write_table(shared_table, luma, phase, &pictures, None);
        if !start {
            for (k, output) in outputs.iter().enumerate() {
                self.write_table(self.frame_table(frames, 1 + k as u32), picture, phase, &pictures, Some(output));
            }
        }
        // SAFETY: an open list and our heap, which lives until the list has run.
        unsafe { list.SetDescriptorHeaps(&[Some(self.tables.heap.clone())]) };
        if let Some((before, rest)) = &before {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                let of = if bare { "picture without its interface" } else { "picture" };
                tracing::info!("LSFG frame generation: the last frame's {of} is read where it was kept, not copied (said once)");
            }
            // SAFETY: an open list; a live texture in the state it rests in.
            unsafe { list.ResourceBarrier(&[transition(before, *rest, REST)]) };
        }
        self.record(list, &self.graph.shared, phase, shared_table, 0.0);
        if start {
            self.record_start(list, phase, f.picture, outputs);
        } else {
            for (k, &time) in f.times.iter().enumerate().take(outputs.len()) {
                self.record(list, &self.graph.generated, phase, self.frame_table(frames, 1 + k as u32), time);
            }
            if let Some(bare) = f.bare
                && !outputs.is_empty()
                && let Err(why) = crate::mvfg::interface(list, f.picture, bare, outputs, self.size, self.format)
            {
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    tracing::warn!("LSFG frame generation: the interface not put back ({why}) (said once)");
                }
            }
        }
        if let Some((before, rest)) = &before {
            // SAFETY: as above, put back.
            unsafe { list.ResourceBarrier(&[transition(before, REST, *rest)]) };
        }
        // This frame's picture becomes the one before.
        if let (None, Some(own)) = (stays, own) {
            copies(list, &[(source, REST, own, REST)]);
        }
        history.stayed[place(frames)] = stays.map(|(source, rest)| (source.clone(), rest));
        (history.frames, history.valid, history.bare) = (frames + 1, true, f.bare.is_some());
        Ok(())
    }

    /// For a frame with none before it: its features for those of the two frames before, and its picture, as the
    /// title shows it, for the generated ones.
    fn record_start(&self, list: &ID3D12GraphicsCommandList, phase: usize, shown: &ID3D12Resource, outputs: &[ID3D12Resource]) {
        for age in 1..KEPT {
            let earlier: Vec<_> = (0..LEVELS)
                .flat_map(|level| (0..self.graph.parts).map(move |part| (level, part)))
                .map(|(level, part)| {
                    let (from, to) = (self.feature(level, part, 0, phase), self.feature(level, part, age, phase));
                    (&from.texture, REST, &to.texture, REST)
                })
                .collect();
            copies(list, &earlier);
        }
        for output in outputs {
            copies(list, &[(shown, REST, output, WRITTEN)]);
        }
    }
}

/// Copies whole textures, each from the first to the second, both left in the state given with them. No texture is
/// in two of the copies.
fn copies(
    list: &ID3D12GraphicsCommandList,
    of: &[(&ID3D12Resource, D3D12_RESOURCE_STATES, &ID3D12Resource, D3D12_RESOURCE_STATES)],
) {
    let (from, to) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
    let there: Vec<_> = of.iter().flat_map(|&(a, at, b, bt)| [transition(a, at, from), transition(b, bt, to)]).collect();
    let back: Vec<_> = of.iter().flat_map(|&(a, at, b, bt)| [transition(a, from, at), transition(b, to, bt)]).collect();
    // SAFETY: an open list; live textures of one size and format in the states given, which live until it has run.
    unsafe {
        list.ResourceBarrier(&there);
        for &(a, _, b, _) in of {
            list.CopyResource(b, a);
        }
        list.ResourceBarrier(&back);
    }
}

#[cfg(test)]
mod tests;
