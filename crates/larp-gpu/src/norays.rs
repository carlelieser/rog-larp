//! The title without ray tracing: the settings' `ray_tracing = off`, chosen
//! at the start.
//!
//! The title has no such mode: its indirect light and its reflections come
//! from rays. Making every ray miss is not one either: a miss is the open
//! sky, so rooms are flooded with it. Here the rays go, and with them what
//! only serves them, and the light they were traced for is worked out from
//! the picture instead:
//!
//! - no structure is built ([`crate::rt`]: builds, rehydrates and copies
//!   record nothing; a program that still asks for one is given the empty
//!   one);
//! - the two light caches of the world (`CS_Primary_*`,
//!   `CS_IrradianceCache_*`) are asked for no probe: what asks for them,
//!   traces them and lights them is not run ([`Role::Skip`]). Their
//!   bookkeeping runs and finds nothing to do, so the counts later indirect
//!   dispatches read stay true. (That their asks can be left out is from
//!   larpcity/larp#4576.)
//! - the probes of the screen (`CS_ScreenProbes_*`, `CS_FinalGather_*`) are
//!   not run at all. What reads their counts is of the same names, and
//!   `CS_RaytracingResolve_*`, which works out the material at rays' hits:
//!   without hits there is nothing for it;
//! - in place of the pass that ends that chain
//!   (`CS_ScreenProbes_TemporalResolve_*`) the light is written from an
//!   estimate ([`Role::Resolve`]);
//! - the reflections' rays are traced in the empty structure, so that the
//!   lists of rays that found nothing are the title's, and in place of the
//!   sky's light they get the estimate along the reflected direction
//!   ([`Role::Miss`]). What the screen's own march found is untouched;
//! - the reflections of see-through surfaces the title traces no ray for
//!   take the light of the caches' probes, and the sky's where there is none
//!   (`CS_DeferredFallbacksAlpha_SkyProbe_*`). Here there never is one, so a
//!   bin bag in the shade mirrored the sky: they get the estimate after it
//!   ([`Role::Sky`]);
//! - the pixel programs of see-through surfaces look the light around them up
//!   in the world's cache themselves, and here every look-up found nothing:
//!   in the shade they were black (the screen of the phone). They are lent a
//!   cache of one probe, the estimate's mean light ([`Reader`], [`lent`]).
//!   The title's own cache stays as it is.
//!
//! The estimate is from Victory's GTX 1660 fork (`ambient.rs`, GPL-3.0-or-
//! later) as larpcity/larp#3083 and #3084 ported it; the shade in creases is
//! beloooo's. The frame before, at half size (`CS_CacheScreenSpaceRadiance`:
//! the whole picture, the sky that is seen with it), is averaged in 64x36
//! cells; every one of 80x45 points gets the mean of the cells by the share
//! of its surroundings each covers, as a directional value; a pixel takes it
//! between the points of its own depth. It assumes that what is not on the
//! screen sends out what is, with a slow mean so that a turn of the camera
//! does not change a room's light at once.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

use crate::host::{HostList, host};

/// Whether this run traces rays, once it is said.
static ON: OnceLock<bool> = OnceLock::new();

/// Ray tracing on or off for this run. The first word is kept: it is said as
/// the settings are read, before the host device is made, and a change in
/// the menu is for the next start (the structures a run did not build as the
/// world loaded are not there to trace in).
pub fn ask(on: bool) {
    if ON.set(on).is_ok() && !on {
        tracing::info!("ray tracing: off (settings), the indirect light is an estimate from the picture");
    }
}

/// Whether ray tracing is off.
#[inline(always)]
pub(crate) fn off() -> bool {
    ON.get() == Some(&false)
}

/// What becomes of a program of the title with ray tracing off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    /// Not run.
    Skip,
    /// The estimate's light is written in its place.
    Resolve,
    /// Run, and the light it keeps is taken for the estimate.
    Radiance,
    /// Gives reflection rays that found nothing the sky's light: the
    /// estimate in its place, but for water.
    Miss,
    /// Run, and the sky's light it gives see-through surfaces written over
    /// with the estimate.
    Sky,
}

/// Families none of whose programs run, by the start of their names.
const FAMILIES: [&[u8]; 4] =
    [b"CS_RaytracingResolve_", b"CS_ScreenProbes_", b"CS_ScreenProbe_RayMiss_", b"CS_FinalGather_"];
/// What the two light caches' names begin with, and the steps left out.
const CACHES: [&[u8]; 2] = [b"CS_Primary_", b"CS_IrradianceCache_"];
const STEPS: [&[u8]; 7] = [
    b"RegisterAllocationRequests_",
    b"UpdateVirtualTable_",
    b"GatherVBuffer_",
    b"ShadowTrace_",
    b"Shade_",
    b"ShadeVerify_",
    b"ShadeSecondary_",
];

/// The part in this of the compute program in `container`, by its name there.
pub(crate) fn role(container: &[u8]) -> Option<Role> {
    let mut at = 0;
    while let Some(i) = container.get(at..).and_then(|c| c.windows(3).position(|w| w == b"CS_")) {
        let name = &container[at + i..];
        if let Some(role) = named(name) {
            return Some(role);
        }
        at += i + 3;
    }
    None
}

fn named(name: &[u8]) -> Option<Role> {
    if name.starts_with(b"CS_ScreenProbes_TemporalResolve_") {
        return Some(Role::Resolve);
    }
    if name.starts_with(b"CS_CacheScreenSpaceRadiance_") {
        return Some(Role::Radiance);
    }
    if name.starts_with(b"CS_DeferredFallbacksAlpha_SkyProbe_") {
        return Some(Role::Sky);
    }
    // `CS_RayMiss_` and the eight hex digits of a variant: not the volumes'.
    if let Some(variant) = name.strip_prefix(b"CS_RayMiss_") {
        let hex = variant.len() > 8 && variant[..8].iter().all(u8::is_ascii_hexdigit) && variant[8] == b'_';
        return hex.then_some(Role::Miss);
    }
    let family = FAMILIES.iter().any(|f| name.starts_with(f));
    let step = || {
        let rest = CACHES.iter().find_map(|c| name.strip_prefix(*c));
        rest.is_some_and(|rest| STEPS.iter().any(|s| rest.starts_with(s)))
    };
    (family || step()).then_some(Role::Skip)
}

/// The resolve's images by shader register (its six variants have them at
/// different places of their table, under the same registers). The light,
/// the light through thin surfaces and the caustics each have an image of
/// packed R9G9B9E5 in 32-bit integers and one of floats; a constant that
/// only the card knows says which the title uses.
pub(crate) struct Images {
    pub(crate) light: u32,
    pub(crate) through: u32,
    pub(crate) caustics: u32,
}
pub(crate) const PACKED: Images = Images { light: 32, through: 35, caustics: 33 };
pub(crate) const FLOATS: Images = Images { light: 36, through: 40, caustics: 39 };
/// The caustics' history, floats in both cases.
pub(crate) const CAUSTICS_KEPT: u32 = 41;
/// Whether an image of `format` takes the light packed.
pub(crate) fn packed(format: DXGI_FORMAT) -> bool {
    format == DXGI_FORMAT_R32_UINT
}
/// The materials' flags (bit 3 of the second channel: light passes through).
pub(crate) const FLAGS: u32 = 246;
/// Where the resolve reads the scene's depth: register and table place.
pub(crate) const DEPTH: u32 = 59;
/// Where `CS_CacheScreenSpaceRadiance` writes (slot and place).
pub(crate) const RADIANCE: (u8, u32) = (1, 16);
/// Where the miss program writes the reflected light (half the picture's
/// size) and reads the depth it is given.
pub(crate) const MISS_LIGHT: (u8, u32) = (1, 104);
pub(crate) const MISS_DEPTH: (u8, u32) = (0, 1000);
/// Of the program that gives see-through surfaces the probes' light or the
/// sky's: the register of its image of light, of what is asked for each of
/// its texels (a direction, and at the top which program is to answer), and
/// of the surfaces' depth (the second channel of two of 32 bits).
pub(crate) const SKY_LIGHT: u32 = 31;
pub(crate) const SKY_ASKED: u32 = 37;
pub(crate) const SKY_DEPTH: u32 = 58;

/// Where the program that keeps the frame's light reads the frame's exposure
/// (slot and place; 16 bytes).
pub(crate) const EXPOSURE: (u8, u32) = (0, 168);

/// Places in the table of slot 0 of a pixel program of see-through surfaces,
/// in dwords: the world cache's probes (56 bytes each), what probe each of
/// its cells has (32 bits a cell) and how far each probe sees.
pub(crate) const PROBES: u32 = 224;
pub(crate) const CELLS_OF: u32 = 720;
pub(crate) const SIGHT: u32 = 840;

/// A pixel program that looks the light around it up in the world's cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Reader {
    /// Where it reads what it draws: the structure (slot and place) with the
    /// number of its room at [`ROOM`]. It takes the light of no other room's
    /// probes.
    pub(crate) drawn: (u8, u32),
}
pub(crate) const ROOM: u64 = 0x34;
/// Numbers that are no room's: any room's probe will do; the room is not
/// known (inside, a probe of any room; outside, one of none).
const ANY_ROOM: u32 = 0x1ffe;
pub(crate) const UNKNOWN_ROOM: u32 = 0x1fff;
/// The inside of a vehicle: a bit of its own in a cell.
const VEHICLE: u32 = 0x1ffd;

/// Whether the program that reads `used` is a [`Reader`]: every one of the
/// title's that looks such a probe up has the four at these places.
pub(crate) fn reader(used: &[larp_shader::UsedResource]) -> Option<Reader> {
    use larp_shader::{ResourceType, RootType};
    let views = || used.iter().filter(|u| u.kind == ResourceType::Srv && u.root == RootType::Table);
    let at = |place, stride| views().any(|u| u.slot == 0 && u.table_offset_dwords == place && u.stride == stride);
    if !(at(PROBES, 56) && at(CELLS_OF, 4) && at(SIGHT, 4)) {
        return None;
    }
    let drawn = views().find(|u| u.slot == 1 && u.stride == 68)?;
    Some(Reader { drawn: (drawn.slot, drawn.table_offset_dwords) })
}

/// What cell `i` says for a draw in `room`: the first probe, in that room.
/// Of eight cells around a point half have each parity, so where the room is
/// not known every other cell says outside and the rest some room.
fn cell(room: u32, i: usize) -> u32 {
    match room & UNKNOWN_ROOM {
        VEHICLE => 1 << 31,
        ANY_ROOM => 0,
        UNKNOWN_ROOM => ((i & 1) as u32) << 17,
        room => (room & 0xfff) << 17,
    }
}

/// Whether the probe has been written.
static LENT: AtomicBool = AtomicBool::new(false);

/// What a [`Reader`] is lent in place of the title's cache.
pub(crate) struct Lent {
    pub(crate) probe: ID3D12Resource,
    pub(crate) probe_bytes: u64,
    pub(crate) sight: ID3D12Resource,
}

/// The probe and its sight, once the estimate has given it light.
pub(crate) fn lent() -> Option<Lent> {
    if !LENT.load(Ordering::Relaxed) {
        return None;
    }
    let pass = pass()?;
    Some(Lent { probe: pass.probe.clone(), probe_bytes: 64, sight: pass.sight.clone() })
}

/// Cells (a multiple of two) that all have the probe lent, in `room`. The
/// rooms drawn last are kept; a list keeps those it reads.
pub(crate) fn cells(room: u32, count: usize) -> Option<(ID3D12Resource, u32)> {
    const ROOMS: usize = 32;
    struct Kept(Vec<(u32, usize, ID3D12Resource)>);
    // SAFETY: D3D12 resources are free-threaded.
    unsafe impl Send for Kept {}
    static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));
    let count = count.clamp(2, 1 << 20).next_multiple_of(2);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let rooms = &mut kept.0;
    if let Some(i) = rooms.iter().position(|(r, n, _)| *r == room && *n >= count) {
        // The last drawn last.
        let found = rooms.remove(i);
        let answer = (found.2.clone(), found.1 as u32);
        rooms.push(found);
        return Some(answer);
    }
    rooms.retain(|(r, ..)| *r != room);
    let (buffer, data) = host()?.upload_buffer(crate::hostmem::Pool::RayTracing, count as u64 * 4)?;
    for i in 0..count {
        // SAFETY: inside the mapped buffer, which nothing reads yet.
        unsafe { data.cast::<u32>().add(i).write(cell(room, i)) };
    }
    if rooms.len() >= ROOMS {
        rooms.remove(0);
    }
    tracing::info!(room = format_args!("{room:#x}"), cells = count, "ray tracing off: see-through surfaces of a room are lent the estimate's light");
    rooms.push((room, count, buffer.clone()));
    Some((buffer, count as u32))
}

/// The format a shader reads the see-through surfaces' depth as, and whether
/// that is one of floats.
pub(crate) fn surface_read(format: DXGI_FORMAT) -> Option<(DXGI_FORMAT, bool)> {
    match format {
        DXGI_FORMAT_R32G32_UINT | DXGI_FORMAT_R32G32_TYPELESS => Some((DXGI_FORMAT_R32G32_UINT, false)),
        DXGI_FORMAT_R32G32_FLOAT => Some((DXGI_FORMAT_R32G32_FLOAT, true)),
        _ => None,
    }
}
/// The first root constant of the miss program: the surfaces its rays are of. Water's keep the
/// title's: the depth there is of what lies under it.
pub(crate) const MISS_OPAQUE: u32 = 0;
pub(crate) const MISS_ALPHA: u32 = 1;

/// The share of the estimate the light takes (Victory's GTX 1660 preset; the
/// estimate alone is dark, as it has one bounce), and reflections'.
const SHARE: f32 = 1.8;
const REFLECTED: f32 = 1.0;
/// Strength and radius (metres) of the shade in creases.
const SHADE: [f32; 2] = [1.0, 0.6];

/// The format a shader reads the depth plane of a texture of `format` as.
pub(crate) fn depth_read(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match format {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
        _ => None,
    }
}

const SOURCE: &str = r#"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 80
#define PY 45
cbuffer Set : register(b0) {
    float level; float fresh; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float unused;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are.
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// Whether a channel is infinite or no number, by its bits: Wine's compiler has no `isinf`.
bool broken(float3 c) { return any((asuint(c) & 0x7f800000u) == 0x7f800000u); }

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = broken(c) ? 0.0 : c;
        // Lamps and glints count, but not for everything.
        c /= max(1.0, dot(c, LUMA) / 20.0);
        sum += c;
    }
    cells[at.y * CX + at.x] = float4(sum / 25.0, 1.0);
}
[numthreads(1, 1, 1)]
void mean() {
    float3 sum = 0;
    for (uint i = 0; i < CELLS; i++) sum += cells[i].rgb;
    float4 was = cells[CELLS];
    float3 now = sum / CELLS;
    // `follow` is 1 for the first mean: the buffer is new and its contents
    // undefined, so the mean before is not read at all.
    cells[CELLS] = float4(follow < 1.0 && was.a > 0.0 ? lerp(was.rgb, now, follow) : now, 1.0);
}
#endif

#ifdef LEND
// The frame's exposure: in y what the light kept has been multiplied by, in z
// what a reader of the world's cache multiplies a probe by.
StructuredBuffer<float4> exposure : register(t2);
// The probe as the readers load it (56 bytes: halves, nine coefficients of
// three colours, the mean first), and from word 16 on the slow mean, without
// exposure.
RWStructuredBuffer<uint> probe : register(u6);
// How far the probe sees in every direction.
RWTexture2D<float> sight : register(u3);
// The bits of a half at or just below `v`, 0 for one too small to matter.
uint half_of(float v) {
    if (!(v >= 6.2e-5)) return 0;
    uint bits = asuint(min(v, 65504.0));
    return (((bits >> 23) - 112) << 10) | ((bits >> 13) & 0x3ff);
}
[numthreads(1, 1, 1)]
void lend() {
    float4 e = exposure[0];
    float3 sum = 0;
    for (uint i = 0; i < CELLS; i++) sum += cells[i].rgb;
    float3 was = float3(asfloat(probe[16]), asfloat(probe[17]), asfloat(probe[18]));
    // As `mean`, but of light as it is, so that a change of the exposure
    // is no change of the light.
    float3 now = e.y > 0.0 ? sum / CELLS / e.y : was;
    float3 lit = fresh > 0.0 || broken(was) ? now : lerp(was, now, 0.04);
    lit = broken(lit) ? 0.0 : max(lit, 0.0);
    probe[16] = asuint(lit.r);
    probe[17] = asuint(lit.g);
    probe[18] = asuint(lit.b);
    // A reader takes 0.886 of the mean's coefficient for the light that
    // falls on a surface: pi times the mean.
    float3 c = e.z > 0.0 ? lit * level * (3.14159265 / 0.886227) / e.z : 0.0;
    probe[0] = half_of(c.r) | (half_of(c.g) << 16);
    probe[1] = half_of(c.b);
    for (uint k = 2; k < 14; k++) probe[k] = 0;
    sight[uint2(0, 0)] = 65504.0;
}
#endif

#ifdef PLACE
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), size);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
}
#endif

#ifdef GATHER
[numthreads(8, 2, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    float3 p = seen(int2((float2(at.xy) + 0.5) * size / float2(PX, PY)), size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = c.w / (dd + r2);
        float3 dir = d / sqrt(dd + 0.25 * r2);
        whole += w;
        toward += w * dir;
        light += w * L;
        red += w * L.r * dir;
        green += w * L.g * dir;
        blue += w * L.b * dir;
    }
    whole = max(whole, 1e-6);
    light /= whole;
    toward /= whole;
    uint at0 = (at.y * PX + at.x) * 3;
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef REFLECT
RWTexture2D<float3> reflected : register(u0);
#ifdef SKY
// The see-through surfaces' own depth, and what is asked for each texel.
#ifdef FLOATS
Texture2D<float2> surface : register(t1);
float surface_depth(int2 p) { return surface.Load(int3(p, 0)).y; }
#else
Texture2D<uint2> surface : register(t1);
float surface_depth(int2 p) { return asfloat(surface.Load(int3(p, 0)).y); }
#endif
RWTexture2D<uint> asked : register(u3);
float3 met(int2 p, float2 size) {
    p = clamp(p, int2(0, 0), int2(size) - 1);
    float z = min(near / max(surface_depth(p), 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}
#else
float3 met(int2 p, float2 size) { return seen(p, size); }
#endif
// Each texel of the reflections' image (half the picture's size): the light
// the points around send along the reflected direction, as `raise` takes it
// along the normal; `level` is the share.
[numthreads(8, 8, 1)]
void reflect_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float2 size = float2(width, height);
#ifdef SKY
    // Only the texels left to the probes: the others are rays'.
    if ((asked[at.xy] >> 29) != 2) return;
#endif
    int2 p = int2((float2(at.xy) + 0.5) * size / float2(w, h));
    float3 c = met(p, size);
    // Nothing is reflected by the sky.
    if (c.z >= 999.0) return;
    float3 l = met(p + int2(-1, 0), size), r = met(p + int2(1, 0), size);
    float3 u = met(p + int2(0, -1), size), d = met(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 v = normalize(c);
    float3 ray = v - 2.0 * dot(v, n) * n;
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level;
    reflected[at.xy] = broken(found) ? 0.0 : max(found, 0.0);
}
#endif

#ifdef RAISE
// What the title's resolve writes, all of it here: the light on a surface, the light through a thin one, and
// its caustics (none). One of the two sets is bound, the other's views are null.
#ifdef PACKED
RWTexture2D<uint> light : register(u0);
RWTexture2D<uint> through : register(u3);
RWTexture2D<uint> caustics : register(u4);
uint form(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
#else
RWTexture2D<float4> light : register(u0);
RWTexture2D<float4> through : register(u3);
RWTexture2D<float4> caustics : register(u4);
float4 form(float3 c) { return float4(clamp(c, 0.0, 64512.0), 0.0); }
#endif
RWTexture2D<float4> caustics_kept : register(u5);
Texture2D<uint4> flags : register(t1);

// The mean of the points around along `n`: all of them, with a part of their direction.
float3 along(float4 sr, float4 sg, float4 sb, float3 n) {
    float3 all = float3(sr.w, sg.w, sb.w);
    float3 found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n));
    found = clamp(found, 0.2 * all, 2.5 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level;
    return broken(found) ? 0.0 : max(found, 0.0);
}

[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 p = int2(at.xy);
    caustics[p] = form(0.0);
    caustics_kept[p] = 0.0;
    // The sky takes no light.
    if (depth.Load(int3(p, 0)) == 0.0) {
        light[p] = form(0.0);
        through[p] = form(0.0);
        return;
    }
    float3 c = seen(p, size);
    float3 l = seen(p + int2(-1, 0), size), r = seen(p + int2(1, 0), size);
    float3 u = seen(p + int2(0, -1), size), d = seen(p + int2(0, 1), size);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    // How open it is.
    float open = 1.0;
    float px = min(radius * size.y / (2.0 * tan_y * c.z), 64.0);
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (px >= 1.5 && c.z < 400.0) {
        float sum = 0.0;
        const int N = 8;
        for (int i = 0; i < N; i++) {
            float a = i * 2.399963 + noise * 6.2831853;
            float2 o = float2(cos(a), sin(a)) * (sqrt((i + 0.5) / N) * px);
            float3 v = seen(p + int2(round(o)), size) - c;
            float vv = dot(v, v);
            float over = dot(v, n) - 0.004 * c.z - 0.005;
            sum += max(over, 0.0) / sqrt(vv + 1e-6) * saturate(1.0 - vv / (radius * radius));
        }
        open = saturate(1.0 - strength * 2.0 * sum / N);
    }
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        sum += w;
    }
    sr /= sum; sg /= sum; sb /= sum;
    light[p] = form(along(sr, sg, sb, n) * open);
    bool thin = (flags.Load(int3(p, 0)).y & 8) != 0;
    through[p] = form(thin ? along(sr, sg, sb, -n) : 0.0);
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 1) * 16;
const POINT_BYTES: u64 = 80 * 45 * 48;
/// Bytes of the buffer of the probe lent.
const PROBE_BYTES: u64 = 256;
/// The views of one use: t0, t1, then u0, u3, u4, u5.
const VIEWS: u32 = 6;
/// Uses the heap has room for before the first is written over: far more
/// than the frames in flight make (4 a frame).
const USES: u32 = 256;

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    lend: ID3D12PipelineState,
    place: ID3D12PipelineState,
    gather: ID3D12PipelineState,
    /// With the packed images, and with those of floats.
    raise: [ID3D12PipelineState; 2],
    reflect: ID3D12PipelineState,
    /// The same for see-through surfaces, their depth as integers or floats.
    sky: [ID3D12PipelineState; 2],
    cells: ID3D12Resource,
    points: ID3D12Resource,
    /// The probe lent ([`lent`]) and its sight, of one texel.
    probe: ID3D12Resource,
    sight: ID3D12Resource,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// 10 constants at b0, the table ([`VIEWS`]), and u1 and u2. Made here, not
/// in the HLSL: Wine's `vkd3d-shader` drops an HLSL `[RootSignature]`.
fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let range = |kind, count, register| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: register,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
    };
    let ranges = [
        range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 0),
        range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0),
        range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 3, 3),
    ];
    let table = D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: ranges.len() as u32,
                pDescriptorRanges: ranges.as_ptr(),
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    use crate::host::{root_param_constants, root_param_descriptor};
    crate::host::root_signature_from_params(
        device,
        &[
            root_param_constants(0, 10),
            table,
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 2),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 6),
        ],
    )
}

/// The texture of one float that says how far the probe lent sees. Read by
/// programs of lists of any queue, so in no state of its own.
fn sight(device: &ID3D12Device) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 1,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R32_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation on the live device.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)?;
    }
    made.ok_or_else(windows::core::Error::empty)
}

fn make(device: &ID3D12Device, buffer: impl Fn(u64) -> Option<ID3D12Resource>) -> windows::core::Result<Pass> {
    let root = Some(root_signature(device)?);
    let pipeline = |parts: &[&str], entry| -> windows::core::Result<ID3D12PipelineState> {
        let defines: String = parts.iter().map(|p| format!("#define {p}\n")).collect();
        let code = crate::host::compile(&format!("{defines}{SOURCE}"), entry, s!("cs_5_1"))?;
        // SAFETY: plain creations; `root` outlives the call.
        unsafe {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let keep = pipeline(&["KEEP"], s!("keep"))?;
    let mean = pipeline(&["KEEP"], s!("mean"))?;
    let lend = pipeline(&["LEND"], s!("lend"))?;
    let place = pipeline(&["PLACE"], s!("place"))?;
    let gather = pipeline(&["GATHER"], s!("gather"))?;
    let raise = [pipeline(&["RAISE", "PACKED"], s!("raise"))?, pipeline(&["RAISE"], s!("raise"))?];
    let reflect = pipeline(&["REFLECT"], s!("reflect_light"))?;
    let sky = [
        pipeline(&["REFLECT", "SKY"], s!("reflect_light"))?,
        pipeline(&["REFLECT", "SKY", "FLOATS"], s!("reflect_light"))?,
    ];
    let made = |bytes| buffer(bytes).ok_or_else(windows::core::Error::empty);
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: plain heap creation and queries.
    let (views, cpu, gpu, step) = unsafe {
        let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: VIEWS * USES,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?;
        let cpu = views.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu = views.GetGPUDescriptorHandleForHeapStart().ptr;
        (views, cpu, gpu, device.GetDescriptorHandleIncrementSize(kind))
    };
    Ok(Pass {
        root: root.ok_or_else(windows::core::Error::empty)?,
        keep,
        mean,
        lend,
        place,
        gather,
        raise,
        reflect,
        sky,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
        probe: made(PROBE_BYTES)?,
        sight: sight(device)?,
        views,
        cpu,
        gpu,
        step,
        next: AtomicU32::new(0),
    })
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        make(&host.device, |bytes| host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes))
            .inspect_err(|e| tracing::error!(error = %e, "ray tracing off: the estimate's passes could not be made"))
            .ok()
    })
    .as_ref()
}

fn uav_barrier(list: &ID3D12GraphicsCommandList) {
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// What the estimate reads and writes, all in the states the title's
/// program it stands for (or follows) needs them in.
pub(crate) enum Work {
    /// The image the light of the frame was kept in, and the host address of
    /// the exposure it was kept with (16 bytes of a buffer the list keeps).
    Radiance { image: ID3D12Resource, exposure: Option<u64> },
    Resolve {
        depth: ID3D12Resource,
        flags: Option<ID3D12Resource>,
        /// The light, the light through, the caustics (all packed or all
        /// floats, as the light's format is), and the caustics' history.
        images: [Option<ID3D12Resource>; 4],
    },
    Miss { depth: ID3D12Resource, image: ID3D12Resource },
    /// The light of see-through surfaces, with their own depth and what is
    /// asked for each texel.
    Sky { depth: ID3D12Resource, surface: ID3D12Resource, asked: ID3D12Resource, image: ID3D12Resource },
}

/// Records the estimate's part for `work` in `list`. It sets a view heap, a
/// compute root signature and pipelines of its own; false if it recorded
/// nothing.
pub(crate) fn record(list: &HostList, work: &Work) -> bool {
    let (Some(pass), Some(host)) = (pass(), host()) else {
        return false;
    };
    let none = [None, None, None, None];
    let (which, level, depth, flags, images) = match work {
        Work::Radiance { image, .. } => (0, SHARE, None, None, [Some(image), Some(&pass.sight), None, None]),
        Work::Resolve { depth, flags, images } => {
            let mut of = none;
            for (to, image) in of.iter_mut().zip(images) {
                *to = image.as_ref();
            }
            (1, SHARE, Some(depth), flags.as_ref(), of)
        }
        Work::Miss { depth, image } => (2, REFLECTED, Some(depth), None, [Some(image), None, None, None]),
        Work::Sky { depth, surface, asked, image } => {
            (3, REFLECTED, Some(depth), Some(surface), [Some(image), Some(asked), None, None])
        }
    };
    let Some(first) = images[0] else {
        return false;
    };
    // SAFETY: live resources.
    let (of, seen) = unsafe { (first.GetDesc(), depth.map(|d| d.GetDesc())) };
    let depth_format = match &seen {
        None => DXGI_FORMAT_R32_FLOAT,
        Some(d) => match depth_read(d.Format) {
            Some(f) => f,
            None => return false,
        },
    };
    static SAID: Mutex<[bool; 4]> = Mutex::new([false; 4]);
    if !std::mem::replace(&mut SAID.lock().unwrap_or_else(|e| e.into_inner())[which], true) {
        tracing::info!(
            what = [
                "keeps the light of the frame",
                "writes the indirect light",
                "writes the reflected light",
                "writes see-through surfaces' reflected light",
            ][which],
            width = of.Width,
            height = of.Height,
            format = of.Format.0,
            packed = packed(of.Format),
            "ray tracing off: the estimate"
        );
    }
    let at = pass.next.fetch_add(1, Ordering::Relaxed) % USES * VIEWS;
    let cpu = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((at + i) * pass.step) as usize };
    let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(at * pass.step) };
    let shader_view = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let mut words = [0u32; 10];
    for (to, v) in words.iter_mut().zip([level, 0.0, SHADE[0], SHADE[1], 0.1, 0.45]) {
        *to = f32::to_bits(v);
    }
    let size = seen.map_or([of.Width as u32, of.Height], |d| [d.Width as u32, d.Height]);
    words[6] = size[0];
    words[7] = size[1];
    // The first mean is all of the frame's: the buffer before it is new.
    static KEPT: AtomicBool = AtomicBool::new(false);
    let follow = if which == 0 && !KEPT.swap(true, Ordering::Relaxed) { 1.0f32 } else { 0.04 };
    words[8] = follow.to_bits();
    let exposure = match work {
        Work::Radiance { exposure, .. } => *exposure,
        _ => None,
    };
    if exposure.is_some() && !LENT.load(Ordering::Relaxed) {
        words[1] = 1.0f32.to_bits();
    }
    list.keep(&pass.views);
    list.keep(&pass.cells);
    list.keep(&pass.points);
    list.keep(&pass.probe);
    for r in images.iter().flatten().copied().chain(depth).chain(flags) {
        list.keep(r);
    }
    // Each apart, so that what they cost shows (`LARP_CARD_TIMES`).
    crate::cardzones::mark(list, 0xA3B1_E470 + which as u64, || {
        [
            "layer: light estimate, the frame's light",
            "layer: light estimate, surfaces",
            "layer: light estimate, reflections",
            "layer: light estimate, see-through surfaces",
        ][which]
            .into()
    });
    let l = &list.list;
    let surface = match work {
        Work::Sky { surface, .. } => {
            // SAFETY: a live resource.
            let Some(read) = surface_read(unsafe { surface.GetDesc() }.Format) else {
                return false;
            };
            Some(read)
        }
        _ => None,
    };
    // SAFETY: an open list; slots of our heap, not written again while a
    // frame in flight can read them; the textures are in the states these
    // views need ([`Work`]); buffers the list keeps.
    unsafe {
        host.device.CreateShaderResourceView(depth, Some(&shader_view(depth_format)), cpu(0));
        let flags_format = match surface {
            Some((format, _)) => format,
            None => flags.map_or(DXGI_FORMAT_R8G8B8A8_UINT, |f| f.GetDesc().Format),
        };
        host.device.CreateShaderResourceView(flags, Some(&shader_view(flags_format)), cpu(1));
        for (i, image) in images.iter().enumerate() {
            let format = image.map_or(of.Format, |r| r.GetDesc().Format);
            let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            host.device.CreateUnorderedAccessView(*image, None::<&ID3D12Resource>, Some(&view), cpu(2 + i as u32));
        }
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 10, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, table);
        l.SetComputeRootUnorderedAccessView(2, pass.cells.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(3, pass.points.GetGPUVirtualAddress());
        let run = |pso: &ID3D12PipelineState, x, y| {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, 1);
            uav_barrier(l);
        };
        let [wide, high] = [of.Width.div_ceil(8) as u32, of.Height.div_ceil(8)];
        match work {
            Work::Radiance { .. } => {
                run(&pass.keep, 8, 9);
                run(&pass.mean, 1, 1);
                if let Some(exposure) = exposure {
                    l.SetComputeRootShaderResourceView(4, exposure);
                    l.SetComputeRootUnorderedAccessView(5, pass.probe.GetGPUVirtualAddress());
                    run(&pass.lend, 1, 1);
                    // For the draws of this list and later ones to read.
                    let read = [&pass.probe, &pass.sight].map(|r| {
                        crate::host::transition(r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)
                    });
                    l.ResourceBarrier(&read);
                    LENT.store(true, Ordering::Relaxed);
                }
            }
            Work::Resolve { .. } => {
                run(&pass.place, 8, 9);
                run(&pass.gather, 80 / 8, 45u32.div_ceil(2));
                run(&pass.raise[usize::from(!packed(of.Format))], wide, high);
            }
            // With the points of the frame before: the miss program runs
            // before the resolve, and to gather them twice costs more than
            // a frame's lag in a reflection shows.
            Work::Miss { .. } => run(&pass.reflect, wide, high),
            Work::Sky { .. } => run(&pass.sky[usize::from(surface.is_some_and(|(_, floats)| floats))], wide, high),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_by_name() {
        let role = |name: &str| super::role(format!("..CS_\0{name}\0..").as_bytes());
        for skipped in [
            "CS_RaytracingResolve_0db46314_Wrapped",
            "CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar_43a82a92_Wrapped",
            "CS_ScreenProbe_RayMiss_80a88544_Wrapped",
            "CS_FinalGather_0_1_1_0_a1d0fa7d_Wrapped",
            "CS_Primary_GatherVBuffer_WithFar_cc76bb5a_Wrapped",
            "CS_Primary_RegisterAllocationRequests_98f31ccb_Wrapped",
            "CS_IrradianceCache_Shade_823aad37_Wrapped",
            "CS_IrradianceCache_ShadeVerify_eb726d0c_Wrapped",
            "CS_IrradianceCache_ShadowTrace_WithFar_ad5ad774_Wrapped",
        ] {
            assert_eq!(role(skipped), Some(Role::Skip), "{skipped}");
        }
        for resolve in ["CS_ScreenProbes_TemporalResolve_ReflectiveCaustics_a911b49c_Wrapped", "CS_ScreenProbes_TemporalResolve_CB_a1c765aa_Wrapped"] {
            assert_eq!(role(resolve), Some(Role::Resolve));
        }
        assert_eq!(role("CS_CacheScreenSpaceRadiance_eed2fc35_Wrapped"), Some(Role::Radiance));
        assert_eq!(role("CS_RayMiss_de6b91a6_Wrapped"), Some(Role::Miss));
        assert_eq!(role("CS_DeferredFallbacksAlpha_SkyProbe_99ec4412_Wrapped"), Some(Role::Sky));
        for run in [
            "CS_DeferredFallbacksWater_SkyProbe_05c8acba_Wrapped",
            "CS_RayMiss_Volumetrics_3c5d8c00_Wrapped",
            "CS_Primary_ResetVirtualTable_1ba1bef2_Wrapped",
            "CS_Primary_GenerateArgs_dd7b4baa_Wrapped",
            "CS_IrradianceCache_GenerateShaderBins_700a079e_Wrapped",
            "CS_IrradianceCache_ShadeCopy_2762fde6_Wrapped",
            "CS_RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar_ca043b62_Wrapped",
            "CS_LightMixer_SampleIrradianceCache_72e643bc_Wrapped",
            "CS_SceneColorTemporalResolveDualOutput_ecd3fb1f_Wrapped",
        ] {
            assert_eq!(role(run), None, "{run}");
        }
    }

    /// Every eight cells around a point have one whose room a draw takes, and
    /// all name the first probe, with the bit of a cell without one clear.
    #[test]
    fn a_cell_for_every_room() {
        let room = |v: u32| if v >> 31 == 1 { VEHICLE } else { v >> 17 & 0xfff };
        for of in [0, 1, 37, 0xfff, VEHICLE] {
            for i in 0..4 {
                let v = cell(of, i);
                assert_eq!((room(v), v & 0x1ffff, v >> 29 & 1), (of, 0, 0), "{of:#x}");
            }
        }
        let unknown = [cell(UNKNOWN_ROOM, 6), cell(UNKNOWN_ROOM, 7)].map(room);
        assert!(unknown.contains(&0) && unknown.iter().any(|&r| r != 0 && r != VEHICLE), "{unknown:?}");
    }

    /// The passes compile with the system's compiler and the host takes them.
    #[test]
    fn the_passes_build() {
        for (parts, entry) in [
            ("#define KEEP\n", s!("keep")),
            ("#define KEEP\n", s!("mean")),
            ("#define LEND\n", s!("lend")),
            ("#define PLACE\n", s!("place")),
            ("#define GATHER\n", s!("gather")),
            ("#define RAISE\n#define PACKED\n", s!("raise")),
            ("#define RAISE\n", s!("raise")),
            ("#define REFLECT\n", s!("reflect_light")),
            ("#define REFLECT\n#define SKY\n", s!("reflect_light")),
            ("#define REFLECT\n#define SKY\n#define FLOATS\n", s!("reflect_light")),
        ] {
            crate::host::compile(&format!("{parts}{SOURCE}"), entry, s!("cs_5_1")).expect(parts);
        }
        let Some(host) = host() else {
            return;
        };
        make(&host.device, |bytes| host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes)).expect("the passes");
    }

    const WIDE: u32 = 960;
    const HIGH: u32 = 544;

    /// A texture for [`the_estimate_on_the_card`], in the common state.
    fn texture(host: &crate::host::Host, format: DXGI_FORMAT, (w, h): (u32, u32), write: bool) -> ID3D12Resource {
        let mut made: Option<ID3D12Resource> = None;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(w),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: if write { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        // SAFETY: a plain creation on the live device.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
                .unwrap();
        }
        made.unwrap()
    }

    /// The texels of `texture` (of 32 bits), copied from or to `buffer`,
    /// rows on 256 bytes.
    fn copy(list: &HostList, texture: &ID3D12Resource, buffer: &ID3D12Resource, up: bool) {
        // SAFETY: an open list; live resources; the description's footprint
        // fits the buffers [`the_estimate_on_the_card`] makes.
        unsafe {
            let desc = texture.GetDesc();
            let mut at = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: Default::default(),
            };
            at.Anonymous.PlacedFootprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: desc.Format,
                    Width: desc.Width as u32,
                    Height: desc.Height,
                    Depth: 1,
                    RowPitch: (desc.Width as u32 * if desc.Format == DXGI_FORMAT_R32G32_UINT { 8 } else { 4 })
                        .next_multiple_of(256),
                },
            };
            let image = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: Default::default(),
            };
            let (to, from) = if up { (&image, &at) } else { (&at, &image) };
            list.list.CopyTextureRegion(to, 0, 0, 0, from, None);
        }
    }

    /// A wall 4 m away under a strip of sky, red on the left and green on
    /// the right, a square of it thin: the light the card works out for it.
    #[test]
    #[ignore = "requires D3D12: the card runs the estimate"]
    fn the_estimate_on_the_card() {
        use crate::hostmem::Pool;
        let host = host().expect("a D3D12 host");
        let filled = |format, (w, h): (u32, u32), write, texel: &dyn Fn(u32, u32) -> u32| {
            let pitch = (w * 4).next_multiple_of(256);
            let (up, data) = host.upload_buffer(Pool::Upload, u64::from(pitch * h)).expect("an upload buffer");
            for y in 0..h {
                for x in 0..w {
                    // SAFETY: inside the mapped buffer.
                    unsafe { data.cast::<u8>().add((y * pitch + x * 4) as usize).cast::<u32>().write(texel(x, y)) };
                }
            }
            let image = texture(host, format, (w, h), write);
            let list = host.new_list().unwrap();
            copy(&list, &image, &up, true);
            list.close();
            host.execute(&[&list]);
            list.release();
            image
        };
        // As `filled`, with two words a texel, at the picture's size.
        let filled2 = |texel: &dyn Fn(u32, u32) -> [u32; 2]| {
            let pitch = (WIDE * 8).next_multiple_of(256);
            let (up, data) = host.upload_buffer(Pool::Upload, u64::from(pitch * HIGH)).expect("an upload buffer");
            for (y, x) in (0..HIGH).flat_map(|y| (0..WIDE).map(move |x| (y, x))) {
                // SAFETY: inside the mapped buffer.
                unsafe { data.cast::<u8>().add((y * pitch + x * 8) as usize).cast::<[u32; 2]>().write(texel(x, y)) };
            }
            let image = texture(host, DXGI_FORMAT_R32G32_UINT, (WIDE, HIGH), false);
            let list = host.new_list().unwrap();
            copy(&list, &image, &up, true);
            list.close();
            host.execute(&[&list]);
            list.release();
            image
        };
        let sky = 100;
        let depth = filled(DXGI_FORMAT_R32_FLOAT, (WIDE, HIGH), false, &|_, y| {
            if y < sky { 0 } else { (0.1f32 / 4.0).to_bits() }
        });
        let thin = |x: u32, y: u32| (400..500).contains(&x) && (300..400).contains(&y);
        let flags = filled(DXGI_FORMAT_R8G8B8A8_UINT, (WIDE, HIGH), false, &|x, y| if thin(x, y) { 8 << 8 } else { 0 });
        // 1 in red (an 11-bit float), or in green.
        let seen = filled(DXGI_FORMAT_R11G11B10_FLOAT, (WIDE / 2, HIGH / 2), true, &|x, _| {
            if x < WIDE / 4 { 0x3c0 } else { 0x3c0 << 11 }
        });
        let packed = || texture(host, DXGI_FORMAT_R32_UINT, (WIDE, HIGH), true);
        let (light, through, caustics) = (packed(), packed(), packed());
        let reflected = texture(host, DXGI_FORMAT_R11G11B10_FLOAT, (WIDE / 2, HIGH / 2), true);
        // A see-through sheet 2 m away, its left half of texels the probes'.
        // Blue is the sky the title wrote in all of them.
        let half = (WIDE / 2, HIGH / 2);
        let surface = filled2(&|_, _| [0x1234, (0.1f32 / 2.0).to_bits()]);
        let asked = filled(DXGI_FORMAT_R32_UINT, half, true, &|x, _| if x < WIDE / 4 { 2 << 29 | 0x80_0800 } else { 0x80_0800 });
        let blue = 0x1e0 << 22;
        let mirrored = filled(DXGI_FORMAT_R11G11B10_FLOAT, half, true, &|_, _| blue);
        // An exposure of 2, and readers that multiply a probe by 4.
        let (exposure, data) = host.upload_buffer(Pool::Upload, 16).expect("an upload buffer");
        // SAFETY: inside the mapped buffer.
        unsafe { data.cast::<[f32; 4]>().write([0.5, 2.0, 4.0, 0.25]) };
        // SAFETY: a live buffer.
        let gpu_of = |b: &ID3D12Resource| unsafe { b.GetGPUVirtualAddress() };
        for work in [
            Work::Radiance { image: seen, exposure: Some(gpu_of(&exposure)) },
            Work::Resolve {
                depth: depth.clone(),
                flags: Some(flags),
                images: [Some(light.clone()), Some(through.clone()), Some(caustics.clone()), None],
            },
            Work::Miss { depth: depth.clone(), image: reflected.clone() },
            Work::Sky { depth, surface, asked, image: mirrored.clone() },
        ] {
            let list = host.new_list().unwrap();
            assert!(record(&list, &work));
            list.close();
            host.execute(&[&list]);
            list.release();
        }
        // The probe lent: what a reader makes of it is pi times the mean of
        // the two halves, without the exposure, times the estimate's share.
        {
            let lent = lent().expect("a probe");
            let back = host.read_back_buffer(Pool::Upload, 512).expect("a readback buffer");
            let list = host.new_list().unwrap();
            // SAFETY: live buffers; the list is open.
            unsafe { list.list.CopyBufferRegion(&back, 0, &lent.probe, 0, 64) };
            copy(&list, &lent.sight, &back, false);
            list.close();
            host.execute(&[&list]);
            list.release();
            // SAFETY: the copy has run.
            let sight = unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                at.cast::<f32>().read()
            };
            assert_eq!(sight, 65504.0);
            let list = host.new_list().unwrap();
            // SAFETY: as above.
            unsafe { list.list.CopyBufferRegion(&back, 0, &lent.probe, 0, 64) };
            list.close();
            host.execute(&[&list]);
            list.release();
            // SAFETY: the copy has run.
            let words = unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                at.cast::<[u32; 14]>().read()
            };
            let half = |h: u32| (1.0 + (h & 0x3ff) as f32 / 1024.0) * ((h >> 10 & 31) as f32 - 15.0).exp2();
            let falls = [words[0] & 0xffff, words[0] >> 16].map(|h| half(h) * 0.886_227 * 4.0);
            let wanted = 3.141_59 * (0.5 / 2.0) * SHARE;
            println!("falls on a see-through surface {falls:?}, wanted {wanted}");
            assert!(falls.iter().all(|f| (f - wanted).abs() < 0.02 * wanted), "{falls:?} for {wanted}");
            assert!(words[1..].iter().all(|&w| w == 0), "blue, or a direction: {words:x?}");
        }
        let read = |image: &ID3D12Resource, (w, h): (u32, u32)| -> Vec<u32> {
            let pitch = (w * 4).next_multiple_of(256);
            let back = host.read_back_buffer(Pool::Upload, u64::from(pitch * h)).expect("a readback buffer");
            let list = host.new_list().unwrap();
            copy(&list, image, &back, false);
            list.close();
            host.execute(&[&list]);
            list.release();
            let mut texels = Vec::new();
            // SAFETY: the copy has run; every row read lies in the mapping.
            unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                for y in 0..h {
                    for x in 0..w {
                        texels.push(at.cast::<u8>().add((y * pitch + x * 4) as usize).cast::<u32>().read());
                    }
                }
                back.Unmap(0, None);
            }
            texels
        };
        let [light, through, caustics] = [&light, &through, &caustics].map(|r| read(r, (WIDE, HIGH)));
        let at = |image: &[u32], x: u32, y: u32| {
            let v = image[(y * WIDE + x) as usize];
            [v & 511, (v >> 9) & 511, (v >> 18) & 511].map(|m| m as f32 * ((v >> 27) as f32 - 24.0).exp2())
        };
        let (left, right) = (at(&light, 100, 300), at(&light, 860, 300));
        println!("left {left:?} middle {:?} right {right:?}", at(&light, 480, 200));
        println!("through {:?}", at(&through, 450, 350));
        assert!(light[..(sky * WIDE) as usize].iter().all(|&v| at(&[v; 1], 0, 0) == [0.0; 3]), "the sky takes light");
        assert!(left[0] > 1.5 * left[1] && right[1] > 1.5 * right[0], "the light is not its side's");
        for c in [left, right] {
            let all = c[0] + c[1] + c[2];
            assert!(all > 0.5 && all < 4.0, "{c:?}");
        }
        assert!(at(&through, 450, 350).iter().sum::<f32>() > 0.2, "none through the thin square");
        assert_eq!(at(&through, 200, 350), [0.0; 3], "light through a thick wall");
        assert!(caustics.iter().all(|&v| v & 0x7ff_ffff == 0), "caustics");
        let reflected = read(&reflected, (WIDE / 2, HIGH / 2));
        let mid = reflected[(200 * WIDE / 2 + 50) as usize];
        println!("reflected {mid:#x}");
        assert!(mid & 0x7ff > 0x200, "no reflected red on the left: {mid:#x}");
        let mirrored = read(&mirrored, half);
        let (probes, rays) = (mirrored[(200 * WIDE / 2 + 50) as usize], mirrored[(200 * WIDE / 2 + 400) as usize]);
        println!("see-through {probes:#x}, left to rays {rays:#x}");
        assert!(probes & 0x7ff > 0x200 && probes >> 22 == 0, "the sky is still in it: {probes:#x}");
        assert_eq!(rays, blue, "a texel of the rays' was written");
    }
}
