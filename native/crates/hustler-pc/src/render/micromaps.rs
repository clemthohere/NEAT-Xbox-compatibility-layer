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
//! 3. The card looks at the pictures and the triangles' places in them (`shaders/micromaps.hlsl`); threads make the micromaps of that, once for
//!    all structures that are alike ([`super::micromaps_work`]).
//! 4. The card builds the structure a second time, with them: its *double*. It is made smaller, and from then on lists of instances get it in
//!    the place of the first, as long as the instance's records are those it was made by.
//!
//! So nothing waits for a micromap, and the engine never sees one. Whatever does not fit goes the old way: rays hit the same either way.
//!
//! Leaves that move (the engine brings their structure up to date, frame after frame) keep their places in the pictures. So their micromaps
//! stay, and only the double has to move along ([`Link`]): it is built the next time the engine moves the structure, out of the same corners. From
//! then on it is brought up to date in the first one's place, and the card has no more to do than before. The first one stands still then, so every
//! instance gets the double; one with other records has its micromaps switched off.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
use windows::core::{Interface, s, w};

use super::field::{ALIGN, FRAMES, Field};
use super::mapper::Mapper;
use super::micromaps_bake::{self as bake, Baked, MASK_WORDS, Mask, Material, RECORD};
use super::micromaps_work::{Done, Work, Works};
use super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, BOTTOM, FAST_BUILD, FAST_TRACE, Geometry, Inputs};
use super::space::Space;
use super::views::{Mapped, Views};
use crate::d3d::err;

/// Entries of the list, and the bytes of one (`leaves` of `shaders/rays.hlsl`). What was seen of each takes eight.
const ENTRIES: u32 = 8192;
const ENTRY: u32 = 8;
const SEEN: u64 = ENTRIES as u64 * 8;
/// What there is of a structure: nothing, it waits for an instance to say its materials, its double; the double of one that moves, and the
/// same with micromaps that are not right any more.
const NOTHING: u32 = 0;
const WAITS: u32 = 1;
const DOUBLE: u32 = 2;
const MOVES: u32 = 3;
const MOVES_WITHOUT: u32 = 4;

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

/// What a thread made, in memory the card reads.
pub(super) struct Ready {
    memory: Mapped,
    kinds: Vec<[u32; 3]>,
    /// Where what each micromap is begins (the states are the first), and for each geometry with micromaps what each triangle has.
    each: u64,
    of_triangle: Vec<u64>,
    nothing: f64,
}

/// The double of a structure that moves.
pub(super) struct Link {
    /// The geometries with micromaps, and where it is said for each of them what each triangle has.
    which: u32,
    of_triangle: Vec<u64>,
    to: u64,
    array: u64,
    flags: u32,
    /// What its build needs to work in, and what bringing it up to date does.
    notes: [u64; 2],
    /// Its memory, and that of the micromaps; and what each triangle has, which lies with the kept geometry.
    pieces: [Piece; 2],
    lists: Piece,
}

/// What there is to do for a [`Link`] when the engine moves its structure.
pub(super) struct Moved {
    pub(super) link: Arc<Link>,
    /// It is built, not brought up to date.
    pub(super) whole: bool,
    /// The first one is of no use any more.
    pub(super) alone: bool,
}

enum Step {
    /// It is not known what it is made of.
    Waits,
    /// The card tells the places of its triangles, since that frame; to there.
    Looks { since: u64, back: u64, masks: Vec<Arc<Mask>> },
    /// A thread has it, or is to have it.
    Baking,
    /// With the number of what it was made of.
    Baked(Arc<Ready>, u64),
    /// Its double is being built, or made smaller to `small`: since when. `size`: where its smaller size comes to.
    Builds { since: u64, array: Piece, double: Piece, size: u64 },
    Shrinks { since: u64, array: Piece, double: Piece, small: Piece },
    There { array: Piece, double: Piece },
    /// One that moves. Its micromaps are made since that frame: its double is built the next time it moves.
    Linked { since: u64, link: Arc<Link> },
    /// Both move, since that frame, until no list is left that does not have the double.
    Follows { since: u64, link: Arc<Link> },
    /// Instances get the double, and only that moves.
    Moves { link: Arc<Link> },
    /// Its micromaps are not right any more, and instances have them switched off. Both move, since that frame (if it moved since), until no
    /// list is left without the first one.
    Leaves { since: Option<u64>, link: Arc<Link> },
    Without(Why),
}

/// Why a structure has no micromaps.
#[derive(Clone, Copy)]
enum Why {
    /// Its materials have no picture that says where holes are, or none that a micromap can say.
    Material,
    /// They did not say what they are for a long time.
    Unsaid,
    /// It has no holes, or none that are worth it.
    Holes,
    /// They changed too often.
    Changes,
    Failed,
}
const WHYS: usize = 5;
/// Words of a record for people: what it is, how it is tested, its texture, how its places are moved, and the least alpha.
const SAID: [usize; 8] = [0, 1, 13, 17, 18, 19, 20, 21];

/// A structure with triangles that are not solid.
struct Leaf {
    id: u64,
    there: Arc<()>,
    /// Its number in the list of places.
    number: u32,
    geometries: Vec<Geometry>,
    moved: Vec<Option<[f32; 12]>>,
    /// The engine brings it up to date: nothing of its geometry is kept. The flags it is built with.
    moves: bool,
    flags: u32,
    /// When an instance of it was first seen; and what its materials said last: the geometry, and the words of its record that decide ([`SAID`]).
    seen: Option<Instant>,
    said: Vec<(usize, [u32; SAID.len()])>,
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
    /// Micromaps on the card, by the number of what they were made of; and by where they are how many structures have them.
    /// (And since when they are.)
    arrays: HashMap<u64, (Piece, u64)>,
    shared: HashMap<u64, (u32, u64)>,
    /// The last frame something was done in, and how many of those there were.
    frame: u64,
    steps: u64,
    /// Nothing is done for them any more.
    over: bool,
}

#[derive(Default)]
struct Counts {
    wanted: AtomicU64,
    /// Those of them that move, and how often only a double was brought up to date.
    moving: AtomicU64,
    moved: AtomicU64,
    /// Those that were left alone: of too many geometries (or not only of triangles), of too many triangles, of a few triangles out of a long list
    /// of corners, and without memory.
    left_alone: [AtomicU64; 4],
    baked: AtomicU64,
    /// Those of them whose micromaps were on the card already.
    alike: AtomicU64,
    /// Milliseconds from the first instance seen to micromaps being worked out: of all that were, of how many, and the most.
    took: [AtomicU64; 3],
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
    works: Arc<Works<Ready>>,
    counts: Counts,
}

impl Drop for Micromaps {
    fn drop(&mut self) {
        self.works.end();
    }
}

// SAFETY: D3D12 objects are free-threaded; the rest is atomics and mutexes.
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
    ready: Arc<Ready>,
    /// Its micromaps are not on the card yet.
    first: bool,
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
/// Micromaps to build for a structure that moves, and the lists of what each triangle has: from where in their memory, to where, and how much.
pub(super) struct Linking {
    ready: Arc<Ready>,
    /// They are not on the card yet.
    first: bool,
    array: u64,
    pub(super) notes: u64,
    pub(super) from: u64,
    pub(super) to: u64,
    pub(super) bytes: u64,
}

/// What a frame's list has to do for them.
#[derive(Default)]
pub(super) struct Todo {
    pub(super) holes: Vec<Holes>,
    pub(super) places: Vec<Places>,
    pub(super) doubles: Vec<Double>,
    pub(super) links: Vec<Linking>,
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

/// A thread that makes micromaps.
fn make_all(device: &ID3D12Device, works: &Works<Ready>) {
    // (The engine's threads and those that record come first.)
    // SAFETY: this thread's own.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    works.work(|w| {
        let leaves: Vec<bake::Leaves> = w.leaves.iter().map(|(t, m)| (&t[..], Some(&**m))).collect();
        let made = bake::bake(&leaves).map(|b| written(device, b)).transpose()?;
        Ok(made.map(|ready| {
            let bytes = ready.memory.bytes;
            (ready, bytes)
        }))
    });
}
/// Threads for them.
fn threads() -> usize {
    (std::thread::available_parallelism().map_or(4, |n| n.get()) / 4).clamp(1, 4)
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

    /// Records the build of the micromaps to `array`. (What comes behind waits for it.) `notes`: where the card may work.
    ///
    /// # Safety
    /// A list that may build; memory of the size that was asked for.
    unsafe fn build(&self, list: &ID3D12GraphicsCommandList7, array: u64, notes: u64) {
        if self.kinds.is_empty() {
            return;
        }
        let of = self.array();
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: array,
            Inputs: array_inputs(&of),
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: notes,
        };
        // SAFETY: the caller's; descriptions that live for the call.
        unsafe { list.BuildRaytracingAccelerationStructure(&desc, None) };
    }

    /// Where it is said what each triangle has.
    fn lists(&self) -> Vec<u64> {
        self.of_triangle.iter().map(|at| self.memory.va + at).collect()
    }
    /// The part of the memory with these lists: from where, and how much.
    fn part(&self) -> (u64, u64) {
        let from = self.of_triangle.first().map_or(self.memory.bytes, |&at| at);
        (from, self.memory.bytes - from)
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
/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_DISABLE_OMMS`, for the double of a structure that moves.
const ALLOW_WITHOUT: u32 = 0x80;

/// Geometries kept at `kept`: `moved` are the addresses of what they are moved by.
fn of_kept(geometries: &[Geometry], places: &[[u64; 2]], kept: u64, moved: &[u64]) -> Vec<D3D12_RAYTRACING_GEOMETRY_DESC> {
    let one = |((g, &[numbers, corners]), &moved): ((&Geometry, &[u64; 2]), &u64)| g.for_card([moved, if g.counts().0 != 0 { kept + numbers } else { 0 }, kept + corners]);
    geometries.iter().zip(places).zip(moved).map(one).collect()
}

/// Geometries with the micromaps at `array`: those in `which`, and where it is said for each of them what each triangle has.
fn descriptions(mut all: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>, which: u32, of_triangle: &[u64], array: u64) -> Descriptions {
    let with: Vec<usize> = (0..all.len()).filter(|i| which >> i & 1 != 0).collect();
    // SAFETY: only geometries of triangles are kept.
    let triangles: Vec<_> = with.iter().map(|&i| unsafe { all[i].Anonymous.Triangles }).collect();
    let linkages: Vec<_> = of_triangle
        .iter()
        .map(|&at| Linkage {
            of_triangle: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: at, StrideInBytes: 4 },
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

impl Linking {
    /// See [`Ready::build`].
    ///
    /// # Safety
    /// As there.
    pub(super) unsafe fn build(&self, list: &ID3D12GraphicsCommandList7, notes: u64) {
        if self.first {
            // SAFETY: the caller's.
            unsafe { self.ready.build(list, self.array, notes) };
        }
    }

    /// What it is built from, for as long as lists read it.
    pub(super) fn memory(&self) -> &ID3D12Resource {
        &self.ready.memory.resource
    }
}

impl Link {
    /// The flags it is built with.
    pub(super) fn flags(&self) -> u32 {
        self.flags
    }

    /// Records that it is built (`whole`) or brought up to date, out of the geometries the first one is of. `flags`: for that; `notes`: where
    /// the card may work.
    ///
    /// # Safety
    /// As [`Ready::build`].
    pub(super) unsafe fn build(&self, list: &ID3D12GraphicsCommandList7, geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC], whole: bool, flags: u32, notes: u64) {
        let of = descriptions(geometries.to_vec(), self.which, &self.of_triangle, self.array);
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: self.to,
            Inputs: rays::inputs(BOTTOM, flags, of.all.len() as u32, 0, &of.all),
            SourceAccelerationStructureData: if whole { 0 } else { self.to },
            ScratchAccelerationStructureData: notes,
        };
        // SAFETY: the caller's; descriptions that live for the call.
        unsafe { list.BuildRaytracingAccelerationStructure(&desc, None) };
    }
}

impl Double {
    /// Records the build of its micromaps.
    ///
    /// # Safety
    /// As [`Ready::build`].
    pub(super) unsafe fn build_micromaps(&self, list: &ID3D12GraphicsCommandList7, notes: u64) {
        if self.first {
            // SAFETY: the caller's.
            unsafe { self.ready.build(list, self.array, notes) };
        }
    }

    /// Records the build of the double itself. `size`: where its smaller size goes.
    ///
    /// # Safety
    /// As [`Self::build_micromaps`].
    pub(super) unsafe fn build(&self, list: &ID3D12GraphicsCommandList7, kept: u64, moved: &[u64], notes: u64, size: u64) {
        let of = descriptions(of_kept(&self.geometries, &self.places, kept, moved), self.which, &self.ready.lists(), self.array);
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
    /// What was seen of it in a list of instances: that it got its double, or did not for its records.
    fn counts(&mut self, seen: Option<bool>, got: &mut u64, others: &mut u64) {
        match seen {
            None => {}
            Some(true) => (*got, self.strange) = (*got + 1, 0),
            Some(false) => (*others, self.strange) = (*others + 1, self.strange + 1),
        }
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
            // (Micromaps stay until the last one that has them goes.)
            if let Some((users, sum)) = self.shared.get_mut(&at) {
                *users -= 1;
                if *users != 0 {
                    continue;
                }
                self.arrays.remove(sum);
                self.shared.remove(&at);
            }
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

    /// The double of one that moves is of no use any more. (Its memory goes when no list has it.)
    fn unlink(&mut self, kept: &Field, link: &Link, now: u64) -> Vec<Piece> {
        let (at, bytes) = link.lists;
        self.kept -= bytes;
        kept.leave(at, bytes, now);
        link.pieces.to_vec()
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

    /// Memory for micromaps, and whether they have to be built there: others that are alike may have them already.
    fn array(&mut self, structures: &Field, sum: u64, bytes: u64, now: u64) -> Option<(Piece, bool)> {
        if let Some(&(piece, _)) = self.arrays.get(&sum) {
            self.shared.get_mut(&piece.0).expect("kept side by side").0 += 1;
            return Some((piece, false));
        }
        let piece = self.piece(structures, bytes)?;
        if piece.1 != 0 {
            self.arrays.insert(sum, (piece, now));
            self.shared.insert(piece.0, (1, sum));
        }
        Some((piece, true))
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
        let works = Arc::new(Works::new());
        struct Theirs(ID3D12Device, Arc<Works<Ready>>);
        // SAFETY: a device is free-threaded, and so is what was made, in memory of its own.
        unsafe impl Send for Theirs {}
        // (Dropped before it is whole, this ends the threads there are.)
        let all = Micromaps {
            device: device.cast().map_err(err("the device's ray tracing"))?,
            table,
            seen: rays::own_buffer(device, SEEN)?,
            seen_back: read_back(device, SEEN * (FRAMES + 1))?,
            kept: Field::new(device, mapper, SPAN, false)?,
            signature,
            programs,
            books: Mutex::new(books),
            works: works.clone(),
            counts: Counts::default(),
        };
        for _ in 0..threads() {
            let theirs = Theirs(device.clone(), works.clone());
            let its = move || {
                let Theirs(device, works) = { theirs };
                make_all(&device, &works);
            };
            std::thread::Builder::new().name("micromaps".into()).spawn(its).map_err(|e| format!("no thread for micromaps: {e}"))?;
        }
        Ok(all)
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
        let moves = of.flags & ALLOW_UPDATE != 0;
        let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
        let sizes: Vec<_> = geometries.iter().map(Self::sizes).collect();
        let bytes: u64 = sizes.iter().flatten().sum();
        // (Of one that moves only the triangles' numbers are kept, later.)
        let bytes = if moves { 0 } else { bytes };
        let too_much = [
            geometries.len() > GEOMETRIES || !geometries.iter().all(Geometry::of_triangles),
            triangles > TRIANGLES,
            bytes > 96 * u64::from(triangles) + (64 << 10),
        ];
        if let Some(what) = too_much.iter().position(|&t| t) {
            self.counts.left_alone[what].fetch_add(1, Relaxed);
            return None;
        }
        let mut b = self.books();
        let there = b.kept + bytes <= KEPT && !b.free.is_empty() && !b.over;
        let piece = if moves { there.then_some(0) } else { there.then(|| self.kept.take(bytes).ok()).flatten() };
        let Some(at) = piece else {
            self.counts.left_alone[3].fetch_add(1, Relaxed);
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
            there: Arc::default(),
            number: rays::NOWHERE,
            geometries: geometries.to_vec(),
            moved,
            moves,
            flags: of.wanted(),
            seen: None,
            said: Vec::new(),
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
        self.counts.moving.fetch_add(moves.into(), Relaxed);
        Some(Wanted { entry, places: if moves { Vec::new() } else { places } })
    }

    /// A structure that moves is built anew in its place, out of the same buffers: its entry stays.
    pub(super) fn stays(&self, entry: u32, geometries: &[Geometry]) -> bool {
        let b = self.books();
        let same = |leaf: &Leaf| leaf.geometries.iter().zip(geometries).all(|(a, b)| a.numbers_at() == b.numbers_at());
        b.leaves[entry as usize].as_ref().is_some_and(|leaf| leaf.moves && leaf.geometries.len() == geometries.len() && same(leaf))
    }

    /// The most the double of an entry needs to work in when its structure moves.
    pub(super) fn notes(&self, entry: u32) -> u64 {
        match self.books().leaves[entry as usize].as_ref().map(|l| &l.step) {
            Some(Step::Linked { link, .. } | Step::Follows { link, .. } | Step::Moves { link } | Step::Leaves { link, .. }) => link.notes[0].max(link.notes[1]),
            _ => 0,
        }
    }

    /// The structure of an entry is built (`whole`) or brought up to date by the list that is recorded now: what that has to do for its double.
    pub(super) fn moves(&self, entry: u32, whole: bool, now: u64) -> Option<Moved> {
        let mut b = self.books();
        let over = b.over;
        let leaf = b.leaves[entry as usize].as_mut()?;
        let moved = |link: &Arc<Link>, whole, alone| Some(Moved { link: link.clone(), whole, alone });
        match &mut leaf.step {
            Step::Linked { since, link } if *since + FRAMES <= now && !over => {
                let link = link.clone();
                let moved = moved(&link, true, false);
                leaf.step = Step::Follows { since: now, link };
                moved
            }
            Step::Follows { link, .. } => moved(link, whole, false),
            Step::Moves { link } => {
                let alone = !whole && !over;
                self.counts.moved.fetch_add(alone.into(), Relaxed);
                moved(link, whole, alone)
            }
            Step::Leaves { since, link } => {
                since.get_or_insert(now);
                moved(link, whole, false)
            }
            _ => None,
        }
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
                Step::Moves { .. } => MOVES,
                Step::Leaves { .. } => MOVES_WITHOUT,
                Step::Without(_) => NOTHING,
                _ => WAITS,
            };
            self.write(entry, 1, if over { NOTHING } else { is });
        }
    }

    /// A structure's geometry could not be kept.
    pub(super) fn without(&self, entry: u32) {
        self.write(entry, 1, NOTHING);
        if let Some(leaf) = &mut self.books().leaves[entry as usize] {
            leaf.step = Step::Without(Why::Failed);
        }
    }

    /// The structure of an entry is given back, or another is built in its place: no list from here on has it.
    pub(super) fn gone(&self, entry: u32, structures: &Field, now: u64) {
        let mut b = self.books();
        let Some(mut leaf) = b.leaves[entry as usize].take() else { return };
        // (Lists that are on their way have the double of one that moves: the first one stood still. They are through when the entry is free.)
        if !matches!(leaf.step, Step::Moves { .. } | Step::Leaves { .. }) {
            self.write(entry, 1, NOTHING);
        }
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
            Step::Linked { link, .. } | Step::Follows { link, .. } | Step::Moves { link } | Step::Leaves { link, .. } => b.unlink(&self.kept, &link, now),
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
            self.write(entry, 1, NOTHING);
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
        for Done { entry, id, sum, made } in self.works.done() {
            let Some(leaf) = b.leaves[entry as usize].as_mut().filter(|l| l.id == id && matches!(l.step, Step::Baking)) else { continue };
            if let Some(since) = leaf.seen.filter(|_| leaf.again == 0) {
                let took = since.elapsed().as_millis() as u64;
                self.counts.took[0].fetch_add(took, Relaxed);
                self.counts.took[1].fetch_add(1, Relaxed);
                self.counts.took[2].fetch_max(took, Relaxed);
            }
            leaf.step = match made {
                Ok(Some(ready)) => Step::Baked(ready, sum),
                Ok(None) => Step::Without(Why::Holes),
                Err(why) => {
                    if self.counts.failed.fetch_add(1, Relaxed) < 3 {
                        tracing::warn!(why, "PC renderer: a structure goes without micromaps");
                    }
                    Step::Without(Why::Failed)
                }
            };
        }

        let (mut asked, mut looked, mut built, mut got, mut others) = (0, 0, 0, 0u64, 0u64);
        let mut all = std::mem::take(&mut b.leaves);
        for (entry, leaf) in all.iter_mut().enumerate().filter_map(|(i, l)| Some((i as u32, l.as_mut()?))) {
            let seen = seen[entry as usize];
            let came = (seen[0] == leaf.number && seen[1] != 0).then_some((seen[1] & 0x7fff_ffff).wrapping_sub(1));
            if came.is_some() {
                leaf.seen.get_or_insert_with(Instant::now);
            }
            // (Each has its turn: the slots lie far apart in memory.)
            let turn = entry % 16 == (now % 16) as u32;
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
                        let leaves = with.map(|(_, g)| its(g.triangles())).zip(masks).collect();
                        self.works.give(Work { entry, id: leaf.id, leaves, there: Arc::downgrade(&leaf.there) });
                        leaf.step = Step::Baking;
                    }
                    b.back().free(back, now);
                }
                Step::Baked(ready, sum) => {
                    let triangles = leaf.triangles(!0);
                    if !leaf.same(views) {
                        // (It is asked again.)
                    } else if built != 0 && built + triangles > BUILT || !leaf.moves && b.arrays.get(&sum).is_some_and(|(_, since)| since + FRAMES > now) {
                        // (Or another list is just making its micromaps, for one that is like it.)
                        leaf.step = Step::Baked(ready, sum);
                    } else {
                        built += triangles;
                        let made = if leaf.moves {
                            self.link(&mut *b, leaf, (ready, sum), structures, now).map(|link| todo.links.push(link))
                        } else {
                            self.double(&mut *b, leaf, (ready, sum), structures, now).map(|double| todo.doubles.push(double))
                        };
                        if made.is_none() {
                            leaf.step = Step::Without(Why::Failed);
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
                    self.shows(entry, leaf, structures.va + small.0, DOUBLE);
                    if b.kept > KEPT_LONG {
                        b.let_go(&self.kept, leaf, now);
                    }
                }
                Step::There { array, double } => {
                    leaf.counts(came.map(|_| seen[1] >> 31 != 0), &mut got, &mut others);
                    if !(turn && !leaf.same(views)) && (leaf.strange < STRANGE || leaf.kept.is_none() || leaf.again >= AGAIN) {
                        leaf.step = Step::There { array, double };
                    } else {
                        self.write(entry, 1, WAITS);
                        self.anew(leaf, vec![array, double], steps, now);
                        if leaf.kept.is_none() {
                            leaf.step = Step::Without(Why::Changes);
                        }
                    }
                }
                Step::Linked { link, .. } if turn && !leaf.same(views) => {
                    let pieces = b.unlink(&self.kept, &link, now);
                    self.anew(leaf, pieces, steps, now);
                }
                Step::Follows { since, link } if since + FRAMES <= now => {
                    self.shows(entry, leaf, link.to, MOVES);
                    leaf.step = Step::Moves { link };
                }
                Step::Moves { link } => {
                    leaf.counts(came.map(|_| seen[1] >> 31 != 0), &mut got, &mut others);
                    if !(turn && !leaf.same(views)) && (leaf.strange < STRANGE || leaf.again >= AGAIN) {
                        leaf.step = Step::Moves { link };
                    } else {
                        self.write(entry, 1, MOVES_WITHOUT);
                        leaf.step = Step::Leaves { since: None, link };
                    }
                }
                Step::Leaves { since: Some(since), link } if since + FRAMES <= now => {
                    self.write(entry, 1, WAITS);
                    let pieces = b.unlink(&self.kept, &link, now);
                    self.anew(leaf, pieces, steps, now);
                }
                other => leaf.step = other,
            }
            if matches!(leaf.step, Step::Without(_)) && (leaf.kept.is_some() || came.is_some()) {
                self.write(entry, 1, NOTHING);
                b.let_go(&self.kept, leaf, now);
            }
        }
        b.leaves = all;
        self.counts.got.store(got, Relaxed);
        self.counts.others.store(others, Relaxed);
        Some(todo)
    }

    /// From here on instances get a double.
    fn shows(&self, entry: u32, leaf: &mut Leaf, double: u64, how: u32) {
        [(2, leaf.which), (3, leaf.sum), (4, double as u32), (5, (double >> 32) as u32)].iter().for_each(|&(word, value)| self.write(entry, word, value));
        // (Memory the card reads at any time: the word that says it is there goes last.)
        std::sync::atomic::fence(SeqCst);
        self.write(entry, 1, how);
        leaf.strange = 0;
    }

    /// A structure's materials changed: it is asked for them again, and its double's memory goes when no list has it any more.
    fn anew(&self, leaf: &mut Leaf, pieces: Vec<Piece>, steps: u64, now: u64) {
        self.counts.again.fetch_add(1, Relaxed);
        leaf.old.push((steps, pieces));
        (leaf.again, leaf.strange, leaf.tries, leaf.not_before) = (leaf.again + 1, 0, 0, now + 2 * FRAMES);
        leaf.step = if leaf.again > AGAIN { Step::Without(Why::Changes) } else { Step::Waits };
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
        leaf.said = leaf.geometries.iter().enumerate().filter(|(_, g)| Leaf::asks(g)).map(|(i, _)| (i, SAID.map(|word| all[i][word]))).collect();
        let later = |leaf: &mut Leaf, unsaid: bool| {
            leaf.tries += 1;
            leaf.not_before = now + (30 << leaf.tries);
            if leaf.tries > TRIES || !unsaid {
                leaf.step = Step::Without(if unsaid { Why::Unsaid } else { Why::Material });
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

    /// What a leaf's micromaps take, and its double with these flags: bytes, and for a build's notes and an update's.
    fn sizes_with(&self, leaf: &Leaf, ready: &Ready, structures: &Field, flags: u32) -> ([u64; 3], [u64; 3]) {
        let array_desc = ready.array();
        let array = if ready.kinds.is_empty() { [0; 3] } else { rays::ask(&self.device, &array_inputs(&array_desc)) };
        // (The builder looks whether what a geometry is of, and is moved by, is there, not where it is.)
        let moved: Vec<u64> = leaf.moved.iter().map(|m| if m.is_some() { ALIGN } else { 0 }).collect();
        let of = descriptions(of_kept(&leaf.geometries, &leaf.places, self.kept.va, &moved), leaf.which, &ready.lists(), structures.va);
        (array, rays::ask(&self.device, &rays::inputs(BOTTOM, flags, of.all.len() as u32, 0, &of.all)))
    }

    /// Counts what a thread made. `first`: no other structure has the same.
    fn made(&self, leaf: &Leaf, ready: &Ready, first: bool) {
        self.counts.baked.fetch_add(1, Relaxed);
        self.counts.alike.fetch_add((!first).into(), Relaxed);
        self.counts.triangles.fetch_add(leaf.triangles(leaf.which).into(), Relaxed);
        self.counts.nothing.fetch_add((1000.0 * ready.nothing) as u64, Relaxed);
    }

    /// The build of the micromaps of a structure that moves, with memory for them and for its double. `None`: there is none.
    fn link(&self, b: &mut Books, leaf: &mut Leaf, (ready, sum): (Arc<Ready>, u64), structures: &Field, now: u64) -> Option<Linking> {
        // (Built once and gone through in every frame: to be traced fast. Never made smaller: it would be built for that.)
        let flags = leaf.flags & !(ALLOW_COMPACTION | FAST_BUILD) | FAST_TRACE | ALLOW_UPDATE | ALLOW_WITHOUT;
        let ([array_bytes, array_notes, _], [bytes, whole, again]) = self.sizes_with(leaf, &ready, structures, flags);
        let (from, length) = ready.part();
        let length = length.next_multiple_of(ALIGN);
        let lists = if b.kept + length <= KEPT { self.kept.take(length).ok() } else { None };
        let array = lists.and_then(|_| b.array(structures, sum, array_bytes, now));
        let double = array.and_then(|_| b.piece(structures, bytes));
        let (Some(lists), Some((array, first)), Some(double)) = (lists, array, double) else {
            lists.inspect(|&at| self.kept.leave(at, length, now));
            b.pieces(structures, &array.into_iter().map(|a| a.0).collect::<Vec<_>>(), now);
            self.counts.left_alone[3].fetch_add(1, Relaxed);
            return None;
        };
        b.kept += length;
        self.made(leaf, &ready, first);
        let its = |piece: Piece| if piece.1 != 0 { structures.va + piece.0 } else { 0 };
        let link = Link {
            which: leaf.which,
            of_triangle: ready.of_triangle.iter().map(|at| self.kept.va + lists + (at - from)).collect(),
            to: its(double),
            array: its(array),
            flags,
            notes: [whole, again],
            pieces: [array, double],
            lists: (lists, length),
        };
        leaf.step = Step::Linked { since: now, link: Arc::new(link) };
        Some(Linking { from, to: lists, bytes: ready.memory.bytes - from, array: its(array), notes: if first { array_notes } else { 0 }, first, ready })
    }

    /// The build of a structure's double, with memory for it. `None`: there is none.
    fn double(&self, b: &mut Books, leaf: &mut Leaf, (ready, sum): (Arc<Ready>, u64), structures: &Field, now: u64) -> Option<Double> {
        let (kept, _) = leaf.kept?;
        debug_assert!(leaf.places.iter().flatten().all(|at| *at >= kept));
        let ([array_bytes, array_notes, _], [bytes, notes, _]) = self.sizes_with(leaf, &ready, structures, FLAGS);
        let size = b.back().take(8)?;
        let array = b.array(structures, sum, array_bytes, now);
        let double = array.and_then(|_| b.piece(structures, bytes));
        let (Some((array, first)), Some(double)) = (array, double) else {
            b.back().free(size, now);
            b.pieces(structures, &array.into_iter().map(|a| a.0).collect::<Vec<_>>(), now);
            self.counts.left_alone[3].fetch_add(1, Relaxed);
            return None;
        };
        self.made(leaf, &ready, first);
        leaf.step = Step::Builds { since: now, array, double, size };
        Some(Double {
            ready,
            first,
            geometries: leaf.geometries.clone(),
            moved: leaf.moved.clone(),
            places: leaf.places.clone(),
            which: leaf.which,
            double: structures.va + double.0,
            array: if array.1 != 0 { structures.va + array.0 } else { 0 },
            notes: [if first { array_notes } else { 0 }, notes],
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

    /// Every structure with triangles that are not solid in a line: its address, what became of it, and for each geometry that asks how many triangles
    /// it has and what its material said ([`SAID`]). `from`: where the structures' memory begins.
    pub(super) fn text(&self, from: u64) -> String {
        let b = self.books();
        let mut text = String::new();
        for leaf in b.leaves.iter().flatten() {
            let is = match leaf.step {
                Step::Waits if leaf.seen.is_some() => "waits for its materials",
                Step::Waits => "waits for an instance",
                Step::There { .. } | Step::Moves { .. } => "has micromaps",
                Step::Linked { .. } => "has them when it moves",
                Step::Without(Why::Material) => "without: its materials",
                Step::Without(Why::Unsaid) => "without: they said nothing",
                Step::Without(Why::Holes) => "without: too few holes",
                Step::Without(Why::Changes) => "without: they keep changing",
                Step::Without(Why::Failed) => "without: failed",
                _ => "in the making",
            };
            let its = |(i, words): &(usize, [u32; SAID.len()])| {
                let [kind, tests, texture, fit @ .., least] = *words;
                let with = if leaf.which >> i & 1 != 0 { " with" } else { "" };
                format!("; {i}{with}: {} triangles, {kind:x} {tests:x} {texture:x} {:?} {}", leaf.geometries[*i].triangles(), fit.map(f32::from_bits), f32::from_bits(least))
            };
            let said: String = leaf.said.iter().map(its).collect();
            let at = if leaf.number == rays::NOWHERE { 0 } else { from + ALIGN * u64::from(leaf.number) };
            text.push_str(&format!("leaves of {at:#x}{} {is}{said}\n", if leaf.moves { " that move" } else { "" }));
        }
        text
    }

    /// The counters in one line.
    pub(super) fn line(&self) -> String {
        let (c, b) = (&self.counts, self.books());
        let n = |v: &AtomicU64| v.load(Relaxed);
        // (Those that wait, are being made, have theirs, go without, wait for the wind; of the first those no list has, of the third those that move.)
        let (mut steps, mut whys, mut unseen, mut moving, mut triangles) = ([0u32; 5], [0u32; WHYS], 0, 0, 0u64);
        for leaf in b.leaves.iter().flatten() {
            steps[match leaf.step {
                Step::Waits => {
                    unseen += u32::from(leaf.seen.is_none());
                    0
                }
                Step::There { .. } | Step::Moves { .. } => {
                    moving += u32::from(leaf.moves);
                    triangles += u64::from(leaf.triangles(leaf.which));
                    2
                }
                Step::Without(why) => {
                    whys[why as usize] += 1;
                    3
                }
                Step::Linked { since, .. } if since + FRAMES <= b.frame => 4,
                _ => 1,
            }] += 1;
        }
        let [material, unsaid, holes, changes, failed] = whys;
        let left_alone = c.left_alone.each_ref().map(n);
        let baked = n(&c.baked);
        format!(
            "; micromaps: since the start {} structures with triangles that are not solid ({} of them move), and {} left alone ({} of too many geometries, {} of too many triangles, {} of a few out of a long list of corners, {} without memory); \
             now {} wait for their materials ({unseen} in no list of instances yet), {} in the making, {} until they move, {} with micromaps ({moving} of them move; {triangles} triangles), {} without ({material} of materials without a picture of holes, {unsaid} that never said theirs, \
             {holes} with too few holes, {changes} whose materials keep changing, {failed} failed); in the last lists {} got theirs, {} had other materials; doubles moved {} times in the place of the first; {} wait for a thread; worked out {:.1} s after the first instance was seen, {:.1} s at the most; {baked} made ({} like another, {} triangles, {:.1} % of their pictures nothing), {} made again, {} failed; {} MiB of them, {} MiB of geometry kept, {} textures looked at",
            n(&c.wanted),
            n(&c.moving),
            left_alone.iter().sum::<u64>(),
            left_alone[0],
            left_alone[1],
            left_alone[2],
            left_alone[3],
            steps[0],
            steps[1],
            steps[4],
            steps[2],
            steps[3],
            n(&c.got),
            n(&c.others),
            n(&c.moved),
            self.works.waiting(),
            n(&c.took[0]) as f64 / 1000.0 / n(&c.took[1]).max(1) as f64,
            n(&c.took[2]) as f64 / 1000.0,
            n(&c.alike),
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
