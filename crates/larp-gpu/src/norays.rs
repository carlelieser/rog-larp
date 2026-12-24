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
//!   dispatches read stay true;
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
//! - the title puts the air between a surface and what it reflects into the
//!   reflection: for a ray that found nothing, all the fog out to twice the
//!   far plane. With every ray one of those, a bar's floor, tables and guests
//!   mirrored kilometres of fog. The program that does it
//!   (`CS_ResolveVolumetrics_*`) runs for what the screen's march found, and
//!   where no ray found anything the light from before it is put back
//!   ([`Role::Air`]); the one that gives such rays sky and fog at once
//!   (`CS_RayMiss_Volumetrics_*`) is stood in for as the plain one is;
//! - the reflections of see-through surfaces the title traces no ray for
//!   take the light of the caches' probes, and the sky's where there is none
//!   (`CS_DeferredFallbacksAlpha_SkyProbe_*`). Here there never is one, so a
//!   bin bag in the shade mirrored the sky: they get the estimate after it
//!   ([`Role::Sky`]);
//! - the fog near the camera takes its light from a volume of cells, each lit
//!   by a ray in some direction (`CS_ShadeAlpha_*`), and by the sky and the
//!   open's ground where the ray found nothing. With every ray one of those,
//!   the air of a bar was lit as the street's: it stood full of grey fog. The
//!   cells in rooms get the light of the room's surfaces after it
//!   ([`Role::Haze`]);
//! - the pixel programs of see-through surfaces look the light around them up
//!   in the world's cache themselves, and here every look-up found nothing:
//!   in the shade they were black. They are lent a cache of three probes
//!   ([`Reader`], [`lent`]): the title's own light of the open at the camera,
//!   for rooms the estimate's mean, and for what may be in either the light
//!   around the camera. What such a surface reflects, and all that smoke and
//!   dust take, is not in the probes' records but in an image of what each
//!   probe sees ([`Looks`]), which only programs that trace rays fill: the
//!   lent probes' own is shown in its slot. The title's own cache stays as it
//!   is.
//!
//! In the open the light is the title's, not the estimate ([`Far`]). It
//! keeps a map of the light around the camera, worked out without rays from
//! the sky and the sunlit ground (`CS_AmbientMap*`, `CS_LightMap`): 7 layers
//! that are the 27 coefficients of a probe, by place. Its own resolves take
//! it wherever their caches of rays end. What the camera looks at does not
//! change it. The estimate, which does follow the camera, is left to rooms
//! (bit 3 of the stencil plane, as the title's final gather reads it).
//!
//! The estimate lights the picture it is worked out from, so its share of
//! that light must not be above 1 ([`SHARE`]): at 1.8, a view that sends back
//! over 5/9 of its light grew brighter every frame, until all was white fog.
//!
//! The estimate is from Victory's GTX 1660 fork (`ambient.rs`, GPL-3.0-or-
//! later), the shade in creases beloooo's. The frame before, at half size (`CS_CacheScreenSpaceRadiance`:
//! the whole picture, the sky that is seen with it), is averaged in 64x36
//! cells; every one of 80x45 points gets the mean of the cells by the share
//! of its surroundings each covers, as a directional value; a pixel takes it
//! between the points of its own depth. It assumes that what is not on the
//! screen sends out what is, with a slow mean so that a turn of the camera
//! does not change a room's light at once.
//!
//! What a room's picture shows of the open, through a door or a window, lies
//! behind the wall the opening is in. Its light is kept apart from the
//! room's: it falls only on what faces it, and has no part in the slow mean,
//! which would keep it after an elevator's doors have closed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

use crate::host::{HostList, host};

macro_rules! once {
    ($($args:tt)*) => {{
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::Relaxed) {
            tracing::warn!($($args)*);
        }
    }};
}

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
    /// Not run; the frame's table it is given has the title's light of the
    /// open for the resolve ([`Far`]).
    Table,
    /// The estimate's light is written in its place.
    Resolve,
    /// Run, and the light it keeps is taken for the estimate.
    Radiance,
    /// Gives reflection rays that found nothing the sky's light: the
    /// estimate in its place, but for water.
    Miss,
    /// Run, and what it made of reflections whose ray found nothing undone.
    Air,
    /// Run, and the sky's light it gives see-through surfaces written over
    /// with the estimate.
    Sky,
    /// Run, and the light it gives the air of rooms written over with that
    /// of their surfaces ([`Haze`]).
    Haze,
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
    if name.starts_with(b"CS_ScreenProbes_ResolveGBuffer_") {
        return Some(Role::Table);
    }
    if name.starts_with(b"CS_ScreenProbes_TemporalResolve_") {
        return Some(Role::Resolve);
    }
    if name.starts_with(b"CS_CacheScreenSpaceRadiance_") {
        return Some(Role::Radiance);
    }
    if name.starts_with(b"CS_DeferredFallbacksAlpha_SkyProbe_") {
        return Some(Role::Sky);
    }
    if name.starts_with(b"CS_ShadeAlpha_") || name.starts_with(b"CS_GatherAndShadeAlpha_Fallback_") {
        return Some(Role::Haze);
    }
    if name.starts_with(b"CS_ResolveVolumetrics_") {
        return Some(Role::Air);
    }
    // `CS_RayMiss_`, for the one with the fog `Volumetrics_`, and the eight
    // hex digits of a variant.
    if let Some(variant) = name.strip_prefix(b"CS_RayMiss_") {
        let variant = variant.strip_prefix(b"Volumetrics_").unwrap_or(variant);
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
/// The register of the image of reflected light (half the picture's size) in
/// the miss programs and the one of the air, and in the latter that of how
/// far each ray went: below 0 if it found nothing.
pub(crate) const REFLECTIONS: u32 = 31;
pub(crate) const WENT: u32 = 388;
/// Places of the scene's depth in the table the reflections' programs have at
/// slot 0: as the scene has it, and a copy with a flag in its sign.
const SCENE_DEPTHS: [u32; 2] = [752, 808];
/// There too, of the picture's size and a depth's format, but only there
/// with water in view: the depth of the water's surface (the programs take
/// the water's height from it), 0 wherever there is none. Taken for the
/// scene's, all of the picture is sky and nothing is reflected.
const WATER_DEPTHS: [u32; 2] = [1000, 608];
/// Where to look for the scene's depth in that table, in turn.
pub(crate) fn depth_places() -> impl Iterator<Item = u32> {
    let others = (0..1600).step_by(8).filter(|at| !WATER_DEPTHS.contains(at) && !SCENE_DEPTHS.contains(at));
    SCENE_DEPTHS.into_iter().chain(others)
}
/// Of the program that gives see-through surfaces the probes' light or the
/// sky's: the register of its image of light, of what is asked for each of
/// its texels (a direction, and at the top which program is to answer), and
/// of the surfaces' depth (the second channel of two of 32 bits).
pub(crate) const SKY_LIGHT: u32 = 31;
pub(crate) const SKY_ASKED: u32 = 37;
pub(crate) const SKY_DEPTH: u32 = 58;

/// Of the programs that light the air ([`Role::Haze`]): the registers of their
/// volumes, of light (a probe's mean coefficient) and of where it comes from
/// (the direction, 0.5 for none, and flags: bit 0 for a cell without light).
pub(crate) const HAZE_LIGHT: u32 = 63;
pub(crate) const HAZE_TOWARD: u32 = 64;
/// In the frame's constants: the volume's cells each way, then the two numbers
/// that give a layer its distance (`a * (2^(b * layer) - 1)`).
pub(crate) const HAZE_GRID: u64 = 0x3ec;
pub(crate) const HAZE_GRID_BYTES: u64 = 20;

/// Where the program that keeps the frame's light reads the frame's exposure
/// (slot and place; 16 bytes).
pub(crate) const EXPOSURE: (u8, u32) = (0, 168);

/// Places in the table of slot 0 of a pixel program of see-through surfaces,
/// in dwords: the world cache's probes (56 bytes each), what probe each of
/// its cells has (32 bits a cell) and how far each probe sees.
pub(crate) const PROBES: u32 = 224;
pub(crate) const CELLS_OF: u32 = 720;
pub(crate) const SIGHT: u32 = 840;

/// The lent probes. Places in a cache of [`COLUMNS`] probes a row: the light
/// in the open, that around the camera, and that of the rooms.
const OPEN: u32 = 0;
const HERE: u32 = 64;
const ROOMS: u32 = 127;
const COLUMNS: u32 = 128;

/// A pixel program that looks the light around it up in the world's cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Reader {
    /// Where the frame's constants are ([`Looks`]): the place in the table of
    /// slot 0.
    pub(crate) frame: u32,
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
    let frame = views().find(|u| u.slot == 0 && u64::from(u.stride) == FRAME_BYTES)?;
    Some(Reader { drawn: (drawn.slot, drawn.table_offset_dwords), frame: frame.table_offset_dwords })
}

/// The image of what each probe sees in every direction, which a [`Reader`]
/// takes reflected light from (smoke and dust have no other light of the
/// cache): not a view of its table but a slot of the view heap, by its number
/// in the frame's constants. The programs that fill the image trace rays.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Looks {
    pub(crate) slot: u32,
    /// Its size in texels.
    pub(crate) size: [u32; 2],
}

/// In the frame's constants: one over the image's width and height, its slot,
/// and the texels of a probe's side without the border of one around it.
const LOOKS_SIZE: usize = 0x550;
const LOOKS_SLOT: usize = 0x568;
const LOOKS_SIDE: usize = 0x588;

/// [`Looks`] by the frame's constants `word` reads, if they are of an image
/// of [`COLUMNS`] probes a row.
pub(crate) fn looks(word: impl Fn(usize) -> u32) -> Option<Looks> {
    let size = [word(LOOKS_SIZE), word(LOOKS_SIZE + 4)].map(|v| (1.0 / f32::from_bits(v)).round());
    if !size.iter().all(|v| (1.0..=16384.0).contains(v)) {
        return None;
    }
    let size = size.map(|v| v as u32);
    (word(LOOKS_SIDE).checked_add(2)?.checked_mul(COLUMNS)? == size[0]).then(|| Looks { slot: word(LOOKS_SLOT), size })
}

/// What cell `i` says for a draw in `room`: a probe, in that room.
/// Of eight cells around a point half have each parity, so where the room is
/// not known every other cell says outside and the rest some room. What may
/// be in a room or not gets the light around the camera, never the open's as
/// such: smoke in a bar glowed with the light of the sky.
fn cell(room: u32, i: usize) -> u32 {
    match room & UNKNOWN_ROOM {
        VEHICLE => 1 << 31 | OPEN,
        ANY_ROOM => HERE,
        UNKNOWN_ROOM if i & 1 == 0 => HERE,
        UNKNOWN_ROOM => 1 << 17 | ROOMS,
        room => match room & 0xfff {
            0 => OPEN,
            room => room << 17 | ROOMS,
        },
    }
}

/// Whether the probe has been written.
static LENT: AtomicBool = AtomicBool::new(false);

/// What a [`Reader`] is lent in place of the title's cache.
pub(crate) struct Lent {
    pub(crate) probe: ID3D12Resource,
    pub(crate) probe_bytes: u64,
    pub(crate) sight: ID3D12Resource,
    /// What the probes see, in place of the image of [`Looks`].
    pub(crate) looks: ID3D12Resource,
}

/// The probes and their sight, once the estimate has given it light.
pub(crate) fn lent() -> Option<Lent> {
    if !LENT.load(Ordering::Relaxed) {
        return None;
    }
    let pass = pass()?;
    Some(Lent {
        probe: pass.probe.clone(),
        probe_bytes: PROBE_BYTES,
        sight: pass.sight.clone(),
        looks: pass.looks.clone(),
    })
}

/// Cells (a multiple of two) that all have a probe lent, in `room`. The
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
    rooms.push((room, count, buffer.clone()));
    Some((buffer, count as u32))
}

/// Places of the title's map of the light in the open and what its readers
/// need with it, in the table all `CS_ScreenProbes_*` have at slot 0: the map
/// and the frame's constants (a structure of [`FRAME_BYTES`]); the exposure;
/// the stencil plane (bit 3 of its second channel: inside a room).
pub(crate) const FAR_MAP: u32 = 552;
pub(crate) const FRAME: u32 = 224;
pub(crate) const FRAME_BYTES: u64 = 2044;
pub(crate) const FAR_EXPOSURE: u32 = 184;
pub(crate) const STENCIL: u32 = 464;
/// In the frame's constants: where the map lies (offset and scale of a place
/// relative to the camera), then at 0x7e0 the light the title adds in rooms.
pub(crate) const FRAME_MAP: u64 = 0x7cc;
/// By register, at slot 1 of the resolve: the camera (a structure of 288
/// bytes), the surfaces' normals, and the probes' constants, with the
/// distances of the rooms' light from [`ROOM_LIGHT`] on.
pub(crate) const CAMERA: u32 = 16;
pub(crate) const NORMALS: u32 = 397;
pub(crate) const PROBE_CONSTANTS: u32 = 3;
pub(crate) const ROOM_LIGHT: u64 = 0x1a0;

/// The table last noted and the frame it was for.
static NOTED: Mutex<(u64, u64)> = Mutex::new((0, u64::MAX));

/// The frame's table (slot 0) of a program left out that reads the map.
pub(crate) fn note_table(table: u64) {
    *NOTED.lock().unwrap_or_else(|e| e.into_inner()) = (table, crate::queue::presented());
}

/// That table, if it is of this frame.
pub(crate) fn noted_table() -> Option<u64> {
    let (table, frame) = *NOTED.lock().unwrap_or_else(|e| e.into_inner());
    (frame == crate::queue::presented()).then_some(table)
}

/// A texture of [`Far`]: the title's view of it (a test's: all of a texture).
#[derive(Debug)]
pub(crate) enum Seen {
    Title(crate::descriptor::View),
    #[cfg(test)]
    Whole(ID3D12Resource),
}

/// The title's own light of the open, for the resolve to take.
pub(crate) struct Far {
    /// The title's views of the map, the stencil plane and the normals.
    pub(crate) views: [Seen; 3],
    /// Host addresses: the frame's constants from [`FRAME_MAP`] on, the
    /// camera, the exposure, and the probes' constants from [`ROOM_LIGHT`] on
    /// (none: the title's light in rooms is left out).
    pub(crate) frame: u64,
    pub(crate) camera: u64,
    pub(crate) exposure: u64,
    pub(crate) room_light: Option<u64>,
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

/// The share of the estimate the light takes, and reflections'. Not above 1:
/// the picture the estimate is worked out from has this light in it, so that
/// it has every bounce already, and with more it feeds itself.
const SHARE: f32 = 1.0;
const REFLECTED: f32 = 1.0;
/// Half the picture's height at a distance of 1, as the passes take it.
const TAN_Y: f32 = 0.45;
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

/// The frame, the image and the scene's depth the miss programs' stand-in
/// last wrote by, for each kind of surfaces.
static MISSED: Mutex<[(u64, usize, usize); 2]> = Mutex::new([(u64::MAX, 0, 0); 2]);

fn missed_by(image: &ID3D12Resource, depth: &ID3D12Resource) -> (u64, usize, usize) {
    (crate::queue::presented(), image.as_raw() as usize, depth.as_raw() as usize)
}

/// Whether this frame's reflections off `surfaces` in `image` have the
/// estimate already: the title has two miss programs and may run both.
pub(crate) fn missed_already(surfaces: u32, image: &ID3D12Resource, depth: &ID3D12Resource) -> bool {
    MISSED.lock().unwrap_or_else(|e| e.into_inner())[surfaces as usize & 1] == missed_by(image, depth)
}

/// Says that they have it.
pub(crate) fn note_missed(surfaces: u32, image: &ID3D12Resource, depth: &ID3D12Resource) {
    MISSED.lock().unwrap_or_else(|e| e.into_inner())[surfaces as usize & 1] = missed_by(image, depth);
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
    float follow;
    // Bit 0: the title's map of the light in the open is there; bit 1: the
    // light it adds in rooms is; bit 2: the frame's exposure is.
    uint has;
};
Texture2D<float> depth : register(t0);
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are (the fourth: the distance squared, negative for
// a cell of the open), then the slow mean without exposure (the fourth: 1
// for a mean of all cells, 2 for one of rooms'), and last, as the title's
// probes have light, the mean of the open's and of that around the camera.
RWStructuredBuffer<float4> cells : register(u1);
#define MEAN (2 * CELLS + 1)
#define MEAN_OPEN (2 * CELLS + 2)
#define MEAN_HERE (2 * CELLS + 3)
// Eight a point: red, green and blue, each a mean and a direction; then 1 for
// a point in the open, and how far it is. Of a point in a room the three are
// the room's light; then come the open's red, green and blue as it sees them, and the share of what
// is around it that the open is, each a sum and a direction.
#define POINT 8
RWStructuredBuffer<float4> points : register(u2);
// How much of such a sum falls on a surface of normal `n`: none from behind it.
float facing(float4 s, float3 n) { return 1.7 * max(dot(s.xyz, n) + 0.3 * s.w, 0.0); }
// A room's light `found` with the open's along `n` in its part of it.
float3 with_open(float3 found, float4 red, float4 green, float4 blue, float4 share, float3 n) {
    float3 of_open = float3(facing(red, n), facing(green, n), facing(blue, n));
    // Never more than all of what is around: with more a room feeds itself.
    float part = facing(share, n);
    return found * (1.0 - min(part, 1.0)) + of_open / max(part, 1.0);
}
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

// Whether a channel is infinite or no number, by its bits: Wine's compiler has no `isinf`.
bool broken(float3 c) { return any((asuint(c) & 0x7f800000u) == 0x7f800000u); }

// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen(int2 p, float2 size) {
    // One of the title's copies has a flag in the sign ([`SCENE_DEPTHS`]).
    float d = abs(depth.Load(int3(clamp(p, int2(0, 0), int2(size) - 1), 0)));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);
}

#if defined(FAR) || defined(KEEP)
// The frame's exposure: in y what the picture's light is multiplied by, in z
// what a reader of the world's cache or of the map multiplies a probe by.
StructuredBuffer<float4> exposure : register(t2);
#endif

#ifdef FAR
StructuredBuffer<float> frame : register(t3);
StructuredBuffer<float> camera : register(t4);
StructuredBuffer<float> room_light : register(t5);
Texture2DArray<float4> far_map : register(t6);
Texture2D<uint2> stencil : register(t7);
Texture2D<float4> normals : register(t8);
static const float PI = 3.14159265;

bool open_at(int2 p) { return (has & 1) != 0 && (stencil.Load(int3(p, 0)).y & 8) == 0; }

// The camera's axes in the world (z up), as the place on the picture (-1 to
// 1, up positive) and the distance take them.
float3 axis_x() { return float3(camera[4], camera[7], camera[10]); }
float3 axis_y() { return float3(camera[5], camera[8], camera[11]); }
float3 axis_z() { return float3(camera[6], camera[9], camera[12]); }

// The point seen at a texel, in the world's axes from the camera.
float3 from_camera(int2 p, float2 size) {
    float z = camera[2] / (camera[3] + 1.0 - depth.Load(int3(p, 0)));
    float2 ndc = (float2(p) + 0.5) / size * 2.0 - 1.0;
    return z * (axis_x() * ndc.x - axis_y() * ndc.y + axis_z());
}

struct Probe { float4 c[7]; };
// The map at a place relative to the camera.
Probe far_at(float2 place) {
    uint w, h, layers;
    far_map.GetDimensions(w, h, layers);
    float2 size = float2(w, h);
    float2 at = clamp((place * frame[2] + float2(frame[0], frame[1])) * size - 0.5, 0.0, size - 1.0);
    int2 a = int2(floor(at));
    int2 b = min(a + 1, int2(size) - 1);
    float2 f = at - float2(a);
    Probe found;
    for (int k = 0; k < 7; k++) {
        float4 c = lerp(lerp(far_map.Load(int4(a, k, 0)), far_map.Load(int4(b.x, a.y, k, 0)), f.x),
                        lerp(far_map.Load(int4(a.x, b.y, k, 0)), far_map.Load(int4(b, k, 0)), f.x), f.y);
        found.c[k] = any((asuint(c) & 0x7f800000u) == 0x7f800000u) ? 0.0 : c;
    }
    return found;
}
// What falls on a surface of normal `n`, as the title's resolves work it out
// of such a probe: the first three coefficients are the mean's, then those
// of x, y, z, xz, yz, xy by colour, and of z squared.
float3 falls(Probe p, float3 n) {
    float3 m = 0.886227 * p.c[0].rgb;
    m += 1.023328 * n.x * float3(p.c[0].w, p.c[1].w, p.c[2].w);
    m += 1.023328 * n.y * p.c[1].rgb;
    m += 1.023328 * n.z * p.c[2].rgb;
    // The three products as one: written one by one, Wine's compiler takes
    // the first (x and z) for the second (y and z) too.
    float3 two = n.xyx * n.zzy * 0.858086;
    m += two.x * p.c[3].rgb;
    m += two.y * p.c[4].rgb;
    m += two.z * p.c[5].rgb;
    m += 0.429043 * (n.x * n.x - n.y * n.y) * float3(p.c[3].w, p.c[4].w, p.c[5].w);
    m += (0.743125 * n.z * n.z - 0.247708) * p.c[6].rgb;
    return max(m, 0.0);
}
#endif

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
    // The rooms' cells, by where the frame before had them; all of them while
    // no room has been seen.
    float3 sum = 0, rooms = 0;
    float count = 0;
    // Sixteen at a time: one by one, the card waits for each. (Without
    // `loop` the compiler unrolls all of it: 150 times the code.)
    [loop] for (uint i = 0; i < CELLS; i += 16) {
        [unroll] for (uint k = 0; k < 16; k++) {
            float3 c = cells[i + k].rgb;
            float of_room = cells[CELLS + 1 + i + k].w >= 0.0 ? 1.0 : 0.0;
            sum += c;
            rooms += c * of_room;
            count += of_room;
        }
    }
    float4 was = cells[MEAN];
    bool room = follow < 1.0 && count >= CELLS / 50;
    bool of_rooms = follow < 1.0 && was.a > 1.5;
    float3 now = room ? rooms / count : sum / CELLS;
    // Without the exposure, so that its changes are none of the light's.
    float y = (has & 4) != 0 && exposure[0].y > 0.0 ? exposure[0].y : 1.0;
    now /= y;
    // `follow` is 1 for the first mean: the buffer is new and its contents
    // undefined, so the mean before is not read at all.
    // A room's mean takes the place of one of all cells at once, and stays
    // while no room is in view.
    float3 kept = follow < 1.0 && was.a > 0.0 && room == of_rooms ? lerp(was.rgb, now, follow) : now;
    if (of_rooms && !room) kept = was.rgb;
    cells[MEAN] = float4(kept, room || of_rooms ? 2.0 : 1.0);
    cells[CELLS] = float4(kept * y, 1.0);
}
#endif

#ifdef LEND
// The probes as the readers load them (56 bytes: halves, nine coefficients of
// three colours, the mean first), by their places in the cache.
#define PROBE 14
#define OPEN 0
#define HERE (64 * PROBE)
#define ROOMS (127 * PROBE)
RWStructuredBuffer<uint> probe : register(u6);
// How far the probe sees in every direction.
RWTexture2D<float> sight : register(u3);
// What the probes see, the same in every direction: a texel each for the
// first, the middle and the last of a row's. A reader asks at the probe's
// place in the row, over the row's length.
RWTexture2D<float4> looks : register(u4);
// The bits of a half next to `v` towards 0, 0 for one too small to matter.
uint half_of(float v) {
    if (!(abs(v) >= 6.2e-5)) return 0;
    uint bits = asuint(min(abs(v), 65504.0));
    return (((bits >> 23) - 112) << 10) | ((bits >> 13) & 0x3ff) | (v < 0.0 ? 0x8000 : 0);
}
// The rooms' light as a probe has it: without the exposure its reader gives it.
float3 rooms_light() {
    float z = exposure[0].z;
    return z > 0.0 ? cells[MEAN].rgb * level / z : 0.0;
}
// A reader takes 0.886 of the mean's coefficient for the light that falls on
// a surface: pi times the mean.
static const float COEFFICIENT = 3.14159265 / 0.886227;
void even(uint at, float3 light) {
    float3 c = light * COEFFICIENT;
    probe[at] = half_of(c.r) | (half_of(c.g) << 16);
    probe[at + 1] = half_of(c.b);
    for (uint k = 2; k < PROBE; k++) probe[at + k] = 0;
}
[numthreads(1, 1, 1)]
void lend() {
    float3 rooms = rooms_light();
    even(ROOMS, rooms);
    // Until the resolve has the map's ([`Far`]), the others are the same.
    if (fresh > 0.0) {
        even(OPEN, rooms);
        even(HERE, rooms);
        cells[MEAN_OPEN] = float4(rooms, 1.0);
        cells[MEAN_HERE] = float4(rooms, 1.0);
    }
    sight[uint2(0, 0)] = 65504.0;
    looks[uint2(0, 0)] = float4(min(cells[MEAN_OPEN].rgb, 65504.0), 1.0);
    looks[uint2(1, 0)] = float4(min(cells[MEAN_HERE].rgb, 65504.0), 1.0);
    looks[uint2(2, 0)] = float4(min(rooms, 65504.0), 1.0);
}
#ifdef FAR
// The map where the camera is: its seven texels are a probe as it is. Around
// the camera it is the rooms' light once half of what is seen is of rooms.
[numthreads(1, 1, 1)]
void lend_far() {
    Probe p = far_at(0.0);
    uint count = 0;
    [loop] for (uint i = 0; i < CELLS; i += 16) {
        [unroll] for (uint k = 0; k < 16; k++) count += cells[CELLS + 1 + i + k].w >= 0.0 ? 1 : 0;
    }
    float inside = saturate(4.0 * float(count) / float(CELLS) - 1.0);
    float3 rooms = rooms_light();
    float3 open = max(p.c[0].rgb, 0.0) / COEFFICIENT;
    cells[MEAN_OPEN] = float4(open, 1.0);
    cells[MEAN_HERE] = float4(lerp(open, rooms, inside), 1.0);
    for (uint k = 0; k < 7; k++) {
        float4 c = p.c[k];
        probe[OPEN + 2 * k] = half_of(c.r) | (half_of(c.g) << 16);
        probe[OPEN + 2 * k + 1] = half_of(c.b) | (k < 6 ? half_of(c.a) << 16 : 0);
        c *= 1.0 - inside;
        if (k == 0) c.rgb += rooms * COEFFICIENT * inside;
        probe[HERE + 2 * k] = half_of(c.r) | (half_of(c.g) << 16);
        probe[HERE + 2 * k + 1] = half_of(c.b) | (k < 6 ? half_of(c.a) << 16 : 0);
    }
}
#endif
#endif

#ifdef PLACE
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    int2 texel = int2((float2(at.xy) + 0.5) * size / float2(CX, CY));
    float3 p = seen(texel, size);
    float far_off = p.z * p.z;
#ifdef FAR
    if (open_at(texel)) far_off = -far_off;
#endif
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, far_off);
}
#endif

#ifdef GATHER
[numthreads(8, 8, 1)]
void gather(uint3 at : SV_DispatchThreadID) {
    // (A group fills one of the card's waves; the last groups reach past the points.)
    if (at.y >= PY) return;
    float2 size = float2(width, height);
    int2 texel = int2((float2(at.xy) + 0.5) * size / float2(PX, PY));
    uint at0 = (at.y * PX + at.x) * POINT;
#ifdef FAR
    if (open_at(texel)) {
        // The map's light as a mean and a direction in the camera's axes.
        Probe o = far_at(from_camera(texel, size).xy);
        float by = exposure[0].y * exposure[0].z;
        float3x3 axes = float3x3(normalize(axis_x()), normalize(axis_y()), normalize(axis_z()));
        float3 mean = max(o.c[0].rgb, 0.0) * (0.282095 * by);
        float to = 0.271442 * by;
        points[at0] = float4(mul(axes, float3(o.c[0].w, o.c[1].r, o.c[2].r)) * to, mean.r);
        points[at0 + 1] = float4(mul(axes, float3(o.c[1].w, o.c[1].g, o.c[2].g)) * to, mean.g);
        points[at0 + 2] = float4(mul(axes, float3(o.c[2].w, o.c[1].b, o.c[2].b)) * to, mean.b);
        points[at0 + 3] = float4(1.0, seen(texel, size).z, 0.0, 0.0);
        for (uint k = 4; k < POINT; k++) points[at0 + k] = 0.0;
        return;
    }
#endif
    float3 p = seen(texel, size);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    // A little of the mean, for a point that sees nothing of its room.
    float whole = 1e-3;
    float3 toward = 0, light = cells[CELLS].rgb * whole, red = 0, green = 0, blue = 0;
    float4 out_red = 0, out_green = 0, out_blue = 0, out_share = 0;
    for (uint i = 0; i < CELLS; i++) {
        float4 c = cells[CELLS + 1 + i];
        float3 L = cells[i].rgb;
        float3 d = c.xyz - p;
        float dd = dot(d, d);
        float w = abs(c.w) / (dd + r2);
        float3 dir = d * (w * rsqrt(dd + 0.25 * r2));
        [branch] if (c.w < 0.0) {
            out_share += float4(dir, w);
            out_red += float4(dir, w) * L.r;
            out_green += float4(dir, w) * L.g;
            out_blue += float4(dir, w) * L.b;
        } else {
            whole += w;
            toward += dir;
            light += w * L;
            red += L.r * dir;
            green += L.g * dir;
            blue += L.b * dir;
        }
    }
    float all = whole + out_share.w;
    points[at0 + 4] = out_red / all;
    points[at0 + 5] = out_green / all;
    points[at0 + 6] = out_blue / all;
    points[at0 + 7] = out_share / all;
    light /= whole;
    toward /= whole;
    points[at0 + 3] = float4(0.0, p.z, 0.0, 0.0);
    points[at0] = float4(red / whole - light.r * toward, light.r);
    points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
    points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
}
#endif

#ifdef AIR
// The reflections before the title puts the air into them, and how far each
// ray went (below 0: it found nothing).
RWTexture2D<float3> reflected : register(u0);
RWTexture2D<float3> before : register(u3);
Texture2D<float> went : register(t1);
[numthreads(8, 8, 1)]
void save_light(uint3 at : SV_DispatchThreadID) { before[at.xy] = reflected[at.xy]; }
[numthreads(8, 8, 1)]
void put_back(uint3 at : SV_DispatchThreadID) {
    if (went.Load(int3(at.xy, 0)) < 0.0) reflected[at.xy] = before[at.xy];
}
#endif

#ifdef HAZE
// The title's volume of light in the air, a probe's mean coefficient in every
// cell, and where the light comes from; its grid ([`HAZE_GRID`]).
RWTexture3D<float4> hazed : register(u0);
RWTexture3D<float4> toward : register(u3);
StructuredBuffer<uint> grid : register(t3);
// A coarse grid over the same space: the light of the room around, times how
// much of a room the place is in, which is the fourth.
#define COARSE uint3(16, 9, 16)
#define coarse points
static const float COEFFICIENT = 3.14159265 / 0.886227;
[numthreads(4, 3, 4)]
void around(uint3 at : SV_DispatchThreadID) {
    float3 part = (float3(at) + 0.5) / float3(COARSE);
    float z = asfloat(grid[3]) * (exp2(asfloat(grid[4]) * part.z * float(grid[2])) - 1.0);
    float3 p = float3((part.x * 2.0 - 1.0) * tan_y * float(width) / float(height), (1.0 - part.y * 2.0) * tan_y, 1.0) * z;
    float r2 = 0.25 + 0.0025 * z * z;
    float3 light = 0;
    float room = 0, open = 0;
    // Every other cell of a row, the others in the next.
    for (uint j = 0; j < CELLS / 2; j++) {
        uint i = 2 * j + (j / (CX / 2) & 1);
        float4 c = cells[CELLS + 1 + i];
        float3 d = c.xyz - p;
        float w = abs(c.w) / (dot(d, d) + r2);
        if (c.w < 0.0) { open += w; continue; }
        room += w;
        light += w * cells[i].rgb;
    }
    light /= max(room, 1e-9);
    // Half of what is around the air is behind the camera: the slow mean's.
    if (cells[MEAN].a > 1.5) light = lerp(light, cells[CELLS].rgb, 0.5);
    float inside = saturate(4.0 * room / max(room + open, 1e-9) - 1.0);
    coarse[(at.z * COARSE.y + at.y) * COARSE.x + at.x] = float4(light * (level * COEFFICIENT), 1.0) * inside;
}
[numthreads(4, 4, 4)]
void fill(uint3 at : SV_DispatchThreadID) {
    uint3 size = uint3(grid[0], grid[1], grid[2]);
    if (any(at >= size)) return;
    float3 g = (float3(at) + 0.5) / float3(size) * float3(COARSE) - 0.5;
    int3 g0 = int3(floor(g));
    float3 f = g - float3(g0);
    float4 room = 0;
    for (int k = 0; k < 8; k++) {
        int3 o = int3(k & 1, k >> 1 & 1, k >> 2);
        uint3 q = uint3(clamp(g0 + o, int3(0, 0, 0), int3(COARSE) - 1));
        float3 b = lerp(1.0 - f, f, float3(o));
        room += b.x * b.y * b.z * coarse[(q.z * COARSE.y + q.y) * COARSE.x + q.x];
    }
    if (room.a <= 0.0 || broken(room.rgb)) return;
    float4 from = toward[at];
    if ((uint(from.a * 255.0 + 0.5) & 1) != 0) return;
    float3 was = hazed[at].rgb;
    float3 light = (broken(was) ? 0.0 : was * (1.0 - room.a)) + room.rgb;
    // The fourth is the red once more, as the title writes it.
    hazed[at] = light.rgbr;
    toward[at] = float4(lerp(from.rgb, 0.5, room.a), from.a);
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
    float4 sr = 0, sg = 0, sb = 0, open_r = 0, open_g = 0, open_b = 0, open_s = 0;
    float sum = 0, out_there = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen(int2((float2(q) + 0.5) * size / float2(PX, PY)), size).z;
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * POINT;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        open_r += wgt * points[at0 + 4];
        open_g += wgt * points[at0 + 5];
        open_b += wgt * points[at0 + 6];
        open_s += wgt * points[at0 + 7];
        out_there += wgt * points[at0 + 3].x;
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2 * (1.0 - out_there / sum));
    found = with_open(found, open_r / sum, open_g / sum, open_b / sum, open_s / sum, ray) * level;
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
    return lerp(found, cells[CELLS].rgb, 0.2);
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
    bool thin = (flags.Load(int3(p, 0)).y & 8) != 0;
#ifdef FAR
    if (open_at(p)) {
        // In the open: the title's own light there, by the surface's normal.
        Probe o = far_at(from_camera(p, size).xy);
        uint4 raw = uint4(normals.Load(int3(p, 0)) * 255.0 + 0.5);
        uint bits = raw.x | (raw.y << 8) | (raw.z << 16);
        float3 m = float3(float2(bits & 0xfff, bits >> 12) / 2047.5 - 1.0, 0.0);
        m.z = 1.0 - abs(m.x) - abs(m.y);
        float fold = saturate(-m.z);
        m.x += m.x >= 0.0 ? -fold : fold;
        m.y += m.y >= 0.0 ? -fold : fold;
        m = normalize(m);
        float by = exposure[0].y * exposure[0].z / PI;
        light[p] = form(falls(o, m) * by * open);
        through[p] = form(thin ? falls(o, -m) * by : 0.0);
        return;
    }
#endif
    // Between the four points around, those at its own depth first; which
    // four is dithered a little.
    float2 g = (float2(p) + 0.5) / size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0, open_r = 0, open_g = 0, open_b = 0, open_s = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        uint at0 = (q.y * PX + q.x) * POINT;
        float4 of_point = points[at0 + 3];
        float w = (b.x * b.y + 1e-3) / (0.02 + abs(of_point.y - c.z) / c.z);
        // In a room, next to a door: the room's points first.
        w *= of_point.x > 0.0 ? 0.02 : 1.0;
        sr += w * points[at0];
        sg += w * points[at0 + 1];
        sb += w * points[at0 + 2];
        float4 share = points[at0 + 7];
        open_s += w * share;
        // (Where none of the open is seen its light is none.)
        [branch] if (share.w > 0.0) {
            open_r += w * points[at0 + 4];
            open_g += w * points[at0 + 5];
            open_b += w * points[at0 + 6];
        }
        sum += w;
    }
    sr /= sum; sg /= sum; sb /= sum;
    open_r /= sum; open_g /= sum; open_b /= sum; open_s /= sum;
    float3 room = 0;
#ifdef FAR
    if ((has & 3) == 3) {
        // The light the title's final gather adds in rooms, by distance.
        float a = saturate(c.z * room_light[0] + room_light[1]);
        float b = saturate(c.z * room_light[2] + room_light[3]);
        room = max(float3(frame[5], frame[6], frame[7]), 0.0) * (lerp(a, b, room_light[14]) * exposure[0].y);
        room = broken(room) ? 0.0 : room;
    }
#endif
    float3 front = with_open(along(sr, sg, sb, n), open_r, open_g, open_b, open_s, n) * level;
    float3 behind = 0;
    [branch] if (thin) behind = with_open(along(sr, sg, sb, -n), open_r, open_g, open_b, open_s, -n) * level;
    light[p] = form(((broken(front) ? 0.0 : front) + room) * open);
    through[p] = form(thin && !broken(behind) ? behind : 0.0);
}
#endif
"#;

/// Bytes of the cells' buffer and of the points'.
const CELLS: u64 = 64 * 36;
const CELL_BYTES: u64 = (2 * CELLS + 4) * 16;
const POINT_BYTES: u64 = 80 * 45 * 128;
/// Of the coarse grid of rooms' light in the air ([`Haze`]).
const COARSE_BYTES: u64 = 16 * 9 * 16 * 16;
/// Bytes of the buffer of the probes lent.
const PROBE_BYTES: u64 = COLUMNS as u64 * 56;
/// The views of one use: t0, t1, then u0, u3, u4, u5, then t6, t7, t8.
const VIEWS: u32 = 9;
/// Uses the heap has room for before the first is written over: far more
/// than the frames in flight make (4 a frame).
const USES: u32 = 256;

struct Pass {
    root: ID3D12RootSignature,
    keep: ID3D12PipelineState,
    mean: ID3D12PipelineState,
    lend: ID3D12PipelineState,
    lend_far: ID3D12PipelineState,
    /// Without the title's light of the open ([`Far`]), and with it.
    place: [ID3D12PipelineState; 2],
    /// The same.
    gather: [ID3D12PipelineState; 2],
    /// The same, each with the packed images and with those of floats.
    raise: [[ID3D12PipelineState; 2]; 2],
    reflect: ID3D12PipelineState,
    /// The same for see-through surfaces, their depth as integers or floats.
    sky: [ID3D12PipelineState; 2],
    /// Around the program of the air: keeps the reflections, puts them back.
    air: [ID3D12PipelineState; 2],
    /// The rooms' light in the air: the coarse grid, and the title's volume.
    haze: [ID3D12PipelineState; 2],
    cells: ID3D12Resource,
    points: ID3D12Resource,
    coarse: ID3D12Resource,
    /// The probes lent ([`lent`]), their sight, of one texel, and what they
    /// see, of three.
    probe: ID3D12Resource,
    sight: ID3D12Resource,
    looks: ID3D12Resource,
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
        range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 6),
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
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 3),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 4),
            root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 5),
        ],
    )
}

/// A texture of the layer's own, as for what the probes lent see. Used by
/// programs of lists of any queue, so in no state of its own.
fn image(device: &ID3D12Device, width: u64, height: u32, format: DXGI_FORMAT) -> windows::core::Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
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
    let lend = pipeline(&["LEND", "KEEP"], s!("lend"))?;
    let lend_far = pipeline(&["LEND", "FAR"], s!("lend_far"))?;
    let place = [pipeline(&["PLACE"], s!("place"))?, pipeline(&["PLACE", "FAR"], s!("place"))?];
    let gather = [pipeline(&["GATHER"], s!("gather"))?, pipeline(&["GATHER", "FAR"], s!("gather"))?];
    let raise = [
        [pipeline(&["RAISE", "PACKED"], s!("raise"))?, pipeline(&["RAISE"], s!("raise"))?],
        [pipeline(&["RAISE", "PACKED", "FAR"], s!("raise"))?, pipeline(&["RAISE", "FAR"], s!("raise"))?],
    ];
    let reflect = pipeline(&["REFLECT"], s!("reflect_light"))?;
    let sky = [
        pipeline(&["REFLECT", "SKY"], s!("reflect_light"))?,
        pipeline(&["REFLECT", "SKY", "FLOATS"], s!("reflect_light"))?,
    ];
    let air = [pipeline(&["AIR"], s!("save_light"))?, pipeline(&["AIR"], s!("put_back"))?];
    let haze = [pipeline(&["HAZE"], s!("around"))?, pipeline(&["HAZE"], s!("fill"))?];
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
        lend_far,
        place,
        gather,
        raise,
        reflect,
        sky,
        air,
        haze,
        cells: made(CELL_BYTES)?,
        points: made(POINT_BYTES)?,
        coarse: made(COARSE_BYTES)?,
        probe: made(PROBE_BYTES)?,
        sight: image(device, 1, 1, DXGI_FORMAT_R32_FLOAT)?,
        looks: image(device, 3, 1, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
        views,
        cpu,
        gpu,
        step,
        next: AtomicU32::new(0),
    })
}

/// The passes, made when first asked for: by a drawing thread of the title's,
/// whose stack of 1 MB is not for a compiler's and a driver's recursion. Wine
/// ends a thread that runs out of stack without a word, and the others would
/// wait for the passes for good: so they are made on a thread with room.
fn pass() -> Option<&'static Pass> {
    const STACK: usize = 16 << 20;
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let host = host()?;
        let all = || {
            make(&host.device, |bytes| host.uav_buffer(crate::hostmem::Pool::RayTracing, bytes))
                .inspect_err(|e| tracing::error!(error = %e, "ray tracing off: the estimate's passes could not be made"))
                .ok()
        };
        std::thread::scope(|scope| {
            let maker = std::thread::Builder::new().name("larp-estimate".into()).stack_size(STACK).spawn_scoped(scope, all);
            maker.map_or_else(|_| all(), |maker| maker.join().ok().flatten())
        })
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
        /// The title's light of the open; none: the estimate everywhere.
        far: Option<Far>,
    },
    Miss { depth: ID3D12Resource, image: ID3D12Resource },
    /// The light of see-through surfaces, with their own depth and what is
    /// asked for each texel.
    Sky { depth: ID3D12Resource, surface: ID3D12Resource, asked: ID3D12Resource, image: ID3D12Resource },
    /// The reflections before the air is put into them, kept in `before`
    /// ([`before_air`]).
    Save { image: ID3D12Resource, before: ID3D12Resource },
    /// And put back after it where `went` is below 0.
    PutBack { image: ID3D12Resource, before: ID3D12Resource, went: Seen },
}

/// A texture to keep `of`'s texels in between two programs of one list.
pub(crate) fn before_air(of: &ID3D12Resource) -> Option<ID3D12Resource> {
    struct Kept(Vec<ID3D12Resource>);
    // SAFETY: D3D12 resources are free-threaded.
    unsafe impl Send for Kept {}
    static KEPT: Mutex<Kept> = Mutex::new(Kept(Vec::new()));
    // SAFETY: live resources.
    let shape = |r: &ID3D12Resource| unsafe {
        let d = r.GetDesc();
        (d.Width, d.Height, d.Format)
    };
    let wanted = shape(of);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = kept.0.iter().find(|r| shape(r) == wanted) {
        return Some(found.clone());
    }
    let made = image(&host()?.device, wanted.0, wanted.1, wanted.2)
        .inspect_err(|e| once!(error = %e, "ray tracing off: no texture to keep the reflections in"))
        .ok()?;
    // A change of the render size leaves the old ones to the lists in flight.
    if kept.0.len() >= 4 {
        kept.0.remove(0);
    }
    kept.0.push(made.clone());
    Some(made)
}

/// Whether the slow mean has been written.
static KEPT: AtomicBool = AtomicBool::new(false);

/// Records the estimate's part for `work` in `list`. It sets a view heap, a
/// compute root signature and pipelines of its own; false if it recorded
/// nothing.
pub(crate) fn record(list: &HostList, work: &Work) -> bool {
    let (Some(pass), Some(host)) = (pass(), host()) else {
        return false;
    };
    let none = [None, None, None, None];
    let (which, level, depth, flags, images) = match work {
        Work::Radiance { image, .. } => (0, SHARE, None, None, [Some(image), Some(&pass.sight), Some(&pass.looks), None]),
        Work::Resolve { depth, flags, images, .. } => {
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
        Work::Save { image, before } => (4, 0.0, None, None, [Some(image), Some(before), None, None]),
        Work::PutBack { image, before, .. } => (5, 0.0, None, None, [Some(image), Some(before), None, None]),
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
    static SAID: Mutex<[bool; 6]> = Mutex::new([false; 6]);
    if !std::mem::replace(&mut SAID.lock().unwrap_or_else(|e| e.into_inner())[which], true) {
        tracing::info!(
            what = [
                "keeps the light of the frame",
                "writes the indirect light",
                "writes the reflected light",
                "writes see-through surfaces' reflected light",
                "keeps the reflections before the air is put into them",
                "puts back the reflections whose rays found nothing",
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
    for (to, v) in words.iter_mut().zip([level, 0.0, SHADE[0], SHADE[1], 0.1, TAN_Y]) {
        *to = f32::to_bits(v);
    }
    let size = seen.map_or([of.Width as u32, of.Height], |d| [d.Width as u32, d.Height]);
    words[6] = size[0];
    words[7] = size[1];
    // The first mean is all of the frame's: the buffer before it is new.
    let follow = if which == 0 && !KEPT.swap(true, Ordering::Relaxed) { 1.0f32 } else { 0.04 };
    words[8] = follow.to_bits();
    let exposure = match work {
        Work::Radiance { exposure, .. } => *exposure,
        _ => None,
    };
    if exposure.is_some() && !LENT.load(Ordering::Relaxed) {
        words[1] = 1.0f32.to_bits();
    }
    // The title's views of what the open's light takes, made in our heap.
    let mut far = match work {
        Work::Resolve { far, .. } => far.as_ref(),
        _ => None,
    };
    if let Some(of) = far {
        for (i, view) in of.views.iter().enumerate() {
            let made = match view {
                Seen::Title(view) => crate::descriptor::host::title_view(view, cpu(6 + i as u32)),
                #[cfg(test)]
                Seen::Whole(texture) => {
                    // SAFETY: a slot of our heap and a live texture.
                    unsafe { host.device.CreateShaderResourceView(texture, None, cpu(6 + i as u32)) };
                    Some(texture.clone())
                }
            };
            match made {
                Some(resource) => list.keep(&resource),
                None => {
                    once!(which = i, view = ?view, "ray tracing off: a view of the title's light of the open could not be made, the estimate stands for it");
                    far = None;
                    break;
                }
            }
        }
    }
    let has = u32::from(far.is_some())
        | u32::from(far.is_some_and(|f| f.room_light.is_some())) << 1
        | u32::from(exposure.is_some()) << 2;
    words[9] = has;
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
            "layer: light estimate, reflections kept",
            "layer: light estimate, reflections put back",
        ][which]
            .into()
    });
    let l = &list.list();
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
        if let Work::PutBack { went, .. } = work {
            match went {
                Seen::Title(view) => match crate::descriptor::host::title_view(view, cpu(1)) {
                    Some(resource) => list.keep(&resource),
                    None => {
                        once!(view = ?view, "ray tracing off: no view of how far reflections' rays went, the fog stays in them");
                        return false;
                    }
                },
                #[cfg(test)]
                Seen::Whole(texture) => {
                    host.device.CreateShaderResourceView(texture, None, cpu(1));
                    list.keep(texture);
                }
            }
        }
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
        // What a use has not is not read ([`has`]), but a view has to be there.
        let none = pass.cells.GetGPUVirtualAddress();
        let exposed = exposure.or(far.map(|f| f.exposure)).unwrap_or(none);
        l.SetComputeRootShaderResourceView(4, exposed);
        l.SetComputeRootUnorderedAccessView(5, pass.probe.GetGPUVirtualAddress());
        l.SetComputeRootShaderResourceView(6, far.map_or(none, |f| f.frame));
        l.SetComputeRootShaderResourceView(7, far.map_or(none, |f| f.camera));
        l.SetComputeRootShaderResourceView(8, far.and_then(|f| f.room_light).unwrap_or(none));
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
                if exposure.is_some() {
                    run(&pass.lend, 1, 1);
                    // For the draws of this list and later ones to read.
                    let read = [&pass.probe, &pass.sight, &pass.looks].map(|r| {
                        crate::host::transition(r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)
                    });
                    l.ResourceBarrier(&read);
                    LENT.store(true, Ordering::Relaxed);
                }
            }
            Work::Resolve { .. } => {
                let open = usize::from(far.is_some());
                // Without the stencil plane every cell is taken for a room's.
                let picture = if far.is_some() { u64::from(size[0]) << 32 | u64::from(size[1]) } else { 0 };
                PLACED.store(picture, Ordering::Relaxed);
                run(&pass.place[open], 8, 9);
                run(&pass.gather[open], 80 / 8, 45u32.div_ceil(8));
                let lend = far.is_some() && LENT.load(Ordering::Relaxed);
                if lend {
                    // Beside the next: one wave that takes its time, and neither reads what the other writes.
                    l.SetPipelineState(&pass.lend_far);
                    l.Dispatch(1, 1, 1);
                }
                run(&pass.raise[open][usize::from(!packed(of.Format))], wide, high);
                if lend {
                    l.ResourceBarrier(&[crate::host::transition(
                        &pass.probe,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_STATE_COMMON,
                    )]);
                }
            }
            // With the points of the frame before: the miss program runs
            // before the resolve, and to gather them twice costs more than
            // a frame's lag in a reflection shows.
            Work::Miss { .. } => run(&pass.reflect, wide, high),
            Work::Save { .. } => run(&pass.air[0], wide, high),
            Work::PutBack { .. } => run(&pass.air[1], wide, high),
            Work::Sky { .. } => run(&pass.sky[usize::from(surface.is_some_and(|(_, floats)| floats))], wide, high),
        }
    }
    true
}

/// The size of the picture whose cells were last placed (width above height)
/// with what is of a room told from the open; 0 for none.
static PLACED: AtomicU64 = AtomicU64::new(0);

/// The title's volume of light in the air, after the program that fills it.
pub(crate) struct Haze {
    /// Its views: the light, and where it comes from.
    pub(crate) volumes: [Seen; 2],
    /// The host address of [`HAZE_GRID`] in the frame's constants.
    pub(crate) grid: u64,
}

/// Records in `list` the light of rooms for the cells of `haze` in them, as
/// [`record`] does its work. With the cells of the frame before, as the
/// reflections.
pub(crate) fn record_haze(list: &HostList, haze: &Haze) -> bool {
    let placed = PLACED.load(Ordering::Relaxed);
    let (Some(pass), Some(host), true) = (pass(), host(), placed != 0) else {
        return false;
    };
    let at = pass.next.fetch_add(1, Ordering::Relaxed) % USES * VIEWS;
    let cpu = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + ((at + i) * pass.step) as usize };
    let mut cells = [0u32; 3];
    for (i, view) in haze.volumes.iter().enumerate() {
        let made = match view {
            Seen::Title(view) => crate::descriptor::host::title_view(view, cpu(2 + i as u32)),
            #[cfg(test)]
            Seen::Whole(texture) => {
                // SAFETY: a slot of our heap and a live texture.
                unsafe { host.device.CreateUnorderedAccessView(texture, None::<&ID3D12Resource>, None, cpu(2 + i as u32)) };
                Some(texture.clone())
            }
        };
        // SAFETY: a live resource.
        let made = made.map(|r| (unsafe { r.GetDesc() }, r));
        let Some((desc, resource)) = made.filter(|(d, _)| d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D) else {
            once!(which = i, view = ?view, "ray tracing off: the light in the air is not where it was, rooms keep the sky's");
            return false;
        };
        cells = [desc.Width as u32, desc.Height, u32::from(desc.DepthOrArraySize)];
        list.keep(&resource);
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(?cells, "ray tracing off: the air of rooms takes the light of the room");
    }
    for r in [&pass.cells, &pass.coarse] {
        list.keep(r);
    }
    list.keep(&pass.views);
    crate::cardzones::mark(list, 0xA3B1_E47F, || "layer: light estimate, the air of rooms".into());
    let mut words = [0u32; 10];
    words[0] = SHARE.to_bits();
    words[5] = TAN_Y.to_bits();
    words[6] = (placed >> 32) as u32;
    words[7] = placed as u32;
    let l = &list.list();
    // SAFETY: as in [`record`]: the volumes are in the state the title's
    // program wrote them in.
    unsafe {
        uav_barrier(l);
        l.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        l.SetComputeRootSignature(&pass.root);
        l.SetComputeRoot32BitConstants(0, 10, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(at * pass.step) });
        let none = pass.cells.GetGPUVirtualAddress();
        l.SetComputeRootUnorderedAccessView(2, none);
        l.SetComputeRootUnorderedAccessView(3, pass.coarse.GetGPUVirtualAddress());
        l.SetComputeRootShaderResourceView(4, none);
        l.SetComputeRootUnorderedAccessView(5, pass.probe.GetGPUVirtualAddress());
        l.SetComputeRootShaderResourceView(6, haze.grid);
        l.SetComputeRootShaderResourceView(7, none);
        l.SetComputeRootShaderResourceView(8, none);
        for (pso, [x, y, z]) in pass.haze.iter().zip([[4, 3, 4], cells.map(|n| n.div_ceil(4))]) {
            l.SetPipelineState(pso);
            l.Dispatch(x, y, z);
            uav_barrier(l);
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
        assert_eq!(role("CS_ScreenProbes_ResolveGBuffer_2972c805_Wrapped"), Some(Role::Table));
        for resolve in ["CS_ScreenProbes_TemporalResolve_ReflectiveCaustics_a911b49c_Wrapped", "CS_ScreenProbes_TemporalResolve_CB_a1c765aa_Wrapped"] {
            assert_eq!(role(resolve), Some(Role::Resolve));
        }
        assert_eq!(role("CS_CacheScreenSpaceRadiance_eed2fc35_Wrapped"), Some(Role::Radiance));
        for miss in ["CS_RayMiss_de6b91a6_Wrapped", "CS_RayMiss_Volumetrics_3c5d8c00_Wrapped"] {
            assert_eq!(role(miss), Some(Role::Miss), "{miss}");
        }
        assert_eq!(role("CS_ResolveVolumetrics_a82a83f4_Wrapped"), Some(Role::Air));
        assert_eq!(role("CS_DeferredFallbacksAlpha_SkyProbe_99ec4412_Wrapped"), Some(Role::Sky));
        for haze in ["CS_ShadeAlpha_68a7b5b7_Wrapped", "CS_GatherAndShadeAlpha_Fallback_2ac320bb_Wrapped"] {
            assert_eq!(role(haze), Some(Role::Haze), "{haze}");
        }
        for run in [
            "CS_DeferredFallbacksWater_SkyProbe_05c8acba_Wrapped",
            "CS_GatherAlphaVBuffer_WithFar_e491b82f_Wrapped",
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

    /// The water's depth is never taken for the scene's.
    #[test]
    fn the_scenes_depth_first_and_never_the_waters() {
        let places: Vec<u32> = depth_places().collect();
        assert_eq!(places[..2], [752, 808]);
        assert!(!places.contains(&1000) && !places.contains(&608));
    }

    /// Every eight cells around a point have one whose room a draw takes, and
    /// all name that room's probe, with the bit of a cell without one clear.
    #[test]
    fn a_cell_for_every_room() {
        let room = |v: u32| if v >> 31 == 1 { VEHICLE } else { v >> 17 & 0xfff };
        for of in [0, 1, 37, 0xfff, VEHICLE] {
            for i in 0..4 {
                let v = cell(of, i);
                let probe = if matches!(of, 0 | VEHICLE) { OPEN } else { ROOMS };
                assert_eq!((room(v), v & 0x1ffff, v >> 29 & 1), (of, probe, 0), "{of:#x}");
            }
        }
        let unknown = [cell(UNKNOWN_ROOM, 6), cell(UNKNOWN_ROOM, 7)].map(room);
        assert!(unknown.contains(&0) && unknown.iter().any(|&r| r != 0 && r != VEHICLE), "{unknown:?}");
        // What may be in a room never gets the light of the open as such.
        for of in [ANY_ROOM, UNKNOWN_ROOM] {
            assert!((0..8).all(|i| cell(of, i) & 0x1ffff != OPEN), "{of:#x}");
        }
    }

    /// The image a reader takes reflected light from, by the frame's
    /// constants; none by constants that are not of such an image.
    #[test]
    fn the_image_of_what_the_probes_see() {
        let of = |width: f32, height: f32, side: u32| {
            looks(move |at| match at {
                LOOKS_SIZE => (1.0 / width).to_bits(),
                0x554 => (1.0 / height).to_bits(),
                LOOKS_SLOT => 4321,
                LOOKS_SIDE => side,
                _ => panic!("{at:#x} is not read"),
            })
        };
        assert_eq!(of(1024.0, 2048.0, 6), Some(Looks { slot: 4321, size: [1024, 2048] }));
        assert_eq!(of(2048.0, 1024.0, 14), Some(Looks { slot: 4321, size: [2048, 1024] }));
        assert_eq!(of(1000.0, 2048.0, 6), None);
        assert_eq!(of(0.0, 2048.0, 6), None);
        assert_eq!(of(1024.0, f32::NAN, 6), None);
        assert_eq!(looks(|_| 0), None);
        assert_eq!(looks(|_| u32::MAX), None);
    }

    /// The passes compile with the system's compiler and the host takes them.
    #[test]
    fn the_passes_build() {
        for (parts, entry) in [
            ("#define KEEP\n", s!("keep")),
            ("#define KEEP\n", s!("mean")),
            ("#define LEND\n#define KEEP\n", s!("lend")),
            ("#define LEND\n#define FAR\n", s!("lend_far")),
            ("#define PLACE\n", s!("place")),
            ("#define PLACE\n#define FAR\n", s!("place")),
            ("#define GATHER\n", s!("gather")),
            ("#define GATHER\n#define FAR\n", s!("gather")),
            ("#define RAISE\n#define PACKED\n#define FAR\n", s!("raise")),
            ("#define RAISE\n#define FAR\n", s!("raise")),
            ("#define RAISE\n#define PACKED\n", s!("raise")),
            ("#define RAISE\n", s!("raise")),
            ("#define AIR\n", s!("save_light")),
            ("#define AIR\n", s!("put_back")),
            ("#define HAZE\n", s!("around")),
            ("#define HAZE\n", s!("fill")),
            ("#define REFLECT\n", s!("reflect_light")),
            ("#define REFLECT\n#define SKY\n", s!("reflect_light")),
            ("#define REFLECT\n#define SKY\n#define FLOATS\n", s!("reflect_light")),
        ] {
            let code = crate::host::compile(&format!("{parts}{SOURCE}"), entry, s!("cs_5_1")).expect(parts);
            // (The largest has 52 KB. A loop the compiler unrolled had 648: seconds to
            // compile, and more stack than a thread of the title's has.)
            assert!(code.len() < 100_000, "{parts}: {} bytes of code", code.len());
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
            list.list().CopyTextureRegion(to, 0, 0, 0, from, None);
        }
    }

    /// A wall 4 m away under a strip of sky, red on the left and green on
    /// the right, a square of it thin: the light the card works out for it.
    #[test]
    #[ignore = "requires D3D12: the card runs the estimate"]
    fn the_estimate_on_the_card() {
        let _one = alone();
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
        // Reflections by the depth of water that is nowhere, and by the
        // scene's with the flag in its sign.
        let dry = filled(DXGI_FORMAT_R32_FLOAT, (WIDE, HIGH), false, &|_, _| 0);
        let signed = filled(DXGI_FORMAT_R32_FLOAT, (WIDE, HIGH), false, &|_, y| {
            if y < sky { 0 } else { (-0.1f32 / 4.0).to_bits() }
        });
        let [by_water, by_signed] = [0; 2].map(|_| filled(DXGI_FORMAT_R11G11B10_FLOAT, half, true, &|_, _| 0));
        // Reflections, what fog makes of them, and rays that found something
        // 0 and 3 m away in the left half, and nothing in the right.
        let (light_before, foggy) = (0x3c0, 0x1e0 << 22);
        let aired = filled(DXGI_FORMAT_R11G11B10_FLOAT, half, true, &|_, _| light_before);
        let fog = filled(DXGI_FORMAT_R11G11B10_FLOAT, half, true, &|_, _| foggy);
        let after_air = filled(DXGI_FORMAT_R11G11B10_FLOAT, half, true, &|_, _| 0);
        let before = before_air(&aired).expect("a texture to keep them in");
        assert_eq!(before_air(&fog).as_ref(), Some(&before), "one for each size and format");
        let went = filled(DXGI_FORMAT_R32_FLOAT, half, false, &|x, y| {
            (if x >= WIDE / 4 { -1.0f32 } else if y & 1 == 0 { 0.0 } else { 3.0 }).to_bits()
        });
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
                far: None,
            },
            Work::Miss { depth: depth.clone(), image: reflected.clone() },
            Work::Miss { depth: dry, image: by_water.clone() },
            Work::Miss { depth: signed, image: by_signed.clone() },
            Work::Sky { depth, surface, asked, image: mirrored.clone() },
            // The title's program of the air, between the two: fog over all.
            Work::Save { image: aired.clone(), before: before.clone() },
            Work::Save { image: fog, before: after_air.clone() },
            Work::PutBack { image: after_air.clone(), before, went: Seen::Whole(went) },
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
            unsafe { list.list().CopyBufferRegion(&back, 0, &lent.probe, 0, 64) };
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
            let words = probes(host)[ROOMS as usize];
            let falls = [words[0] & 0xffff, words[0] >> 16].map(|h| super::tests::half(h) * 0.886_227 * 4.0);
            let wanted = 3.141_59 * (0.5 / 2.0) * SHARE;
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
        assert!(mid & 0x7ff > 0x200, "no reflected red on the left: {mid:#x}");
        assert!(read(&by_water, half).iter().all(|&v| v == 0), "by the water's depth something is reflected");
        assert_eq!(read(&by_signed, half), reflected, "the flag in the depth's sign changes the reflections");
        let mirrored = read(&mirrored, half);
        let (probes, rays) = (mirrored[(200 * WIDE / 2 + 50) as usize], mirrored[(200 * WIDE / 2 + 400) as usize]);
        assert!(probes & 0x7ff > 0x200 && probes >> 22 == 0, "the sky is still in it: {probes:#x}");
        assert_eq!(rays, blue, "a texel of the rays' was written");
        for (i, &v) in read(&after_air, half).iter().enumerate() {
            let found = (i as u32 % half.0) < WIDE / 4;
            assert_eq!(v, if found { foggy } else { light_before }, "the air at texel {i}");
        }
    }

    /// A slot of the title's shows the layer's texture only where the view the
    /// title wrote there is the one meant, and is not asked about again.
    #[test]
    #[ignore = "requires D3D12: a host view heap"]
    fn a_lent_texture_in_a_title_slot() {
        let host = host().expect("a D3D12 host");
        let heap = crate::descriptor::host::HostHeap::new(false, 64).expect("a host view heap");
        let lent = texture(host, DXGI_FORMAT_R32_UINT, (3, 1), true);
        assert!(!heap.lend_texture(5, &lent, || false), "shown in place of another view");
        assert!(heap.kept_by(5).is_none());
        assert!(heap.lend_texture(5, &lent, || true));
        assert_eq!(heap.kept_by(5).as_ref(), Some(&lent));
        assert!(heap.lend_texture(5, &lent, || unreachable!("asked about a slot that shows it")));
        assert!(!heap.lend_texture(64, &lent, || true), "past the title's slots");
    }

    /// The estimate's buffers are one set: one test at a time.
    static ONE: Mutex<()> = Mutex::new(());

    /// Until it is dropped no other test runs the estimate, which starts anew.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        KEPT.store(false, Ordering::Relaxed);
        one
    }

    /// The half `h` as a number.
    fn half(h: u32) -> f32 {
        let size = (1.0 + (h & 0x3ff) as f32 / 1024.0) * ((h >> 10 & 31) as f32 - 15.0).exp2();
        if h & 0x7fff == 0 { 0.0 } else if h >> 15 & 1 == 1 { -size } else { size }
    }

    /// What the lent probes see: the open's, that around the camera, the rooms'.
    fn seen_by_probes(host: &crate::host::Host) -> [[f32; 3]; 3] {
        let lent = lent().expect("a probe");
        let back = host.read_back_buffer(crate::hostmem::Pool::Upload, 256).expect("a readback buffer");
        let list = host.new_list().unwrap();
        copy(&list, &lent.looks, &back, false);
        list.close();
        host.execute(&[&list]);
        list.release();
        // SAFETY: the copy has run; three texels of four halves.
        let texels = unsafe {
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            at.cast::<[[u16; 4]; 3]>().read()
        };
        texels.map(|t| [t[0], t[1], t[2]].map(|h| half(u32::from(h))))
    }

    /// The probes lent, 14 words each.
    fn probes(host: &crate::host::Host) -> Vec<[u32; 14]> {
        let lent = lent().expect("a probe");
        let back = host.read_back_buffer(crate::hostmem::Pool::Upload, PROBE_BYTES).expect("a readback buffer");
        let list = host.new_list().unwrap();
        // SAFETY: live buffers of these sizes; the list is open, and has run
        // when the mapping is read.
        unsafe {
            list.list().CopyBufferRegion(&back, 0, &lent.probe, 0, lent.probe_bytes);
            list.close();
            host.execute(&[&list]);
            list.release();
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            std::slice::from_raw_parts(at.cast::<[u32; 14]>(), COLUMNS as usize).to_vec()
        }
    }

    /// A texture of `layers` layers filled with `texel(x, y, layer)`.
    fn full<T: Copy>(
        host: &crate::host::Host,
        format: DXGI_FORMAT,
        (w, h, layers): (u32, u32, u16),
        write: bool,
        texel: &dyn Fn(u32, u32, u32) -> T,
    ) -> ID3D12Resource {
        let size = size_of::<T>() as u32;
        let pitch = (w * size).next_multiple_of(256);
        let one = (pitch * h).next_multiple_of(512);
        let (up, data) =
            host.upload_buffer(crate::hostmem::Pool::Upload, u64::from(one) * u64::from(layers)).expect("an upload buffer");
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(w),
            Height: h,
            DepthOrArraySize: layers,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: if write { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        let list = host.new_list().unwrap();
        // SAFETY: plain creations; writes inside the mapped buffer; copies of
        // the footprints written there into the texture just made.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
                .unwrap();
            let image = made.clone().unwrap();
            for layer in 0..u32::from(layers) {
                for (y, x) in (0..h).flat_map(|y| (0..w).map(move |x| (y, x))) {
                    data.cast::<u8>().add((layer * one + y * pitch + x * size) as usize).cast::<T>().write_unaligned(texel(x, y, layer));
                }
                let mut from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&up),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: Default::default(),
                };
                from.Anonymous.PlacedFootprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: u64::from(layer * one),
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: w, Height: h, Depth: 1, RowPitch: pitch },
                };
                let mut to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&image),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: Default::default(),
                };
                to.Anonymous.SubresourceIndex = layer;
                list.list().CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
        }
        list.close();
        host.execute(&[&list]);
        list.release();
        made.unwrap()
    }

    /// The light in the open is the map's at the place and by the normal of
    /// each pixel, whatever the picture is of; and a white room that is lit by
    /// the picture of itself settles.
    #[test]
    #[ignore = "requires D3D12: the card runs the estimate"]
    fn the_open_keeps_its_light_and_a_room_settles() {
        let _one = alone();
        use crate::hostmem::Pool;
        let host = host().expect("a D3D12 host");
        // SAFETY: a live buffer.
        let gpu_of = |b: &ID3D12Resource| unsafe { b.GetGPUVirtualAddress() };
        let buffer = |words: &[f32]| {
            let (up, data) = host.upload_buffer(Pool::Upload, 256).expect("an upload buffer");
            for (i, w) in words.iter().enumerate() {
                // SAFETY: inside the mapped buffer.
                unsafe { data.cast::<f32>().add(i).write(*w) };
            }
            up
        };
        // A camera that looks along the world's x (z up), turned by nothing
        // the map knows: right is -y. Reversed depth, 0.1 at the near plane.
        let (near, tan_x, tan_y) = (0.1f32, 0.8f32, 0.45f32);
        let mut camera = [0f32; 13];
        camera[2] = -near;
        camera[3] = -1.0;
        camera[6] = 1.0; // x: along
        camera[7] = -tan_x; // y: right is -y
        camera[11] = tan_y; // z: up
        let camera = buffer(&camera);
        let exposure = buffer(&[0.5, 2.0, 4.0, 0.25]);
        // The map: 100 m a side with the camera in its middle; no light added in rooms.
        let frame = buffer(&[0.5, 0.5, 0.01, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let coefficient = |x: f32, y: f32, k: u32, c: u32| {
            let i = (k * 4 + c) as f32;
            if k == 0 && c < 3 { 1.0 + 0.1 * x + 0.05 * y + 0.2 * i } else { 0.02 * (i - 12.0) * (1.0 + 0.01 * x) }
        };
        let map = full(host, DXGI_FORMAT_R32G32B32A32_FLOAT, (16, 16, 7), false, &|x, y, k| {
            [0, 1, 2, 3].map(|c| coefficient(x as f32, y as f32, k, c))
        });
        // The right half is a room.
        let stencil = full(host, DXGI_FORMAT_R8G8_UINT, (WIDE, HIGH, 1), false, &|x, _, _| [0u8, if x < WIDE / 2 { 0 } else { 8 }]);
        // The ground's normal below the middle, above it one that looks back.
        let encode = |n: [f32; 3]| {
            let sum = n.iter().map(|v| v.abs()).sum::<f32>();
            let (mut x, mut y) = (n[0] / sum, n[1] / sum);
            if n[2] < 0.0 {
                let sign = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
                (x, y) = ((1.0 - y.abs()) * sign(x), (1.0 - x.abs()) * sign(y));
            }
            let [x, y] = [x, y].map(|v| ((v + 1.0) * 2047.5).round().min(4095.0) as u32);
            let bits = x | y << 12;
            [bits as u8, (bits >> 8) as u8, (bits >> 16) as u8, 0]
        };
        let back = [-0.8f32, 0.36, -0.48];
        let normals = full(host, DXGI_FORMAT_R8G8B8A8_UNORM, (WIDE, HIGH, 1), false, &|_, y, _| {
            encode(if y < HIGH / 2 { back } else { [0.0, 0.0, 1.0] })
        });
        // 20 m away, flat to the eye.
        let depth = full(host, DXGI_FORMAT_R32_FLOAT, (WIDE, HIGH, 1), false, &|_, _, _| near / 20.0);
        let flags = full(host, DXGI_FORMAT_R8G8B8A8_UINT, (WIDE, HIGH, 1), false, &|_, _, _| 0u32);
        let light = texture(host, DXGI_FORMAT_R32_UINT, (WIDE, HIGH), true);
        let mut frames = 0;
        let mut picture = |value: f32| -> Vec<[f32; 3]> {
            frames += 1;
            let seen = full(host, DXGI_FORMAT_R16G16B16A16_FLOAT, (64, 36, 1), true, &|_, _, _| {
                // As halves: the values here are normal ones.
                let h = |v: f32| ((((v.to_bits() >> 23) - 112) << 10) | (v.to_bits() >> 13 & 0x3ff)) as u16;
                [h(value), h(value), h(value), h(1.0)]
            });
            for work in [
                Work::Radiance { image: seen, exposure: Some(gpu_of(&exposure)) },
                Work::Resolve {
                    depth: depth.clone(),
                    flags: Some(flags.clone()),
                    images: [Some(light.clone()), None, None, None],
                    far: Some(Far {
                        views: [Seen::Whole(map.clone()), Seen::Whole(stencil.clone()), Seen::Whole(normals.clone())],
                        frame: gpu_of(&frame),
                        camera: gpu_of(&camera),
                        exposure: gpu_of(&exposure),
                        room_light: None,
                    }),
                },
            ] {
                let list = host.new_list().unwrap();
                assert!(record(&list, &work));
                list.close();
                host.execute(&[&list]);
                list.release();
            }
            let pitch = WIDE * 4;
            let back = host.read_back_buffer(Pool::Upload, u64::from(pitch * HIGH)).expect("a readback buffer");
            let list = host.new_list().unwrap();
            copy(&list, &light, &back, false);
            list.close();
            host.execute(&[&list]);
            list.release();
            // SAFETY: the copy has run; every texel lies in the mapping.
            unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                (0..WIDE * HIGH)
                    .map(|i| {
                        let v = at.cast::<u32>().add(i as usize).read();
                        [v & 511, v >> 9 & 511, v >> 18 & 511].map(|m| m as f32 * ((v >> 27) as f32 - 24.0).exp2())
                    })
                    .collect()
            }
        };
        let dark = picture(0.01);
        let bright = picture(50.0);
        let open = |x: u32, y: u32| (y * WIDE + x) as usize;
        for (x, y) in (0..HIGH).step_by(7).flat_map(|y| (0..WIDE / 2).step_by(11).map(move |x| (x, y))) {
            assert_eq!(dark[open(x, y)], bright[open(x, y)], "the picture changed the light at {x} {y}");
        }
        // The probe lent for the open is the map at the camera, coefficient
        // by coefficient.
        let open_probe = probes(host)[OPEN as usize];
        let here_probe = probes(host)[HERE as usize];
        for i in 0..27u32 {
            let got = half(open_probe[(i / 2) as usize] >> (16 * (i & 1)) & 0xffff);
            let wanted = coefficient(7.5, 7.5, i / 4, i % 4);
            assert!((got - wanted).abs() < 0.002 * wanted.abs().max(0.1), "coefficient {i}: {got} for {wanted}");
        }
        // Half of the view is a room: around the camera it is the rooms' light
        // (one mean for all directions), and none of the open's.
        assert_eq!(here_probe, probes(host)[ROOMS as usize], "the open's light around a camera in a room");
        // What the probes see, for a reader that multiplies it by the
        // exposure's third: the mean the map has for the open, and the rooms'.
        let [open_seen, here_seen, rooms_seen] = seen_by_probes(host);
        for c in 0..3 {
            let wanted = coefficient(7.5, 7.5, 0, c as u32) * 0.282_095;
            assert!((open_seen[c] - wanted).abs() < 0.002 * wanted, "{open_seen:?}: {c} for {wanted}");
        }
        let of_probe = half(here_probe[0] & 0xffff) * 0.282_095;
        for seen in [here_seen, rooms_seen] {
            // (That around the camera was made a frame before the probe.)
            assert!(seen.iter().all(|s| *s > 0.0 && s.is_finite()), "{seen:?} for {of_probe}");
        }
        assert!((rooms_seen[0] - of_probe).abs() < 0.01 * of_probe, "{rooms_seen:?} for {of_probe}");
        // Worked out here from what the map was filled with.
        for (x, y) in [(40, 60), (200, 130), (440, 200), (60, 400), (300, 500), (470, 300)] {
            let n = if y < HIGH / 2 { back } else { [0.0, 0.0, 1.0] };
            let right = ((x as f32 + 0.5) / WIDE as f32 * 2.0 - 1.0) * 20.0;
            let place = [20.0, -tan_x * right];
            let [u, v] = place.map(|p| (p * 0.01 + 0.5) * 16.0 - 0.5);
            let c = |k, i| coefficient(u, v, k, i);
            let wanted = [0u32, 1, 2].map(|rgb| {
                let y1 = [[(0, 3), (1, 0), (2, 0)], [(1, 3), (1, 1), (2, 1)], [(2, 3), (1, 2), (2, 2)]][rgb as usize];
                let mut m = 0.886_227 * c(0, rgb);
                for (axis, (k, i)) in y1.into_iter().enumerate() {
                    m += 1.023_328 * n[axis] * c(k, i);
                }
                m += 0.858_086 * (n[0] * n[2] * c(3, rgb) + n[1] * n[2] * c(4, rgb) + n[0] * n[1] * c(5, rgb));
                m += 0.429_043 * (n[0] * n[0] - n[1] * n[1]) * c(3 + rgb, 3);
                m += (0.743_125 * n[2] * n[2] - 0.247_708) * c(6, rgb);
                m.max(0.0) * 2.0 * 4.0 / std::f32::consts::PI
            });
            let got = dark[open(x, y)];
            assert!(got.iter().zip(wanted).all(|(g, w)| (g - w).abs() < 0.02 * w.max(0.1)), "{got:?} for {wanted:?}");
        }
        // The room: what it sends back of its light, and a lamp's: 1 in the
        // end, whatever the bright picture before left in the slow mean.
        let mut of_room = 1.0f32;
        let mut last = [0f32; 3];
        for _ in 0..800 {
            let lit = picture(0.1 + 0.9 * of_room);
            of_room = lit[open(WIDE * 3 / 4, HIGH * 3 / 4)][0];
            last = [last[1], last[2], of_room];
        }
        println!("larp: the room settles at {of_room}");
        assert!((of_room - 1.0).abs() < 0.05, "the room feeds itself: {of_room}");
        assert!((last[2] - last[0]).abs() < 0.01 * last[2], "{last:?}");
    }

    /// What the estimate gives the surfaces of a room, by the light of the
    /// street seen through the doorway of its far wall: that wall beside the
    /// doorway, the floor before it, and the near part of a side wall.
    ///
    /// The room is 6 m wide, 3 m high and 4 m deep before the eye; the street
    /// is its ground and a front 20 m away, not of a room. Without `indoors`
    /// none of it is a room.
    fn room_beside_a_street(street: f32, indoors: bool) -> [f32; 3] {
        use crate::hostmem::Pool;
        const ROOM: f32 = 0.2;
        let host = host().expect("a D3D12 host");
        // SAFETY: a live buffer.
        let gpu_of = |b: &ID3D12Resource| unsafe { b.GetGPUVirtualAddress() };
        let buffer = |words: &[f32]| {
            let (up, data) = host.upload_buffer(Pool::Upload, 256).expect("an upload buffer");
            for (i, w) in words.iter().enumerate() {
                // SAFETY: inside the mapped buffer.
                unsafe { data.cast::<f32>().add(i).write(*w) };
            }
            up
        };
        let (near, tan_y) = (0.1f32, 0.45f32);
        let tan_x = tan_y * WIDE as f32 / HIGH as f32;
        // The distance at a place of the picture (0 to 1), and whether it is
        // the street.
        let seen_at = |u: f32, v: f32| {
            let (x, y) = ((u * 2.0 - 1.0) * tan_x, (1.0 - v * 2.0) * tan_y);
            let z = (3.0 / x.abs().max(1e-6)).min(1.5 / y.abs().max(1e-6)).min(4.0);
            let door = z == 4.0 && (0.2..1.2).contains(&(x * z)) && y * z < 0.6;
            if door { ((1.5 / (-y).max(1e-6)).min(20.0), true) } else { (z, false) }
        };
        let place = |x: u32, y: u32| seen_at((x as f32 + 0.5) / WIDE as f32, (y as f32 + 0.5) / HIGH as f32);
        let mut camera = [0f32; 13];
        (camera[2], camera[3], camera[6], camera[7], camera[11]) = (-near, -1.0, 1.0, -tan_x, tan_y);
        let camera = buffer(&camera);
        let exposure = buffer(&[1.0, 1.0, 1.0, 1.0]);
        let frame = buffer(&[0.5, 0.5, 0.01, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let map = full(host, DXGI_FORMAT_R32G32B32A32_FLOAT, (16, 16, 7), false, &|_, _, k| [if k == 0 { street } else { 0.0 }; 4]);
        let stencil = full(host, DXGI_FORMAT_R8G8_UINT, (WIDE, HIGH, 1), false, &|x, y, _| [0u8, if !indoors || place(x, y).1 { 0 } else { 8 }]);
        let normals = full(host, DXGI_FORMAT_R8G8B8A8_UNORM, (WIDE, HIGH, 1), false, &|_, _, _| [0u8, 8, 128, 0]);
        let depth = full(host, DXGI_FORMAT_R32_FLOAT, (WIDE, HIGH, 1), false, &|x, y, _| near / place(x, y).0);
        let flags = full(host, DXGI_FORMAT_R8G8B8A8_UINT, (WIDE, HIGH, 1), false, &|_, _, _| 0u32);
        let light = texture(host, DXGI_FORMAT_R32_UINT, (WIDE, HIGH), true);
        let half_of = |v: f32| ((((v.to_bits() >> 23) - 112) << 10) | (v.to_bits() >> 13 & 0x3ff)) as u16;
        // Long enough for the slow mean.
        for _ in 0..150 {
            let seen = full(host, DXGI_FORMAT_R16G16B16A16_FLOAT, (320, 180, 1), true, &|x, y, _| {
                let out = seen_at((x as f32 + 0.5) / 320.0, (y as f32 + 0.5) / 180.0).1;
                let c = half_of(if out { street } else { ROOM });
                [c, c, c, half_of(1.0)]
            });
            for work in [
                Work::Radiance { image: seen, exposure: Some(gpu_of(&exposure)) },
                Work::Resolve {
                    depth: depth.clone(),
                    flags: Some(flags.clone()),
                    images: [Some(light.clone()), None, None, None],
                    far: Some(Far {
                        views: [Seen::Whole(map.clone()), Seen::Whole(stencil.clone()), Seen::Whole(normals.clone())],
                        frame: gpu_of(&frame),
                        camera: gpu_of(&camera),
                        exposure: gpu_of(&exposure),
                        room_light: None,
                    }),
                },
            ] {
                let list = host.new_list().unwrap();
                assert!(record(&list, &work));
                list.close();
                host.execute(&[&list]);
                list.release();
            }
        }
        let back = host.read_back_buffer(Pool::Upload, u64::from(WIDE * 4 * HIGH)).expect("a readback buffer");
        let list = host.new_list().unwrap();
        copy(&list, &light, &back, false);
        list.close();
        host.execute(&[&list]);
        list.release();
        let at = |x: f32, y: f32, z: f32| {
            let p = [(x / z / tan_x + 1.0) * 0.5 * WIDE as f32, (1.0 - y / z / tan_y) * 0.5 * HIGH as f32].map(|v| v as u32);
            // SAFETY: the copy has run; the texel lies in the mapping.
            let v = unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                at.cast::<u32>().add((p[1] * WIDE + p[0]) as usize).read()
            };
            (v & 511) as f32 * ((v >> 27) as f32 - 24.0).exp2()
        };
        [at(-0.6, 0.0, 4.0), at(0.7, -1.5, 3.6), at(-3.0, 0.0, 3.85)]
    }

    /// The street behind a room's wall does not light the wall's room side;
    /// through the doorway it lights the floor.
    #[test]
    #[ignore = "requires D3D12: the card runs the estimate"]
    fn a_street_lights_a_room_through_its_doorway_only() {
        let _one = alone();
        let (dark, bright) = (room_beside_a_street(0.2, true), room_beside_a_street(15.0, true));
        println!("larp: dark street {dark:?}, bright street {bright:?}");
        let more = [0, 1, 2].map(|i| bright[i] / dark[i]);
        assert!((0.15..0.25).contains(&dark[0]), "the room's own light: {dark:?}");
        assert!(more[0] < 1.05, "the street lights the wall it is behind: {more:?}");
        assert!(more[1] > 1.3 && more[2] > 1.3, "no light comes in: {more:?}");
    }

    /// A volume of `cells` cells, each of the bytes of `texel`.
    fn volume(host: &crate::host::Host, format: DXGI_FORMAT, cells: [u32; 3], texel: &[u8]) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            Width: u64::from(cells[0]),
            Height: cells[1],
            DepthOrArraySize: cells[2] as u16,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation on the live device.
        unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)
                .unwrap();
        }
        let image = made.unwrap();
        let pitch = (cells[0] * texel.len() as u32).next_multiple_of(256);
        let bytes = pitch * cells[1] * cells[2];
        let (up, data) = host.upload_buffer(crate::hostmem::Pool::Upload, u64::from(bytes)).expect("an upload buffer");
        for (row, x) in (0..cells[1] * cells[2]).flat_map(|row| (0..cells[0]).map(move |x| (row, x))) {
            let to = (row * pitch) as usize + x as usize * texel.len();
            // SAFETY: inside the mapped buffer.
            unsafe { std::ptr::copy_nonoverlapping(texel.as_ptr(), data.cast::<u8>().add(to), texel.len()) };
        }
        let list = host.new_list().unwrap();
        copy_volume(&list, &image, &up, pitch, true);
        list.close();
        host.execute(&[&list]);
        list.release();
        image
    }

    /// All of `volume` copied from or to `buffer`, rows on `pitch` bytes.
    fn copy_volume(list: &HostList, volume: &ID3D12Resource, buffer: &ID3D12Resource, pitch: u32, up: bool) {
        // SAFETY: an open list; live resources; the buffer holds the volume.
        unsafe {
            let desc = volume.GetDesc();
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
                    Depth: u32::from(desc.DepthOrArraySize),
                    RowPitch: pitch,
                },
            };
            let image = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(volume),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: Default::default(),
            };
            let (to, from) = if up { (&image, &at) } else { (&at, &image) };
            list.list().CopyTextureRegion(to, 0, 0, 0, from, None);
        }
    }

    /// The red light at a place (0 to 1 across and down, metres away) of the
    /// air the title lit with 100 everywhere, after [`record_haze`]; `flags`
    /// are those of its cells.
    fn air_lit_by_the_sky(flags: u8) -> impl Fn(f32, f32, f32) -> f32 {
        use crate::hostmem::Pool;
        const GRID: [u32; 3] = [40, 24, 32];
        // 64 m in 32 layers.
        const DISTANCE: [f32; 2] = [0.5, 7.0112 / 32.0];
        let host = host().expect("a D3D12 host");
        let (constants, data) = host.upload_buffer(Pool::Upload, 256).expect("an upload buffer");
        for (i, v) in GRID.into_iter().chain(DISTANCE.map(f32::to_bits)).enumerate() {
            // SAFETY: inside the mapped buffer.
            unsafe { data.cast::<u32>().add(i).write(v) };
        }
        // 100 and 1 as halves.
        let sky: Vec<u8> = [0x5640u16, 0x5640, 0x5640, 0x3c00].iter().flat_map(|h| h.to_le_bytes()).collect();
        let light = volume(host, DXGI_FORMAT_R16G16B16A16_FLOAT, GRID, &sky);
        let toward = volume(host, DXGI_FORMAT_R8G8B8A8_UNORM, GRID, &[255, 128, 128, flags]);
        let list = host.new_list().unwrap();
        // SAFETY: a live buffer.
        let grid = unsafe { constants.GetGPUVirtualAddress() };
        assert!(record_haze(&list, &Haze { volumes: [Seen::Whole(light.clone()), Seen::Whole(toward)], grid }));
        list.close();
        host.execute(&[&list]);
        list.release();
        let pitch = (GRID[0] * 8).next_multiple_of(256);
        let back = host.read_back_buffer(Pool::Upload, u64::from(pitch * GRID[1] * GRID[2])).expect("a readback buffer");
        let list = host.new_list().unwrap();
        copy_volume(&list, &light, &back, pitch, false);
        list.close();
        host.execute(&[&list]);
        list.release();
        move |x, y, z| {
            let layer = ((z / DISTANCE[0] + 1.0).log2() / DISTANCE[1]) as u32;
            let [x, y] = [(x * GRID[0] as f32) as u32, (y * GRID[1] as f32) as u32];
            // SAFETY: the copy has run; the cell lies in the mapping.
            unsafe {
                let mut at = std::ptr::null_mut();
                back.Map(0, None, Some(&mut at)).unwrap();
                half(u32::from(at.cast::<u8>().add(((layer * GRID[1] + y) * pitch + x * 8) as usize).cast::<u16>().read()))
            }
        }
    }

    /// The air of a room takes the light of the room, not the sky's the title
    /// gives it where no ray finds anything; the street's keeps it, also the
    /// part seen from the room, and so do cells the title left out.
    #[test]
    #[ignore = "requires D3D12: the card runs the estimate"]
    fn a_rooms_air_is_not_lit_by_the_sky() {
        let _one = alone();
        // A room whose surfaces send out 0.2, the doorway onto a street of 15.
        room_beside_a_street(15.0, true);
        let wanted = 0.2 * 3.14159265 / 0.886227;
        let air = air_lit_by_the_sky(0);
        for (x, y) in [(0.1, 0.1), (0.5, 0.5), (0.9, 0.9), (0.65, 0.55)] {
            for z in [0.3, 1.0, 2.0, 3.0] {
                let got = air(x, y, z);
                println!("larp: the room's air at {x} {y}, {z} m: {got} for {wanted}");
                assert!((got / wanted - 1.0).abs() < 0.1, "at {x} {y}, {z} m: {got} for {wanted}");
            }
        }
        let beyond = air(0.6, 0.55, 18.0);
        println!("larp: the street's air through the doorway: {beyond}");
        assert!(beyond > 50.0, "the street's air: {beyond}");
        assert_eq!(air_lit_by_the_sky(5)(0.5, 0.5, 2.0), 100.0, "a cell without light");
        room_beside_a_street(15.0, false);
        let air = air_lit_by_the_sky(0);
        for z in [0.3, 2.0, 18.0] {
            assert_eq!(air(0.5, 0.5, z), 100.0, "the open's air at {z} m");
        }
    }
}
