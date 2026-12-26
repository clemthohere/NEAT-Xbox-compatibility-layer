//! Micromaps of leaves (`docs/PC_RENDER.md`, "Micromaps").
//!
//! A leaf is two triangles with a picture of a leaf on them, and most of that picture is a hole. For every triangle a ray meets there, the
//! program that traces has to read the picture and look whether something is there. An RTX card from the 40 series on can be told beforehand
//! where nothing is ([`super::micromaps_bake`]): then it goes on by itself, and the program is only asked where it matters.
//!
//! The engine's builder knows nothing of this, and what the triangles' picture is stands in the *records* of the materials, which only an instance
//! leads to. So a structure with triangles that are not solid is built as always, and besides:
//!
//! 1. Its geometry is kept, and it gets an entry in a list of ours ([`Micromaps::wants`]).
//! 2. The first list of instances that has it says which records it goes with (`instances` of `shaders/rays.hlsl`).
//! 3. The card looks at the pictures and the triangles' places in them (`shaders/micromaps.hlsl`); a thread makes the micromaps of that.
//! 4. The card builds the structure a second time, with them: its *double*. It is made smaller, and from then on lists of instances get it in
//!    the place of the first, as long as the instance's records are those it was made by.
//!
//! So nothing waits for a micromap, and the engine never sees one. Whatever does not fit goes the old way: rays hit the same either way.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{Interface, s, w};

use super::field::{ALIGN, FRAMES, Field};
use super::mapper::Mapper;
use super::micromaps_bake::{self as bake, Baked, MASK_WORDS, Mask, Material, RECORD};
use super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, BOTTOM, FAST_TRACE, Geometry, Inputs};
use super::space::Space;
use super::views::{Mapped, Views};
use crate::d3d::err;

/// Entries of the list, and the bytes of one (`leaves` of `shaders/rays.hlsl`). What was seen of each takes eight.
const ENTRIES: u32 = 8192;
const ENTRY: u32 = 8;
const SEEN: u64 = ENTRIES as u64 * 8;
/// What there is of a structure: nothing, it waits for an instance to say its materials, its double.
const NOTHING: u32 = 0;
const WAITS: u32 = 1;
const DOUBLE: u32 = 2;

/// Addresses for kept geometry, and how much of it there is at the most.
const SPAN: u64 = 1 << 30;
const KEPT: u64 = 192 << 20;
/// Past this much, the geometry of a structure that has its double goes.
const KEPT_LONG: u64 = 96 << 20;
/// Memory of all doubles and their micromaps.
const DOUBLES: u64 = 256 << 20;
/// A structure with more geometries (they are bits of a word) or triangles goes without.
const GEOMETRIES: usize = 32;
const TRIANGLES: u32 = 100_000;

/// What is done for them in one frame at the most: textures looked at, triangles looked at, triangles built, structures whose records are read,
/// made smaller. (One structure that has more than a frame's triangles has the frame to itself.)
const TEXTURES: usize = 2;
const LOOKED: u32 = 48 << 10;
const BUILT: u32 = 48 << 10;
const ASKED: u32 = 16;
const SMALLER: usize = 16;
/// Room for what the card tells.
const BACK: u64 = 12 << 20;
/// Frames after which a mask nobody asked for again goes, and masks at the most.
const MASK_KEPT: u64 = 900;
/// So often a structure is asked again for its materials before it has none, and made again because they changed.
const TRIES: u32 = 6;
const AGAIN: u32 = 8;
/// Frames in which only instances with other records came, before the double is made for those.
const STRANGE: u32 = 240;
/// Frames with lists of instances after which rays go through none any more that was built before. (The engine builds all of its lists anew in every
/// frame. Its own structures live as long as a list of its has them, and with one go its doubles.)
const LISTED: u64 = 300;

/// Whether structures get micromaps, and programs that trace are to be ready for them.
///
/// All of them have to be told when they are made ([`TRACES_THEM`]): one that is not may do anything where it meets a micromap.
pub(super) fn usable(device: &ID3D12Device) -> bool {
    static USABLE: OnceLock<bool> = OnceLock::new();
    *USABLE.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        // SAFETY: a plain query into our own structure.
        let asked = unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut options).cast(), size_of_val(&options) as u32) };
        let off = std::env::var("LARP_PC_RENDER_MICROMAPS").is_ok_and(|v| v.trim() == "0");
        // (Tier 1.2.)
        if asked.is_err() || options.RaytracingTier.0 < 12 || off {
            return false;
        }
        let knows = runtime() >= KNOWS_THE_FLAG;
        if !knows {
            tracing::warn!("PC renderer: rays go without micromaps: Direct3D here is of version {}, and only {KNOWS_THE_FLAG} can tell programs of them", runtime());
        }
        knows
    })
}

/// The version of the Direct3D this process runs with, as Microsoft counts its releases for programs (620: Agility SDK 1.620). Windows has one of its
/// own, and a program may bring a newer one. 0: there is no device yet.
pub(super) fn runtime() -> u32 {
    // SAFETY: a loaded module, which stays for as long as there is a device; what it exports by this name is a number.
    unsafe {
        let Ok(core) = GetModuleHandleW(w!("D3D12Core.dll")) else { return 0 };
        GetProcAddress(core, s!("D3D12SDKVersion")).map_or(0, |at| (at as *const u32).read())
    }
}

/// The first version that has [`TRACES_THEM`]. One before it refuses every pipeline with the flag, though it may speak of tier 1.2.
const KNOWS_THE_FLAG: u32 = 620;

/// `D3D12_PIPELINE_STATE_FLAG_RAYQUERY_ALLOW_OPACITY_MICROMAPS_ON_PRE_SM69_SHADERS`, which the crate does not know yet. A driver from before it takes
/// every program as told.
pub(super) const TRACES_THEM: D3D12_PIPELINE_STATE_FLAGS = D3D12_PIPELINE_STATE_FLAGS(0x80);

// What the crate does not know of the API's.
const GEOMETRY_WITH_MICROMAPS: D3D12_RAYTRACING_GEOMETRY_TYPE = D3D12_RAYTRACING_GEOMETRY_TYPE(2);
const ARRAY_OF_MICROMAPS: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE(2);

#[repr(C)]
struct ArrayDesc {
    kinds: u32,
    of_kinds: *const [u32; 3],
    states: u64,
    each: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE,
}
#[repr(C)]
struct Linkage {
    of_triangle: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE,
    format: DXGI_FORMAT,
    first: u32,
    array: u64,
}
#[repr(C)]
struct WithMicromaps {
    triangles: *const D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC,
    linkage: *const Linkage,
}
const _: () = assert!(size_of::<ArrayDesc>() == 40 && size_of::<Linkage>() == 32 && size_of::<WithMicromaps>() <= size_of::<D3D12_RAYTRACING_GEOMETRY_DESC_0>());

/// A piece of the structures' memory.
type Piece = (u64, u64);

/// What the thread made, in memory the card reads.
struct Ready {
    memory: Mapped,
    kinds: Vec<[u32; 3]>,
    /// Where what each micromap is begins (the states are the first), and for each geometry with micromaps what each triangle has.
    each: u64,
    of_triangle: Vec<u64>,
    nothing: f64,
}

/// For the thread.
struct Work {
    entry: u32,
    id: u64,
    geometries: Vec<(Vec<[f32; 6]>, Arc<Mask>)>,
}

struct Done(u32, u64, Result<Option<Ready>, String>);

enum Step {
    /// It is not known what it is made of.
    Waits,
    /// The card tells the places of its triangles, since that frame; to there.
    Looks { since: u64, back: u64, masks: Vec<Arc<Mask>> },
    /// The thread has it.
    Baking,
    Baked(Ready),
    /// Its double is being built, or made smaller to `small`: since when. `size`: where its smaller size comes to.
    Builds { since: u64, array: Piece, double: Piece, size: u64 },
    Shrinks { since: u64, array: Piece, double: Piece, small: Piece },
    There { array: Piece, double: Piece },
    /// It has no holes, or none that are worth it.
    Without,
}

/// A structure with triangles that are not solid.
struct Leaf {
    id: u64,
    /// Its number in the list of places.
    number: u32,
    geometries: Vec<Geometry>,
    moved: Vec<Option<[f32; 12]>>,
    /// Its geometry: the whole piece, and in it the numbers and the corners of each.
    kept: Option<Piece>,
    places: Vec<[u64; 2]>,
    /// The geometries with holes, the number of their records, and the slots they were made from with how often each had been written.
    which: u32,
    sum: u32,
    slots: Vec<(u32, u32)>,
    step: Step,
    /// Not before that frame.
    not_before: u64,
    tries: u32,
    again: u32,
    strange: u32,
    /// Doubles that are not used any more, but that lists of instances built until then may name.
    old: Vec<(u64, Vec<Piece>)>,
}

/// Memory the card writes and the processor reads, dealt out in turn.
struct Back {
    buffer: ID3D12Resource,
    cpu: usize,
    /// Bytes dealt out since the start; and the pieces whose room is not free again, by the same count: from, to, and the frame it is free from.
    head: u64,
    pieces: VecDeque<(u64, u64, u64)>,
}

impl Back {
    fn take(&mut self, bytes: u64) -> Option<u64> {
        let bytes = bytes.next_multiple_of(ALIGN);
        // (No piece goes over the end.)
        let at = if self.head % BACK + bytes > BACK { self.head.next_multiple_of(BACK) } else { self.head };
        if at + bytes > self.pieces.front().map_or(at, |p| p.0) + BACK {
            return None;
        }
        self.head = at + bytes;
        self.pieces.push_back((at, self.head, u64::MAX));
        Some(at % BACK)
    }
    /// The piece that begins there is free from a frame on.
    fn free(&mut self, at: u64, from: u64) {
        let piece = self.pieces.iter_mut().find(|p| p.0 % BACK == at && p.2 == u64::MAX);
        debug_assert!(piece.is_some(), "no piece at {at:#x}");
        if let Some(p) = piece {
            p.2 = from;
        }
    }
    fn frame(&mut self, now: u64) {
        while self.pieces.front().is_some_and(|p| p.2 <= now) {
            self.pieces.pop_front();
        }
    }
    /// What the card wrote.
    fn read<T: Copy>(&self, at: u64, count: usize) -> Vec<T> {
        // SAFETY: inside the mapping, in a piece the card is through with; numbers of any kind.
        unsafe { std::slice::from_raw_parts((self.cpu as u64 + at) as *const T, count) }.to_vec()
    }
}

/// A texture's mask, or that it is on its way.
enum Look {
    Comes { since: u64, back: u64 },
    There(Option<Arc<Mask>>),
}
/// A texture's slot, how often that had been written, and the alpha (its bits).
type Picture = (u32, u32, u32);

#[derive(Default)]
struct Books {
    leaves: Vec<Option<Leaf>>,
    free: Vec<u32>,
    /// Entries given back in which frame.
    leaving: VecDeque<(u64, u32)>,
    /// With the frame they were last asked for in.
    masks: HashMap<Picture, (Look, u64)>,
    back: Option<Back>,
    ids: u64,
    /// Bytes of kept geometry, and of doubles and micromaps.
    kept: u64,
    doubles: u64,
    /// The last frame something was done in, and how many of those there were.
    frame: u64,
    steps: u64,
    /// Nothing is done for them any more.
    over: bool,
}

#[derive(Default)]
struct Counts {
    wanted: AtomicU64,
    no_room: AtomicU64,
    /// Structures that are brought up to date time and again and have leaves, with their triangles: they get no double.
    moving: AtomicU64,
    moving_triangles: AtomicU64,
    baked: AtomicU64,
    again: AtomicU64,
    failed: AtomicU64,
    triangles: AtomicU64,
    /// Of those triangles' pictures, in thousandths, summed up over the structures.
    nothing: AtomicU64,
    /// Entries in the last lists that were looked at: that got their double, and that had one for other records.
    got: AtomicU64,
    others: AtomicU64,
}

/// See the module.
pub(super) struct Micromaps {
    device: ID3D12Device5,
    table: Mapped,
    seen: ID3D12Resource,
    seen_back: (ID3D12Resource, usize),
    kept: Field,
    pub(super) signature: ID3D12RootSignature,
    pub(super) programs: [ID3D12PipelineState; 2],
    books: Mutex<Books>,
    work: mpsc::Sender<Work>,
    done: Arc<Mutex<Vec<Done>>>,
    counts: Counts,
}

// SAFETY: D3D12 objects are free-threaded; the rest is atomics, mutexes and a channel.
unsafe impl Send for Micromaps {}
// SAFETY: as above.
unsafe impl Sync for Micromaps {}

/// What a structure's geometry is kept as: where each geometry's numbers and corners go.
pub(super) struct Wanted {
    pub(super) entry: u32,
    pub(super) places: Vec<[u64; 2]>,
}

/// A texture to look at: its slot, the alpha, and where the answer goes.
pub(super) struct Holes {
    pub(super) texture: u32,
    pub(super) least: f32,
    pub(super) back: u64,
}
/// Triangles whose places in a texture are asked for.
pub(super) struct Places {
    pub(super) triangles: u32,
    pub(super) of: Material,
    pub(super) back: u64,
}
/// A double to build.
pub(super) struct Double {
    ready: Ready,
    geometries: Vec<Geometry>,
    pub(super) moved: Vec<Option<[f32; 12]>>,
    places: Vec<[u64; 2]>,
    which: u32,
    /// Where it and its micromaps go, and what their builds need to work in.
    double: u64,
    array: u64,
    pub(super) notes: [u64; 2],
    pub(super) size_back: u64,
}

/// What a frame's list has to do for them.
#[derive(Default)]
pub(super) struct Todo {
    pub(super) holes: Vec<Holes>,
    pub(super) places: Vec<Places>,
    pub(super) doubles: Vec<Double>,
    /// From where, to where.
    pub(super) smaller: Vec<(u64, u64)>,
    /// Where what was seen goes.
    pub(super) seen: u64,
}

pub(super) const HOLES_BYTES: u64 = 4 * (MASK_WORDS as u64 + 1);
pub(super) const PLACE: u64 = 24;

const CODE: [&[u8]; 2] = [include_bytes!("../../shaders/micromaps_holes.dxil"), include_bytes!("../../shaders/micromaps_places.dxil")];

fn read_back(device: &ID3D12Device, bytes: u64) -> Result<(ID3D12Resource, usize), String> {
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
    let properties = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation, mapped for good.
    unsafe {
        device.CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made).map_err(err("a buffer to read"))?;
        let made = made.ok_or("no buffer to read")?;
        let mut cpu = std::ptr::null_mut();
        made.Map(0, None, Some(&mut cpu)).map_err(err("its mapping"))?;
        Ok((made, cpu as usize))
    }
}

/// The thread that makes micromaps. It ends when nobody can send it anything any more.
fn make_all(device: &ID3D12Device, work: &mpsc::Receiver<Work>, done: &Mutex<Vec<Done>>) {
    for w in work.iter() {
        let made = || {
            let leaves: Vec<bake::Leaves> = w.geometries.iter().map(|(t, m)| (&t[..], Some(&**m))).collect();
            bake::bake(&leaves).map(|b| written(device, b)).transpose()
        };
        // (A panic, whatever it were, must not end the thread.)
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(made)).unwrap_or_else(|_| Err("the making of micromaps panicked".into()));
        done.lock().unwrap_or_else(|e| e.into_inner()).push(Done(w.entry, w.id, made));
    }
}

/// Puts micromaps where the card's builder reads them.
fn written(device: &ID3D12Device, b: Baked) -> Result<Ready, String> {
    let bytes = |words: usize| 4 * words as u64;
    let each = (b.states.len() as u64).next_multiple_of(ALIGN);
    let mut end = (each + 8 * b.each.len() as u64).next_multiple_of(ALIGN);
    let mut of_triangle = Vec::with_capacity(b.of_triangle.len());
    for t in &b.of_triangle {
        of_triangle.push(end);
        end = (end + bytes(t.len())).next_multiple_of(ALIGN);
    }
    let memory = Mapped::new(device, end.max(ALIGN))?;
    // SAFETY: the buffer was made for just these.
    unsafe {
        let to = memory.cpu as *mut u8;
        std::ptr::copy_nonoverlapping(b.states.as_ptr(), to, b.states.len());
        std::ptr::copy_nonoverlapping(b.each.as_ptr().cast(), to.add(each as usize), 8 * b.each.len());
        for (at, t) in of_triangle.iter().zip(&b.of_triangle) {
            std::ptr::copy_nonoverlapping(t.as_ptr().cast(), to.add(*at as usize), 4 * t.len());
        }
    }
    Ok(Ready { memory, kinds: b.kinds, each, of_triangle, nothing: b.nothing })
}

/// The descriptions of a double's geometries. (Those with micromaps point at the other two.)
pub(super) struct Descriptions {
    _triangles: Vec<D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC>,
    _linkages: Vec<Linkage>,
    pub(super) all: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
}

impl Ready {
    fn array(&self) -> ArrayDesc {
        ArrayDesc {
            kinds: self.kinds.len() as u32,
            of_kinds: self.kinds.as_ptr(),
            states: self.memory.va,
            each: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: self.memory.va + self.each, StrideInBytes: 8 },
        }
    }
}

/// The API's description of a build of micromaps. (`of` has to live as long as it is used.)
fn array_inputs(of: &ArrayDesc) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: ARRAY_OF_MICROMAPS,
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        NumDescs: 1,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        // (All of the union's are pointers.)
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: (&raw const *of).cast() },
    }
}

const FLAGS: u32 = FAST_TRACE | ALLOW_COMPACTION;

/// Descriptions of geometries kept at `kept`: `moved` are the addresses of what they are moved by, `array` that of the micromaps.
fn descriptions(geometries: &[Geometry], places: &[[u64; 2]], kept: u64, which: u32, ready: &Ready, array: u64, moved: &[u64]) -> Descriptions {
    let mut all: Vec<_> = geometries
        .iter()
        .zip(places)
        .zip(moved)
        .map(|((g, &[numbers, corners]), &moved)| g.for_card([moved, if g.counts().0 != 0 { kept + numbers } else { 0 }, kept + corners]))
        .collect();
    let with: Vec<usize> = (0..all.len()).filter(|i| which >> i & 1 != 0).collect();
    // SAFETY: only geometries of triangles are kept.
    let triangles: Vec<_> = with.iter().map(|&i| unsafe { all[i].Anonymous.Triangles }).collect();
    let linkages: Vec<_> = ready
        .of_triangle
        .iter()
        .map(|at| Linkage {
            of_triangle: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: ready.memory.va + at, StrideInBytes: 4 },
            format: DXGI_FORMAT_R32_UINT,
            first: 0,
            array,
        })
        .collect();
    for ((&i, triangles), linkage) in with.iter().zip(&triangles).zip(&linkages) {
        all[i].Type = GEOMETRY_WITH_MICROMAPS;
        // SAFETY: the union has room for two pointers, and they are what the API reads there of this type. (The vectors do not grow any more.)
        unsafe { (&raw mut all[i].Anonymous).cast::<WithMicromaps>().write(WithMicromaps { triangles, linkage }) };
    }
    Descriptions { _triangles: triangles, _linkages: linkages, all }
}

impl Double {
    pub(super) fn descriptions(&self, kept: u64, moved: &[u64]) -> Descriptions {
        descriptions(&self.geometries, &self.places, kept, self.which, &self.ready, self.array, moved)
    }

    /// Records the build of its micromaps. (What comes behind waits for it.) `notes`: where the card may work.
    ///
    /// # Safety
    /// A list that may build; memory of the size that was asked for.
    pub(super) unsafe fn build_micromaps(&self, list: &ID3D12GraphicsCommandList7, notes: u64) {
        if self.ready.kinds.is_empty() {
            return;
        }
        let of = self.ready.array();
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: self.array,
            Inputs: array_inputs(&of),
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: notes,
        };
        // SAFETY: the caller's; descriptions that live for the call.
        unsafe { list.BuildRaytracingAccelerationStructure(&desc, None) };
    }

    /// Records the build of the double itself. `size`: where its smaller size goes.
    ///
    /// # Safety
    /// As [`Self::build_micromaps`].
    pub(super) unsafe fn build(&self, list: &ID3D12GraphicsCommandList7, kept: u64, moved: &[u64], notes: u64, size: u64) {
        let of = self.descriptions(kept, moved);
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: self.double,
            Inputs: rays::inputs(BOTTOM, FLAGS, of.all.len() as u32, 0, &of.all),
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: notes,
        };
        let size = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
            DestBuffer: size,
            InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
        };
        // SAFETY: the caller's; descriptions that live for the call.
        unsafe { list.BuildRaytracingAccelerationStructure(&desc, Some(&[size])) };
    }

    /// What it is built from, for as long as lists read it.
    pub(super) fn memory(&self) -> ID3D12Resource {
        self.ready.memory.resource.clone()
    }
}

impl Leaf {
    /// The triangles of a geometry are to be asked for (not solid by themselves).
    fn asks(g: &Geometry) -> bool {
        g.of_triangles() && g.0[0] >> 32 & 1 == 0 && g.triangles() != 0
    }
    fn triangles(&self, which: u32) -> u32 {
        self.geometries.iter().enumerate().filter(|(i, _)| which >> i & 1 != 0).map(|(_, g)| g.triangles()).sum()
    }
    /// The slots show what they did.
    fn same(&self, views: &Views) -> bool {
        self.slots.iter().all(|&(slot, turn)| views.times(slot) == turn)
    }
}

impl Books {
    fn back(&mut self) -> &mut Back {
        self.back.as_mut().expect("made with the rest")
    }

    fn pieces(&mut self, structures: &Field, pieces: &[Piece], now: u64) {
        for &(at, bytes) in pieces.iter().filter(|p| p.1 != 0) {
            self.doubles -= bytes;
            structures.leave(at, bytes, now);
        }
    }

    /// The structure's geometry is of no use any more.
    fn let_go(&mut self, kept: &Field, leaf: &mut Leaf, now: u64) {
        if let Some((at, bytes)) = leaf.kept.take() {
            self.kept -= bytes;
            kept.leave(at, bytes, now);
        }
    }

    fn piece(&mut self, structures: &Field, bytes: u64) -> Option<Piece> {
        if bytes == 0 {
            return Some((0, 0));
        }
        let bytes = bytes.next_multiple_of(ALIGN);
        if self.doubles + bytes > DOUBLES {
            return None;
        }
        let at = structures.take(bytes).ok()?;
        self.doubles += bytes;
        Some((at, bytes))
    }

    /// A texture's mask: `Err`: it is not there yet.
    fn mask(&mut self, todo: &mut Todo, picture: Picture, now: u64) -> Result<Option<Arc<Mask>>, ()> {
        if let Some((look, asked)) = self.masks.get_mut(&picture) {
            *asked = now;
            return if let Look::There(mask) = look { Ok(mask.clone()) } else { Err(()) };
        }
        if todo.holes.len() < TEXTURES
            && let Some(back) = self.back().take(HOLES_BYTES)
        {
            todo.holes.push(Holes { texture: picture.0, least: f32::from_bits(picture.2), back });
            self.masks.insert(picture, (Look::Comes { since: now, back }, now));
        }
        Err(())
    }
}

impl Micromaps {
    pub(super) fn new(device: &ID3D12Device, mapper: &Arc<Mapper>) -> Result<Micromaps, String> {
        // SAFETY: plain creations; programs of ours, whose root signature stands in each of them.
        let (signature, programs) = unsafe {
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, CODE[0]).map_err(err("the micromaps' root signature"))?;
            let make = |code: &[u8]| {
                let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                };
                let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
                std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
                made.map_err(err("a program for micromaps"))
            };
            (signature.clone(), [make(CODE[0])?, make(CODE[1])?])
        };
        let table = Mapped::new(device, u64::from(ENTRIES * ENTRY) * 4)?;
        // SAFETY: the whole mapping, which is ours.
        unsafe { std::ptr::write_bytes(table.cpu as *mut u8, 0, table.bytes as usize) };
        let (buffer, cpu) = read_back(device, BACK)?;
        let books = Books {
            free: (0..ENTRIES).rev().collect(),
            leaves: (0..ENTRIES).map(|_| None).collect(),
            back: Some(Back { buffer, cpu, head: 0, pieces: VecDeque::new() }),
            ..Default::default()
        };
        let (work, others) = mpsc::channel();
        let done = Arc::<Mutex<Vec<Done>>>::default();
        struct Theirs(ID3D12Device, Arc<Mutex<Vec<Done>>>);
        // SAFETY: a device is free-threaded, and so is what lies behind the mutex.
        unsafe impl Send for Theirs {}
        let theirs = Theirs(device.clone(), done.clone());
        std::thread::Builder::new()
            .name("micromaps".into())
            .spawn(move || {
                let Theirs(device, done) = { theirs };
                make_all(&device, &others, &done);
            })
            .map_err(|e| format!("no thread for micromaps: {e}"))?;
        Ok(Micromaps {
            device: device.cast().map_err(err("the device's ray tracing"))?,
            table,
            seen: rays::own_buffer(device, SEEN)?,
            seen_back: read_back(device, SEEN * (FRAMES + 1))?,
            kept: Field::new(device, mapper, SPAN, false)?,
            signature,
            programs,
            books: Mutex::new(books),
            work,
            done,
            counts: Counts::default(),
        })
    }

    fn books(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For `instances` of `shaders/rays.hlsl`: the list, how many entries it has, and where it says what it saw.
    pub(super) fn list(&self) -> (u64, u32, u64) {
        // SAFETY: a plain query.
        (self.table.va, ENTRIES, unsafe { self.seen.GetGPUVirtualAddress() })
    }
    pub(super) fn seen(&self) -> (&ID3D12Resource, &ID3D12Resource, u64) {
        (&self.seen, &self.seen_back.0, SEEN)
    }
    pub(super) fn kept(&self) -> &Field {
        &self.kept
    }
    pub(super) fn frame(&self, now: u64) {
        self.kept.frame(now);
    }

    fn write(&self, entry: u32, word: u32, value: u32) {
        self.table.put(entry * ENTRY + word, value);
    }

    /// The bytes a geometry's numbers and corners are kept in: as they go to the builder.
    pub(super) fn sizes(g: &Geometry) -> [u64; 2] {
        let ([numbers, corners], [plain_numbers, plain_corners]) = (g.unpacked(), g.bytes());
        [if g.packed() { numbers } else { plain_numbers }, if g.small() { corners } else { plain_corners }].map(|b| b.next_multiple_of(ALIGN))
    }

    /// A structure is built that may have leaves in it: an entry for it, and room for its geometry.
    ///
    /// # Safety
    /// The engine's geometries, alive for the call.
    pub(super) unsafe fn wants(&self, of: &Inputs, geometries: &[Geometry]) -> Option<Wanted> {
        if !geometries.iter().any(Leaf::asks) {
            return None;
        }
        // (One that moves is asked for its materials all the same, to know how many leaves go without.)
        let moves = of.flags & ALLOW_UPDATE != 0;
        let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
        let sizes: Vec<_> = geometries.iter().map(Self::sizes).collect();
        let bytes: u64 = sizes.iter().flatten().sum();
        // (Geometry with a few triangles out of a long list of corners is left alone.)
        if geometries.len() > GEOMETRIES || !geometries.iter().all(Geometry::of_triangles) || triangles > TRIANGLES || bytes > 96 * u64::from(triangles) + (64 << 10) {
            self.counts.no_room.fetch_add(1, Relaxed);
            return None;
        }
        let mut b = self.books();
        let bytes = if moves { 0 } else { bytes };
        let there = b.kept + bytes <= KEPT && !b.free.is_empty() && !b.over;
        let piece = if moves { there.then_some(0) } else { there.then(|| self.kept.take(bytes).ok()).flatten() };
        let Some(at) = piece else {
            self.counts.no_room.fetch_add(1, Relaxed);
            return None;
        };
        let entry = b.free.pop().expect("just seen");
        b.kept += bytes;
        b.ids += 1;
        let mut end = at;
        let mut next = |bytes: u64| {
            end += bytes;
            end - bytes
        };
        let places: Vec<_> = sizes.iter().map(|&[numbers, corners]| [next(numbers), next(corners)]).collect();
        // SAFETY: the caller's: rows of four floats, in the record itself.
        let moved = geometries.iter().map(|g| (g.transform() != 0).then(|| unsafe { crate::title::get(g.transform() as usize) })).collect();
        let leaf = Leaf {
            id: b.ids,
            number: rays::NOWHERE,
            geometries: geometries.to_vec(),
            moved,
            kept: (!moves).then_some((at, bytes)),
            places: places.clone(),
            which: 0,
            sum: 0,
            slots: Vec::new(),
            step: Step::Waits,
            not_before: 0,
            tries: 0,
            again: 0,
            strange: 0,
            old: Vec::new(),
        };
        b.leaves[entry as usize] = Some(leaf);
        self.counts.wanted.fetch_add(1, Relaxed);
        Some(Wanted { entry, places: if moves { Vec::new() } else { places } })
    }

    /// The structure of an entry is this one from here on, by its number in the list of places. (Built there, or made smaller.)
    pub(super) fn is(&self, entry: u32, number: u32) {
        let mut b = self.books();
        let over = b.over;
        if let Some(leaf) = &mut b.leaves[entry as usize] {
            leaf.number = number;
            self.write(entry, 0, number);
            let is = match leaf.step {
                Step::There { .. } => DOUBLE,
                Step::Without => NOTHING,
                _ => WAITS,
            };
            self.write(entry, 1, if over { NOTHING } else { is });
        }
    }

    /// A structure's geometry could not be kept.
    pub(super) fn without(&self, entry: u32) {
        self.write(entry, 1, NOTHING);
        if let Some(leaf) = &mut self.books().leaves[entry as usize] {
            leaf.step = Step::Without;
        }
    }

    /// The structure of an entry is given back, or another is built in its place: no list from here on has it.
    pub(super) fn gone(&self, entry: u32, structures: &Field, now: u64) {
        self.write(entry, 1, NOTHING);
        let mut b = self.books();
        let Some(mut leaf) = b.leaves[entry as usize].take() else { return };
        b.let_go(&self.kept, &mut leaf, now);
        let pieces = match leaf.step {
            Step::Looks { back, .. } => {
                b.back().free(back, now + FRAMES);
                vec![]
            }
            Step::Builds { array, double, size, .. } => {
                b.back().free(size, now + FRAMES);
                vec![array, double]
            }
            Step::Shrinks { array, double, small, .. } => vec![array, double, small],
            Step::There { array, double } => vec![array, double],
            _ => vec![],
        };
        b.pieces(structures, &pieces, now);
        leaf.old.iter().for_each(|(_, pieces)| b.pieces(structures, pieces, now));
        b.leaving.push_back((now, entry));
    }

    /// What a frame's list has to do for micromaps: whatever came since goes one step on. `None`: somebody did this frame's already.
    pub(super) fn plan(&self, now: u64, views: &Views, space: &Space, structures: &Field) -> Option<Todo> {
        let mut b = self.books();
        if b.frame == now || b.over {
            return None;
        }
        (b.frame, b.steps) = (now, b.steps + 1);
        let steps = b.steps;
        b.back().frame(now);
        while b.leaving.front().is_some_and(|(since, _)| since + FRAMES <= now) {
            let (_, entry) = b.leaving.pop_front().expect("just seen");
            b.free.push(entry);
        }
        let mut todo = Todo { seen: now % (FRAMES + 1) * SEEN, ..Default::default() };
        // SAFETY: a stretch the card wrote seven frames ago, or never; it is written again by the list this is for.
        let seen = unsafe { std::slice::from_raw_parts((self.seen_back.1 as u64 + todo.seen) as *const [u32; 2], ENTRIES as usize) };

        let came: Vec<(Picture, u64)> = b.masks.iter().filter_map(|(p, (l, _))| if let Look::Comes { since, back } = l { (since + FRAMES <= now).then_some((*p, *back)) } else { None }).collect();
        for (picture, back) in came {
            let mask = Mask::new(&b.back().read::<u32>(back, MASK_WORDS + 1)).map(Arc::new);
            b.back().free(back, now);
            b.masks.insert(picture, (Look::There(mask), now));
        }
        b.masks.retain(|_, (look, asked)| matches!(look, Look::Comes { .. }) || *asked + MASK_KEPT > now);
        for Done(entry, id, made) in std::mem::take(&mut *self.done.lock().unwrap_or_else(|e| e.into_inner())) {
            let Some(leaf) = b.leaves[entry as usize].as_mut().filter(|l| l.id == id && matches!(l.step, Step::Baking)) else { continue };
            leaf.step = match made {
                Ok(Some(ready)) => Step::Baked(ready),
                Ok(None) => Step::Without,
                Err(why) => {
                    if self.counts.failed.fetch_add(1, Relaxed) < 3 {
                        tracing::warn!(why, "PC renderer: a structure goes without micromaps");
                    }
                    Step::Without
                }
            };
        }

        let (mut asked, mut looked, mut built, mut got, mut others) = (0, 0, 0, 0u64, 0u64);
        let mut all = std::mem::take(&mut b.leaves);
        for (entry, leaf) in all.iter_mut().enumerate().filter_map(|(i, l)| Some((i as u32, l.as_mut()?))) {
            let seen = seen[entry as usize];
            let came = (seen[0] == leaf.number && seen[1] != 0).then_some((seen[1] & 0x7fff_ffff).wrapping_sub(1));
            if !leaf.old.is_empty() {
                leaf.old.retain(|(since, pieces)| {
                    let still = since + LISTED > steps;
                    if !still {
                        b.pieces(structures, pieces, now);
                    }
                    still
                });
            }
            match std::mem::replace(&mut leaf.step, Step::Waits) {
                Step::Waits => {
                    if let Some(record) = came.filter(|_| leaf.not_before <= now && asked < ASKED) {
                        asked += 1;
                        self.asks(&mut *b, &mut todo, leaf, record, (views, space), now, &mut looked);
                    }
                }
                Step::Looks { since, back, masks } if since + FRAMES <= now => {
                    if leaf.same(views) {
                        let mut at = back;
                        let mut its = |triangles: u32| {
                            at += PLACE * u64::from(triangles);
                            b.back().read::<[f32; 6]>(at - PLACE * u64::from(triangles), triangles as usize)
                        };
                        let with = leaf.geometries.iter().enumerate().filter(|(i, _)| leaf.which >> i & 1 != 0);
                        let geometries = with.map(|(_, g)| its(g.triangles())).zip(masks).collect();
                        // (It ends with us.)
                        let _ = self.work.send(Work { entry, id: leaf.id, geometries });
                        leaf.step = Step::Baking;
                    }
                    b.back().free(back, now);
                }
                Step::Baked(ready) => {
                    let triangles = leaf.triangles(!0);
                    if !leaf.same(views) {
                        // (It is asked again.)
                    } else if built != 0 && built + triangles > BUILT {
                        leaf.step = Step::Baked(ready);
                    } else {
                        built += triangles;
                        match self.double(&mut *b, leaf, ready, structures, now) {
                            Some(double) => todo.doubles.push(double),
                            None => leaf.step = Step::Without,
                        }
                    }
                }
                Step::Builds { since, array, double, size } if since + FRAMES <= now && todo.smaller.len() < SMALLER => {
                    let bytes = b.back().read::<u64>(size, 1)[0];
                    b.back().free(size, now);
                    // (A driver that says nothing of it, or no room: it stays as large as it is.)
                    let small = if bytes != 0 && bytes < double.1 { b.piece(structures, bytes) } else { None };
                    leaf.step = match small {
                        Some(small) => {
                            todo.smaller.push((structures.va + double.0, structures.va + small.0));
                            Step::Shrinks { since: now, array, double, small }
                        }
                        None => Step::Shrinks { since, array, double: (0, 0), small: double },
                    };
                }
                Step::Shrinks { since, array, double, small } if since + FRAMES <= now => {
                    b.pieces(structures, &[double], now);
                    leaf.step = Step::There { array, double: small };
                    let at = structures.va + small.0;
                    [(2, leaf.which), (3, leaf.sum), (4, at as u32), (5, (at >> 32) as u32)].iter().for_each(|&(word, value)| self.write(entry, word, value));
                    // (Memory the card reads at any time: the word that says it is there goes last.)
                    std::sync::atomic::fence(SeqCst);
                    self.write(entry, 1, DOUBLE);
                    leaf.strange = 0;
                    if b.kept > KEPT_LONG {
                        b.let_go(&self.kept, leaf, now);
                    }
                }
                Step::There { array, double } => {
                    match seen[1] >> 31 {
                        _ if came.is_none() => {}
                        1 => (got, leaf.strange) = (got + 1, 0),
                        _ => (others, leaf.strange) = (others + 1, leaf.strange + 1),
                    }
                    // (Each has its turn: the slots lie far apart in memory.)
                    let changed = entry % 16 == (now % 16) as u32 && !leaf.same(views);
                    if !changed && (leaf.strange < STRANGE || leaf.kept.is_none() || leaf.again >= AGAIN) {
                        leaf.step = Step::There { array, double };
                    } else {
                        self.write(entry, 1, WAITS);
                        self.counts.again.fetch_add(1, Relaxed);
                        leaf.old.push((steps, vec![array, double]));
                        (leaf.again, leaf.strange, leaf.tries, leaf.not_before) = (leaf.again + 1, 0, 0, now + 2 * FRAMES);
                        if leaf.kept.is_none() || leaf.again > AGAIN {
                            leaf.step = Step::Without;
                        }
                    }
                }
                other => leaf.step = other,
            }
            if matches!(leaf.step, Step::Without) && (leaf.kept.is_some() || came.is_some()) {
                self.write(entry, 1, NOTHING);
                b.let_go(&self.kept, leaf, now);
            }
        }
        b.leaves = all;
        self.counts.got.store(got, Relaxed);
        self.counts.others.store(others, Relaxed);
        Some(todo)
    }

    /// Instances said which records a structure goes with: what the card is to look at of them.
    #[allow(clippy::too_many_arguments)]
    fn asks(&self, b: &mut Books, todo: &mut Todo, leaf: &mut Leaf, record: u32, (views, space): (&Views, &Space), now: u64, looked: &mut u32) {
        let Some((records, count)) = views.records() else { return };
        let mut all = vec![[0u32; RECORD as usize / 4]; leaf.geometries.len()];
        let (mut materials, mut unsaid) = (Vec::new(), false);
        for (i, _) in leaf.geometries.iter().enumerate().filter(|(_, g)| Leaf::asks(g)) {
            let r = u64::from(record) + i as u64;
            // SAFETY: room for one. (Somebody may write it meanwhile: then its number is another than the card finds, and it is asked again.)
            let there = r < count && unsafe { space.read(space.title_address(records) + RECORD * r, (&raw mut all[i]).cast(), RECORD) };
            unsaid |= !there || bake::unsaid(&all[i]);
            if let Some(m) = there.then(|| bake::material(&all[i])).flatten() {
                materials.push((i, m));
            }
        }
        let later = |leaf: &mut Leaf, unsaid: bool| {
            leaf.tries += 1;
            leaf.not_before = now + (30 << leaf.tries);
            if leaf.tries > TRIES || !unsaid {
                leaf.step = Step::Without;
            }
        };
        if materials.is_empty() {
            return later(leaf, unsaid);
        }
        // (One whose texture is on its way would be asked again at once.)
        if materials.iter().any(|(_, m)| views.is_coming(m.texture)) {
            leaf.not_before = now + 30;
            return;
        }
        let pictures: Vec<_> = materials.iter().map(|(_, m)| b.mask(todo, (m.texture, views.times(m.texture), m.least.to_bits()), now)).collect();
        if pictures.iter().any(Result::is_err) {
            leaf.not_before = now + FRAMES;
            return;
        }
        let with: Vec<_> = materials.into_iter().zip(pictures).filter_map(|((i, m), p)| Some((i, m, p.ok()??))).collect();
        if with.is_empty() {
            return later(leaf, true);
        }
        let which = with.iter().fold(0, |all, (i, ..)| all | 1 << i);
        let triangles = leaf.triangles(which);
        if leaf.kept.is_none() {
            self.counts.moving.fetch_add(1, Relaxed);
            self.counts.moving_triangles.fetch_add(triangles.into(), Relaxed);
            leaf.step = Step::Without;
            return;
        }
        if *looked != 0 && *looked + triangles > LOOKED {
            return;
        }
        let Some(back) = b.back().take(PLACE * u64::from(triangles)) else { return };
        *looked += triangles;
        (leaf.which, leaf.sum) = (which, bake::sum(&all, which));
        leaf.slots = with.iter().flat_map(|(_, m, _)| [m.texture, m.numbers, m.corners]).map(|slot| (slot, views.times(slot))).collect();
        let mut at = back;
        for &(i, of, _) in &with {
            let triangles = leaf.geometries[i].triangles();
            todo.places.push(Places { triangles, of, back: at });
            at += PLACE * u64::from(triangles);
        }
        leaf.step = Step::Looks { since: now, back, masks: with.into_iter().map(|(.., mask)| mask).collect() };
    }

    /// The build of a structure's double, with memory for it. `None`: there is none.
    fn double(&self, b: &mut Books, leaf: &mut Leaf, ready: Ready, structures: &Field, now: u64) -> Option<Double> {
        let (kept, _) = leaf.kept?;
        debug_assert!(leaf.places.iter().flatten().all(|at| *at >= kept));
        let array_desc = ready.array();
        let [array_bytes, array_notes, _] = if ready.kinds.is_empty() { [0; 3] } else { rays::ask(&self.device, &array_inputs(&array_desc)) };
        // (The builder looks whether what a geometry is moved by is there, not where it is.)
        let moved: Vec<u64> = leaf.moved.iter().map(|m| if m.is_some() { ALIGN } else { 0 }).collect();
        let of = descriptions(&leaf.geometries, &leaf.places, self.kept.va, leaf.which, &ready, structures.va, &moved);
        let [bytes, notes, _] = rays::ask(&self.device, &rays::inputs(BOTTOM, FLAGS, of.all.len() as u32, 0, &of.all));
        let size = b.back().take(8)?;
        let array = b.piece(structures, array_bytes);
        let double = array.and_then(|_| b.piece(structures, bytes));
        let (Some(array), Some(double)) = (array, double) else {
            b.back().free(size, now);
            b.pieces(structures, &array.into_iter().collect::<Vec<_>>(), now);
            self.counts.no_room.fetch_add(1, Relaxed);
            return None;
        };
        self.counts.baked.fetch_add(1, Relaxed);
        self.counts.triangles.fetch_add(leaf.triangles(leaf.which).into(), Relaxed);
        self.counts.nothing.fetch_add((1000.0 * ready.nothing) as u64, Relaxed);
        leaf.step = Step::Builds { since: now, array, double, size };
        Some(Double {
            ready,
            geometries: leaf.geometries.clone(),
            moved: leaf.moved.clone(),
            places: leaf.places.clone(),
            which: leaf.which,
            double: structures.va + double.0,
            array: if array.1 != 0 { structures.va + array.0 } else { 0 },
            notes: [array_notes, notes],
            size_back: size,
        })
    }

    /// A list was not recorded as it should have been: no instance gets a double from here on.
    pub(super) fn give_up(&self) {
        self.books().over = true;
        (0..ENTRIES).for_each(|entry| self.write(entry, 1, NOTHING));
    }

    /// Where the card's answers go.
    pub(super) fn back(&self) -> ID3D12Resource {
        self.books().back().buffer.clone()
    }

    /// The counters in one line.
    pub(super) fn line(&self) -> String {
        let (c, b) = (&self.counts, self.books());
        let n = |v: &AtomicU64| v.load(Relaxed);
        let mut steps = [0u32; 4];
        for leaf in b.leaves.iter().flatten() {
            steps[match leaf.step {
                Step::Waits => 0,
                Step::There { .. } => 2,
                Step::Without => 3,
                _ => 1,
            }] += 1;
        }
        let baked = n(&c.baked);
        format!(
            "; micromaps: {} structures with triangles that are not solid ({} with leaves that move, of {} triangles, go without; {} had no room), now {} wait for their materials, {} in the making, {} with micromaps, {} without holes; in the last lists {} got theirs, {} had other \
             materials; {baked} made ({} triangles, {:.1} % of their pictures nothing), {} made again, {} failed; {} MiB of them, {} MiB of geometry kept, {} textures looked at",
            n(&c.wanted),
            n(&c.moving),
            n(&c.moving_triangles),
            n(&c.no_room),
            steps[0],
            steps[1],
            steps[2],
            steps[3],
            n(&c.got),
            n(&c.others),
            n(&c.triangles),
            n(&c.nothing) as f64 / 10.0 / baked.max(1) as f64,
            n(&c.again),
            n(&c.failed),
            b.doubles >> 20,
            b.kept >> 20,
            b.masks.len()
        )
    }
}

/// (Its index format is written out where a geometry without micromaps has none.)
const _: () = assert!(DXGI_FORMAT_UNKNOWN.0 == 0);
