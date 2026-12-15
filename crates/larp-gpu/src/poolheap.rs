//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `larp_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so the heap of a layout
//! the title has replaced goes with the last resource in it. The title
//! releases its members before it places the pool again, but a view slot
//! keeps what it shows until something looks at the slot, and the title need
//! not write it again: so a replaced layout is kept here ([`Replaced`]) while
//! a submission has the slots that still show a resource in its heaps made
//! again from their records (`crate::host` `let_replaced_pools_go`), and
//! until nothing is placed in them.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`); with room, nothing here is used.
//!
//! The memory of a texture taken into use holds what the member before it
//! left: `crate::barriers` gives it zeros where the title's shaders may read
//! it unwritten.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) is taken, and `larp_hle`'s table of pages is
//! asked without waiting for it. A place is fixed per member and nothing
//! is reserved by asking: a copy made and let go unused (another thread's
//! was stored first) leaves nothing behind.
//! A submission takes it for its look at the replaced layouts with only its
//! own lock held, and never while it looks at or makes slots.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
}

/// A layout the title replaced: it placed the pool again, or freed the
/// reservation. Nothing is placed in its heaps any more.
struct Replaced {
    placement: u64,
    /// Held here so that a resource placed in one is known by it
    /// ([`heap_of`]): no other heap has its address meanwhile.
    heaps: Vec<ID3D12Heap>,
    /// Its heaps a later layout was placed in ([`State::lend`]): the slots
    /// that show what was placed there are still looked for, but the
    /// memory stays, with that layout.
    lent: Vec<ID3D12Heap>,
    /// The last submission started when it was replaced
    /// (`crate::host::started`): its heaps may be lent once that one has
    /// finished, for no work of the host's then reads or writes its
    /// resources.
    started: u64,
    /// The view slots that let go of a resource in them, the looks made
    /// for such slots, and when the next is due (`crate::host::now_ms`).
    slots: usize,
    looks: u64,
    due: u64,
    /// A look let go of no slot: none shows what was placed in it.
    clean: bool,
}

impl Replaced {
    fn new(placement: u64, heaps: Vec<ID3D12Heap>, started: u64) -> Self {
        Replaced { placement, heaps, lent: Vec::new(), started, slots: 0, looks: 0, due: 0, clean: false }
    }

    /// Whether its end is due with `left` resources placed in the heaps it
    /// holds: a lent heap's slots looked for until a look let go of none.
    fn over(&self, left: usize) -> bool {
        left == 0 && (self.lent.is_empty() || self.clean)
    }

    /// The heaps whose slots are looked for.
    fn all(&self) -> impl Iterator<Item = &ID3D12Heap> {
        self.heaps.iter().chain(&self.lent)
    }
}

/// A replaced layout's end here ([`State::ended`], [`State::looked`]).
struct Ended {
    layout: Replaced,
    /// How many resources are still placed in its heaps.
    left: usize,
}

/// The looks made for the slots of a replaced layout, the second this long
/// after the first and each later one that much longer after the one before:
/// the last is 45 seconds after the first.
const LOOKS: u64 = 10;
const LOOK_AGAIN_MS: u64 = 1000;

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    layouts: Vec<Layout>,
    replaced: Vec<Replaced>,
    /// Reservations (with their placement) no heap could be made for: not
    /// tried again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

impl State {
    /// The layouts of placements before `placement`, and of reservations
    /// not in `live`, are replaced.
    fn replace(&mut self, placement: u64, live: &[(usize, usize)]) {
        for l in self.layouts.extract_if(.., |l| l.placement < placement || !live.contains(&l.range)) {
            // A heap lent to it is its own from here: the layout it was lent
            // by no longer looks for its slots, this one does.
            for r in &mut self.replaced {
                r.lent.retain(|h| !l.heaps.contains(h));
            }
            self.replaced.push(Replaced::new(l.placement, l.heaps, crate::host::started()));
        }
    }

    /// The heaps of replaced layouts a new layout may be placed in: no
    /// submission that started before their layout was replaced is still
    /// running (`finished`: `crate::host::finished`), and no layout has
    /// them.
    fn lendable(&self, finished: u64) -> Vec<ID3D12Heap> {
        self.replaced.iter().filter(|r| r.started <= finished).flat_map(|r| r.heaps.iter().cloned()).collect()
    }

    /// The new layout was placed in `heaps` of replaced layouts: they are
    /// its now, and their old slots are still looked for.
    fn lend(&mut self, heaps: &[ID3D12Heap]) {
        for r in &mut self.replaced {
            let before = r.lent.len();
            r.lent.extend(r.heaps.extract_if(.., |h| heaps.contains(h)));
            // What its old slots show is now written over: they are looked
            // for at the next submission, before its lists run.
            if r.lent.len() > before {
                (r.due, r.clean) = (0, false);
            }
        }
    }

    /// Takes the replaced layouts with nothing placed in their heaps
    /// (`left`: how many resources are).
    fn ended(&mut self, left: impl Fn(&Replaced) -> usize) -> Vec<Ended> {
        self.replaced.extract_if(.., |r| r.over(left(r))).map(|layout| Ended { layout, left: 0 }).collect()
    }

    /// The slots of replaced layouts were looked for at time `now`, and
    /// `slots` of them let go of resources in a layout's heaps (`None`: that
    /// layout was not looked for). Takes the ones with nothing placed in
    /// their heaps now, and those looked for [`LOOKS`] times.
    fn looked(
        &mut self,
        now: u64,
        slots: impl Fn(&Replaced) -> Option<usize>,
        left: impl Fn(&Replaced) -> usize,
    ) -> Vec<Ended> {
        for r in &mut self.replaced {
            if let Some(slots) = slots(r) {
                r.slots += slots;
                r.looks += 1;
                r.due = now + LOOK_AGAIN_MS * r.looks;
                r.clean |= slots == 0;
            }
        }
        let mut ended = self.ended(&left);
        ended.extend(self.replaced.extract_if(.., |r| r.looks >= LOOKS).map(|layout| Ended { left: left(&layout), layout }));
        ended
    }

    /// Tells [`replaced_due`] what there is to look at.
    fn publish(&self) {
        OLDEST.store(self.layouts.iter().map(|l| l.placement).min().unwrap_or(u64::MAX), Relaxed);
        DUE.store(self.replaced.iter().map(|r| r.due).min().unwrap_or(u64::MAX), Relaxed);
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The earliest placement a layout stands for, and when the next look for
/// the slots of a replaced one is due (`u64::MAX`: none): what
/// [`replaced_due`] goes by without the lock.
static OLDEST: AtomicU64 = AtomicU64::new(u64::MAX);
static DUE: AtomicU64 = AtomicU64::new(u64::MAX);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
const COUNTS: usize = 8;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    state().get_or_insert_with(State::default).members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    if s.members.get(&address).is_some_and(|m| m.object == object) {
        s.members.remove(&address);
    }
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap and the offset. `None`: it is made with
/// memory of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// The private data under which a placed resource holds its heap ([`hold`]).
// {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);

/// Whether host resource `resource` was placed in a pool's heap ([`hold`]):
/// its memory is other members' too, so what it held before the title took
/// it into use again is not what it was left with.
pub(crate) fn pooled(resource: &ID3D12Resource) -> bool {
    let mut size = 0u32;
    // SAFETY: a plain query on a live object; no data is asked for, only its size.
    let asked = unsafe { resource.GetPrivateData(&KEY, &mut size, None) };
    held(&asked, size)
}

/// The address of the heap `resource` was made to hold ([`hold`]), if any:
/// to compare with heaps held meanwhile ([`replaced_due`]).
pub(crate) fn heap_of(resource: &ID3D12Resource) -> Option<usize> {
    let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut size = size_of_val(&raw) as u32;
    // SAFETY: a plain query on a live object, into a place of the size given
    // for the one pointer `hold` keeps there.
    unsafe { resource.GetPrivateData(&KEY, &mut size, Some((&raw mut raw).cast())) }.ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: the host took a reference for the caller with the pointer it
    // gave; it ends here.
    drop(unsafe { <ID3D12Heap as windows::core::Interface>::from_raw(raw) });
    Some(raw as usize)
}

/// The heaps, by address, of the layouts the title has replaced whose slots
/// are to be looked for at time `now` ([`Replaced`]); `None`, at the cost of
/// three loads, while there are none. They stay until [`replaced_looked`]:
/// both are called under the submission lock alone.
pub(crate) fn replaced_due(now: u64) -> Option<Vec<usize>> {
    // A placement of the pool is seen here before anything is placed in it:
    // the old heaps can go before the new ones are made.
    let placement = crate::regions::pool_placements();
    if OLDEST.load(Relaxed) >= placement && DUE.load(Relaxed) > now {
        return None;
    }
    let (ended, heaps) = {
        let mut g = state();
        let s = g.as_mut()?;
        s.replace(placement, &crate::regions::pool_ranges());
        let ended = s.ended(left);
        s.publish();
        (ended, s.replaced.iter().filter(|r| r.due <= now).flat_map(|r| r.all().map(raw)).collect::<Vec<_>>())
    };
    ended.into_iter().for_each(Ended::say);
    (!heaps.is_empty()).then_some(heaps)
}

/// The slots that showed resources in `heaps` ([`replaced_due`]'s at `now`)
/// were looked for, and as many as `slots` has for each let go of them. A
/// layout's heaps are let go here with the last resource in them, or after
/// [`LOOKS`] looks: what is placed in them then holds them, as before.
pub(crate) fn replaced_looked(now: u64, heaps: &[usize], slots: &[usize]) {
    let of = |r: &Replaced| {
        let theirs = |heap: usize| r.all().any(|own| raw(own) == heap);
        heaps.iter().zip(slots).filter(|&(&heap, _)| theirs(heap)).map(|(_, &n)| n).reduce(|a, b| a + b)
    };
    let ended = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        let ended = s.looked(now, of, left);
        s.publish();
        ended
    };
    ended.into_iter().for_each(Ended::say);
}

fn raw(heap: &ID3D12Heap) -> usize {
    windows::core::Interface::as_raw(heap) as usize
}

/// How many resources are placed in the heaps of `layout`: each holds its
/// heap once ([`hold`]), beside the reference the layout has. (A heap
/// [`place`] gave for a resource not made yet counts as one too.)
fn left(layout: &Replaced) -> usize {
    layout.heaps.iter().map(|heap| crate::host::references(heap).saturating_sub(1) as usize).sum()
}

impl Ended {
    /// Lets the layout's heaps go and says so: the line that tells whether
    /// view slots were what kept them.
    fn say(self) {
        let Replaced { placement, heaps, lent, slots, looks, .. } = self.layout;
        // SAFETY: plain queries of live heaps.
        let mb = |heaps: &[ID3D12Heap]| heaps.iter().map(|heap| unsafe { heap.GetDesc() }.SizeInBytes).sum::<u64>() >> 20;
        let (bytes, lent) = (mb(&heaps), mb(&lent));
        drop(heaps);
        tracing::info!(
            "alias pool: the title replaced its placement {placement}, {bytes} MB shared and {lent} MB lent to a later \
             layout: {slots} view slots let go of what they showed there in {looks} look(s), {} resources are still \
             placed in it: {}",
            self.left,
            if self.left == 0 { "freed" } else { "not freed, they hold it; not looked at again" },
        );
    }
}

/// Whether a size query of private data ([`pooled`]) found some: the runtime
/// answers it with S_OK and the size; an answer of DXGI_ERROR_MORE_DATA (the
/// contract of a buffer too small) with a size is taken as found too, so the
/// answer does not hang on which of the two a runtime gives.
fn held(asked: &windows::core::Result<()>, size: u32) -> bool {
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_MORE_DATA;
    size != 0 && asked.as_ref().map_or_else(|e| e.code() == DXGI_ERROR_MORE_DATA, |()| true)
}

#[cfg(test)]
mod held_tests {
    use super::held;
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_MORE_DATA, DXGI_ERROR_NOT_FOUND};

    /// A size query that found data says so by either answer, with a size; none
    /// found (DXGI_ERROR_NOT_FOUND, or no size) is not held.
    #[test]
    fn found_by_either_answer_with_a_size() {
        assert!(held(&Ok(()), 8));
        assert!(held(&Err(DXGI_ERROR_MORE_DATA.into()), 8));
        assert!(!held(&Ok(()), 0));
        assert!(!held(&Err(DXGI_ERROR_MORE_DATA.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 8));
    }
}

#[cfg(test)]
mod replaced_tests {
    use super::*;

    const POOL: (usize, usize) = (0x1000_0000, 0x2000_0000);
    const ELSEWHERE: (usize, usize) = (0x5000_0000, 0x6000_0000);

    /// A state with a layout per (range, placement); no heaps.
    fn laid_out(layouts: &[((usize, usize), u64)]) -> State {
        let layout = |&(range, placement): &_| Layout { range, placement, heaps: Vec::new(), places: HashMap::new() };
        State { layouts: layouts.iter().map(layout).collect(), ..Default::default() }
    }

    fn placements(s: &State) -> (Vec<u64>, Vec<u64>) {
        (s.layouts.iter().map(|l| l.placement).collect(), s.replaced.iter().map(|r| r.placement).collect())
    }

    /// The same range placed again replaces the layout it had; a thread
    /// that comes late with the placement before does not replace the new one.
    #[test]
    fn a_placement_of_the_same_range_replaces_the_layout_before_it() {
        let mut s = laid_out(&[(POOL, 1)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![1], vec![]));
        s.replace(2, &[POOL]);
        assert_eq!(placements(&s), (vec![], vec![1]));

        let mut s = laid_out(&[(POOL, 2)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![2], vec![]));
        // A reservation the title freed.
        s.replace(2, &[ELSEWHERE]);
        assert_eq!(placements(&s), (vec![], vec![2]));
    }

    /// A replaced layout stays until nothing is placed in its heaps,
    /// whatever becomes of another.
    #[test]
    fn a_replaced_layout_stays_until_nothing_is_placed_in_it() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let held = |r: &Replaced| if r.placement == 1 { 3 } else { 0 };
        let ended = s.ended(held);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.left)).collect::<Vec<_>>(), [(2, 0)]);
        assert_eq!(placements(&s).1, [1]);

        // Its slots let go of two resources; the third is still there.
        assert!(s.looked(500, |_| Some(2), |_| 1).is_empty());
        assert_eq!((s.replaced[0].slots, s.replaced[0].looks, s.replaced[0].due), (2, 1, 500 + LOOK_AGAIN_MS));
        let ended = s.looked(1500, |_| Some(1), |_| 0);
        assert_eq!(ended.iter().map(|e| (e.left, e.layout.slots, e.layout.looks)).collect::<Vec<_>>(), [(0, 3, 2)]);
        assert_eq!(placements(&s).1, []);
    }

    /// What goes on holding a heap is looked for a number of times, ever
    /// further apart, and the layout is then let go with it; a look for
    /// another layout's slots does not count.
    #[test]
    fn looks_for_a_layout_still_in_use_end() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let of_first = |r: &Replaced| (r.placement == 1).then_some(0);
        let mut now = 0;
        for look in 1..LOOKS {
            assert!(s.looked(now, of_first, |_| 1).is_empty(), "look {look}");
            assert_eq!(s.replaced[0].due, now + look * LOOK_AGAIN_MS);
            now = s.replaced[0].due;
        }
        assert_eq!(now, 45_000);
        let ended = s.looked(now, of_first, |_| 1);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.layout.looks, e.left)).collect::<Vec<_>>(), [(1, LOOKS, 1)]);
        assert_eq!(placements(&s).1, [2]);
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (0, 0));
    }
}

#[cfg(test)]
mod lend_tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};

    const POOL: (usize, usize) = (0x1000_0000, 0x2000_0000);

    fn heaps(n: usize) -> Vec<ID3D12Heap> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: plain creations.
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("D3D12CreateDevice");
        let device = device.expect("device");
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: PAGE as u64,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            ..Default::default()
        };
        (0..n)
            .map(|_| {
                let mut heap: Option<ID3D12Heap> = None;
                // SAFETY: plain creation.
                unsafe { device.CreateHeap(&desc, &mut heap) }.expect("CreateHeap");
                heap.expect("heap")
            })
            .collect()
    }

    fn layout(placement: u64, heaps: Vec<ID3D12Heap>) -> Layout {
        Layout { range: POOL, placement, heaps, places: HashMap::new() }
    }

    /// A replaced layout's heap is lent only once the submissions started
    /// before it was replaced have finished; lent, it is the new layout's,
    /// and the old one ends only after a look found no slot of it to let go.
    #[test]
    fn a_heap_is_lent_after_its_work_and_its_slots_are_looked_for() {
        let h = heaps(1);
        let mut s = State { layouts: vec![layout(1, h.clone())], ..Default::default() };
        s.replace(2, &[POOL]);
        s.replaced[0].started = 7;
        assert!(s.lendable(6).is_empty(), "a submission from before the reset still runs");
        assert_eq!(s.lendable(7), h);

        s.replaced[0].due = 5_000;
        s.lend(&h);
        s.layouts.push(layout(2, h.clone()));
        let r = &s.replaced[0];
        assert!((r.heaps.is_empty(), r.lent.len(), r.due, r.clean) == (true, 1, 0, false));
        assert!(s.lendable(7).is_empty(), "lent once");
        // Nothing left in the heaps it holds, but its lent heap's slots
        // have not been looked for.
        assert!(s.ended(|_| 0).is_empty());
        assert!(s.looked(0, |_| Some(3), |_| 0).is_empty(), "three slots let go");
        let ended = s.looked(1_000, |_| Some(0), |_| 0);
        assert_eq!(ended.iter().map(|e| (e.layout.slots, e.layout.lent.len())).collect::<Vec<_>>(), [(3, 1)]);
        drop(ended);
        // The heap lives on with the layout it was lent to.
        assert_eq!(crate::host::references(&h[0]), 2);
    }

    /// A layout that was lent a heap, replaced in turn, takes it over from
    /// the layout it was lent by: one holds it, and that one looks for its
    /// slots.
    #[test]
    fn a_lent_heap_goes_with_the_layout_it_was_lent_to() {
        let h = heaps(2);
        let mut s = State { layouts: vec![layout(1, h.clone())], ..Default::default() };
        s.replace(2, &[POOL]);
        s.lend(&h[..1]);
        s.layouts.push(layout(2, vec![h[0].clone()]));
        s.replace(3, &[POOL]);
        assert_eq!(s.replaced.len(), 2);
        assert!(s.replaced[0].lent.is_empty());
        assert_eq!(s.replaced[0].heaps, [h[1].clone()]);
        assert_eq!(s.replaced[1].heaps, [h[0].clone()]);
    }
}

#[cfg(test)]
mod pack_tests {
    use super::*;

    const MB: u64 = 1 << 20;

    fn item(address: usize, size: u64) -> Item {
        Item { address, size, alignment: PAGE as u64, kind: 0 }
    }

    /// The bytes per part: the old heap's, a new one's.
    fn used(items: &[Item], at: &[(usize, u64)]) -> [u64; 2] {
        let mut top = [0u64; 2];
        for (one, &(part, offset)) in items.iter().zip(at) {
            top[part % 2] = top[part % 2].max(offset + one.size);
        }
        top
    }

    /// Two that may not overlap, and do not, wherever they lie.
    fn apart(items: &[Item], at: &[(usize, u64)], may: impl Fn(usize, usize) -> bool) {
        for i in 0..items.len() {
            for j in 0..i {
                let ((pi, oi), (pj, oj)) = (at[i], at[j]);
                let overlap = pi == pj && oi < oj + items[j].size && oj < oi + items[i].size;
                assert!(!overlap || may(i, j), "{i} and {j} overlap");
            }
        }
    }

    /// The layout of a pool that the title placed again as it was goes
    /// whole into the old heap, as large as that layout: no new memory.
    #[test]
    fn a_layout_as_large_as_the_old_heap_takes_no_new_memory() {
        let items = [item(0, 600 * MB), item(1, 400 * MB), item(2, 272 * MB)];
        let alone = pack(&items, |_, _, _| false, &[None; 3]);
        assert_eq!(used(&items, &alone), [0, 1272 * MB]);
        let room = Room { size: 1272 * MB, alignment: PAGE as u64 };
        let at = pack(&items, |_, _, _| false, &[Some(room), None, None]);
        assert_eq!(used(&items, &at), [1272 * MB, 0]);
        apart(&items, &at, |_, _| false);
    }

    /// A larger layout fills the old heap first: the new heap holds only
    /// what does not fit, and two that may not overlap do not, in either.
    #[test]
    fn a_larger_layout_takes_new_memory_only_for_what_the_old_heap_cannot_hold() {
        // 1274 MB where the old heap has 1272, as at the title's reset for
        // its temporal antialiasing; and one at full size (1354).
        for sizes in [[600, 400, 272, 2], [600, 400, 272, 82]] {
            let items: Vec<Item> = sizes.iter().enumerate().map(|(i, &mb)| item(i, mb * MB)).collect();
            let room = Room { size: 1272 * MB, alignment: PAGE as u64 };
            let at = pack(&items, |_, _, _| false, &[Some(room), None, None]);
            assert_eq!(used(&items, &at), [1272 * MB, sizes[3] * MB]);
            apart(&items, &at, |_, _| false);
        }
    }

    /// Those that may overlap still do in the old heap; one whose alignment
    /// the old heap's offsets cannot give goes to a new heap.
    #[test]
    fn sharing_holds_in_the_old_heap_and_a_finer_alignment_is_not_forced() {
        let items = [item(0, 800 * MB), item(1, 800 * MB)];
        let room = Room { size: 800 * MB, alignment: PAGE as u64 };
        let at = pack(&items, |_, _, _| true, &[Some(room), None, None]);
        assert_eq!(at, [(0, 0), (0, 0)]);

        let wide = [Item { alignment: 4 * MB, ..item(0, 8 * MB) }];
        assert_eq!(pack(&wide, |_, _, _| false, &[Some(room), None, None]), [(1, 0)]);
    }
}

/// `resource`, placed in `heap`, holds it until the host destroys it.
/// `false` where it cannot be made to (said once): the caller lets the
/// resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap) -> bool {
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => true,
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64)> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let s = g.as_mut()?;
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one, and of reservations the
        // title freed, are replaced: a submission has their heaps let go.
        let live = crate::regions::pool_ranges();
        s.replace(placement, &live);
        s.publish();
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        let lendable = s.lendable(crate::host::finished());
        match lay_out(&s.members, range, placement, lendable) {
            Ok(layout) => {
                s.lend(&layout.heaps);
                s.layouts.push(layout);
                s.publish();
            }
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(Why::NoHeap) => {
                COUNT[NO_HEAP].fetch_add(1, Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    Some((layout.heaps[place.heap].clone(), place.offset))
}

enum Why {
    Busy,
    NoHeap,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment).
/// `lendable`: heaps of replaced layouts it may be placed in
/// ([`State::lendable`]); those it is placed in are its own.
fn lay_out(
    members: &BTreeMap<usize, Member>,
    range: (usize, usize),
    placement: u64,
    lendable: Vec<ID3D12Heap>,
) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
        // Local (#1816 limit): the title's bytes of it, and where they lie
        // in each physical page under it.
        bytes: u64,
        spans: Vec<([usize; 2], usize, usize)>,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let mut any = false;
        for page in under(address, m.end) {
            by_page.entry(page).or_default().push(ones.len());
            any = true;
        }
        if !any {
            continue;
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&i| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        let first = pages.partition_point(|p| p.0 < address & !(PAGE - 1));
        let spans = pages[first..]
            .iter()
            .take_while(|p| p.0 < m.end)
            .map(|p| (p.1, address.max(p.0) - p.0, m.end.min(p.0 + PAGE) - p.0))
            .collect();
        ones.push(One {
            address,
            desc: m.desc,
            size,
            alignment,
            heap: if one_heap { 0 } else { kind(&m.desc) },
            bytes: (m.end - address) as u64,
            spans,
        });
    }
    let mut shares: Vec<Vec<bool>> = vec![vec![false; ones.len()]; ones.len()];
    for there in by_page.values() {
        for &i in there {
            for &j in there {
                shares[i][j] = i != j;
            }
        }
    }
    // Local, the limit from larpcity/larp#1816 (hasmangreg): two members
    // that share a page share only some bytes on the console, and the title
    // reads what is left in the rest of a member after a barrier from
    // undefined. Overlapping them anywhere on the host showed as coloured
    // fringes at water and object edges. So an overlap is held to the bytes
    // the two have in common on the console, scaled to each one's host size.
    let mut on_page: HashMap<[usize; 2], Vec<(usize, usize, usize)>> = HashMap::new();
    for (i, one) in ones.iter().enumerate() {
        for &(page, lo, hi) in &one.spans {
            on_page.entry(page).or_default().push((i, lo, hi));
        }
    }
    let mut common: Vec<Vec<u64>> = vec![vec![0; ones.len()]; ones.len()];
    for there in on_page.values() {
        for &(i, a0, a1) in there {
            for &(j, b0, b1) in there {
                if i != j && a1.min(b1) > a0.max(b0) {
                    common[i][j] += (a1.min(b1) - a0.max(b0)) as u64;
                }
            }
        }
    }
    let scaled = |c: u64, k: usize| (c.min(ones[k].bytes) as u128 * ones[k].size as u128 / ones[k].bytes.max(1) as u128) as u64;
    let allow = |i: usize, j: usize| scaled(common[i][j], i).min(scaled(common[i][j], j));
    let items: Vec<Item> = ones
        .iter()
        .map(|o| Item { address: o.address, size: o.size, alignment: o.alignment, kind: o.heap })
        .collect();
    let heaps_n = if one_heap { 1 } else { 3 };
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    // Per kind, the largest heap of a replaced layout of its flags, to be
    // placed in first.
    let mut old: [Option<(ID3D12Heap, Room)>; 3] = Default::default();
    for heap in lendable {
        // SAFETY: a plain query of a live heap.
        let desc = unsafe { heap.GetDesc() };
        let Some(n) = (0..heaps_n).find(|&n| desc.Flags == flags[n]) else { continue };
        if desc.Properties.Type != D3D12_HEAP_TYPE_DEFAULT || old[n].as_ref().is_some_and(|o| o.1.size >= desc.SizeInBytes) {
            continue;
        }
        old[n] = Some((heap, Room { size: desc.SizeInBytes, alignment: desc.Alignment.max(PAGE as u64) }));
    }
    let rooms: [Option<Room>; 3] = std::array::from_fn(|n| old[n].as_ref().map(|o| o.1));
    let at = pack(&items, |i, j, overlap| shares[i][j] && overlap <= allow(i, j), &rooms);
    // The heaps: per kind, the lent one if anything is placed in it, then a
    // new one for the rest (one of the least size where nothing is left,
    // and no lent one, as ever).
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut index = [usize::MAX; 6];
    let mut held = 0u64;
    let mut reused = 0u64;
    for part in 0..2 * heaps_n {
        let (n, new) = (part / 2, part % 2 == 1);
        let there: Vec<usize> = (0..ones.len()).filter(|&i| at[i].0 == part).collect();
        if !new {
            if let (Some((heap, room)), false) = (&old[n], there.is_empty()) {
                index[part] = heaps.len();
                heaps.push(heap.clone());
                reused += room.size;
            }
            continue;
        }
        if there.is_empty() && index[part - 1] != usize::MAX {
            continue;
        }
        let top = there.iter().map(|&i| at[i].1 + ones[i].size).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment = there.iter().map(|&i| ones[i].alignment).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: top.next_multiple_of(alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = crate::vramtrace::traced(crate::vramtrace::Site::Heap, || unsafe { host.device.CreateHeap(&desc, &mut heap) });
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        // The pool's members are the title's render targets and depth
        // buffers; with a host copy each they are committed and tagged by
        // `crate::resource` (`residency::for_texture_flags`), placed here
        // they take their heap's priority, which is theirs (high) unless
        // turned off (`residency::alias_pool`, LARP_RESIDENCY_ALIAS_POOL=0).
        if crate::residency::alias_pool() {
            crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Critical);
        }
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        held += desc.SizeInBytes;
        index[part] = heaps.len();
        heaps.push(heap);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    // One line a layout: at the start, and at each frame reset of the
    // title's.
    tracing::info!(
        "alias pool: {:#x}+{:#x}, placement {placement}, laid out on the host: {} members of {} with pages under them, \
         {} MB with memory of its own each, {} MB in new heaps and {} MB in heaps of a replaced layout (lent: their \
         work had finished), members overlapping only where the title has them share a page; since the start made with \
         memory of their own: {} not in the layout (made after it), {} of another description",
        range.0,
        range.1 - range.0,
        ones.len(),
        members.range(range.0..range.1).count(),
        own >> 20,
        held >> 20,
        reused >> 20,
        COUNT[LATE].load(Relaxed),
        COUNT[UNLIKE].load(Relaxed),
    );
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| (o.address, Place { heap: index[at[i].0], offset: at[i].1, desc: o.desc }))
        .collect();
    Ok(Layout { range, placement, heaps, places })
}

/// A member to be packed: its address (the order of two of a size), its
/// host size and alignment, and its kind ([`kind`]; 0 where the host's
/// heaps hold every kind).
struct Item {
    address: usize,
    size: u64,
    alignment: u64,
    kind: usize,
}

/// A heap of a replaced layout's to be placed in: its size, and the
/// alignment of its offsets.
#[derive(Clone, Copy)]
struct Room {
    size: u64,
    alignment: u64,
}

/// Where each of `items` lies: the part, the heap of a replaced layout's
/// (`2 * kind`, in `rooms[kind]`) or a new one (`2 * kind + 1`), and the
/// offset there. Largest first, each at the lowest offset (0, or the end of
/// one placed) where everything placed that it would overlap by `overlap`
/// bytes may be (`may_overlap(i, j, overlap)`): in the old heap where one
/// fits there, so that a new heap holds only what does not.
fn pack(items: &[Item], may_overlap: impl Fn(usize, usize, u64) -> bool, rooms: &[Option<Room>; 3]) -> Vec<(usize, u64)> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(items[i].size), items[i].address));
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); 6];
    let mut ends: Vec<Vec<u64>> = vec![vec![0]; 6];
    let mut at = vec![(0usize, 0u64); items.len()];
    for &i in &order {
        let one = &items[i];
        let old = rooms[one.kind].filter(|room| one.alignment <= room.alignment).map(|room| (2 * one.kind, Some(room.size)));
        let found = old.into_iter().chain([(2 * one.kind + 1, None)]).find_map(|(part, cap)| {
            let there = &placed[part];
            ends[part]
                .iter()
                .map(|&end| end.next_multiple_of(one.alignment))
                .find(|&at| {
                    cap.is_none_or(|cap| at + one.size <= cap)
                        && there.iter().all(|&(from, to, j)| {
                            to <= at || from >= at + one.size || may_overlap(i, j, to.min(at + one.size) - from.max(at))
                        })
                })
                .map(|offset| (part, offset))
        });
        // A new heap's last end always takes it.
        let (part, offset) = found.unwrap_or((2 * one.kind + 1, 0));
        at[i] = (part, offset);
        placed[part].push((offset, offset + one.size, i));
        let end = offset + one.size;
        if let Err(spot) = ends[part].binary_search(&end) {
            ends[part].insert(spot, end);
        }
    }
    at
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
pub(crate) fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
    );
}

#[cfg(test)]
mod kind_tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_FLAGS,
    };

    fn texture(flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Flags: flags, ..Default::default() }
    }

    /// On a host whose heaps hold one kind, a member with the render target
    /// flag added to its unordered access goes to the targets' heap.
    #[test]
    fn a_member_with_the_render_target_flag_goes_to_the_targets_heap() {
        let unordered = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        assert_eq!(kind(&texture(unordered)), 1);
        assert_eq!(kind(&texture(D3D12_RESOURCE_FLAGS(unordered.0 | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0))), 0);
        assert_eq!(kind(&buffer_desc(1 << 16)), 2);
    }

    /// The pool places a copy only where the description it is asked for has
    /// the flags of the member's, so the flag added to one must be added to
    /// the other.
    #[test]
    fn the_flags_of_a_description_tell_two_members_apart() {
        let unordered = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let flagged = texture(D3D12_RESOURCE_FLAGS(unordered.0 | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0));
        assert!(same(&flagged, &flagged));
        assert!(!same(&flagged, &texture(unordered)));
    }
}
