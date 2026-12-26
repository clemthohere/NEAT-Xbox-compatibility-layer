//! The programs of the path traced light, and the order in which they make a frame of it.
//!
//! Each was compiled twice, for both [`Size`]s (`shaders/paths/compile.ps1`). They are made by threads of their own when the light is asked for the first
//! time: a driver that has never seen them needs half a minute, and the game goes on with its own light meanwhile.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;

use super::sorted::Sorted;
use super::tables::Kit;
use super::{CACHE, CELLS, CELLS_LIT, GRID, HAZE, HINTED, HINTS, RAYS, Size, World};
use crate::d3d::err;
use crate::render::micromaps;
use crate::render::plan::Plan;
use crate::render::rootsig;
use crate::render::tape::List;

macro_rules! programs {
    ($($program:ident $file:literal $kit:expr,)*) => {
        /// A program of ours, by its place in the shaders' files.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Program { $($program,)* }

        impl Program {
            const ALL: &[Program] = &[$(Program::$program,)*];

            pub(crate) const fn name(self) -> &'static str {
                match self { $(Program::$program => $file,)* }
            }

            /// Whose inputs it reads; none: it has the root signature all the rays' programs share.
            const fn kit(self) -> Option<Kit> {
                match self { $(Program::$program => $kit,)* }
            }

            fn code(self, size: Size) -> &'static [u8] {
                match size {
                    Size::Usual => match self { $(Program::$program => include_bytes!(concat!("../../../shaders/paths/usual/", $file, ".dxil")),)* },
                    Size::Large => match self { $(Program::$program => include_bytes!(concat!("../../../shaders/paths/large/", $file, ".dxil")),)* },
                }
            }
        }
    };
}

programs! {
    // The frame's: what is set, what is known of its lamps and places.
    Settings "settings" None,
    Ready "ready" None,
    Hints "hints" None,
    Grid "grid" None,
    CellsFind "cellsFind" None,
    CellsAim "cellsAim" None,
    CellsSettle "cellsSettle" None,
    // The rays, one bounce of all of them after the other.
    Tally "tally" None,
    TallyMore "tallyMore" None,
    Starts "starts" None,
    Aim "aim" None,
    Shoot "shoot" None,
    Shade "shade" None,
    ShadeHeavy "shadeHeavy" None,
    LeafSun "leafSun" None,
    GoOn "goOn" None,
    Settle "settle" None,
    // From what they found to the light of each pixel.
    Choose "choose" None,
    Look "look" None,
    Mix "mix" None,
    EvenFind "evenFind" None,
    Even "even" None,
    Skin "skin" None,
    Fog "fog" None,
    Notes "notes" None,
    SunStarts "sunStarts" None,
    SunTrace "sunTrace" None,
    SunCompose "sunCompose" None,
    GlassFind "glassFind" None,
    GlassTally "glassTally" None,
    GlassTrace "glassTrace" None,
    WaterFind "waterFind" None,
    WaterTally "waterTally" None,
    WaterTrace "waterTrace" None,
    WaterMix "waterMix" None,
    // What the engine's own passes are given, taken over.
    Records "records" Some(Kit::Records),
    SunRecords "sunRecords" Some(Kit::SunRecords),
    SunInputs "sunInputs" Some(Kit::SunInputs),
    NightInputs "nightInputs" Some(Kit::NightInputs),
    Materials "materials" Some(Kit::Materials),
    Series "series" Some(Kit::Series),
    LampsBegin "lampsBegin" Some(Kit::Lights),
    LampsMask "lampsMask" Some(Kit::Lights),
    LampsCopy "lampsCopy" Some(Kit::Lights),
    Sky "sky" Some(Kit::Lights),
    SkyFine "skyFine" Some(Kit::Lights),
    Clouds "clouds" Some(Kit::Lights),
    PictureA "gbufferFullA" Some(Kit::GatherA),
    PictureB "gbufferFullB" Some(Kit::GatherB),
    PaintA "paintA" Some(Kit::GatherA),
    PaintB "paintB" Some(Kit::GatherB),
    BeginA "begin" Some(Kit::GatherA),
    BeginB "begin" Some(Kit::GatherB),
    LampsSameA "lampsSame" Some(Kit::GatherA),
    LampsSameB "lampsSame" Some(Kit::GatherB),
    GlassInputs "glassInputs" Some(Kit::GlassInputs),
    WaterBegin "waterBegin" Some(Kit::WaterInputs),
    WaterInputs "waterInputs" Some(Kit::WaterInputs),
    // Ours over what they made.
    PutLight "putLight" Some(Kit::Light),
    PutWaves "putWaves" Some(Kit::Light),
    Matter "matter" Some(Kit::Matter),
    PutGleam "putGleam" Some(Kit::Gleam),
    PutGleamBlur "putGleamB" Some(Kit::GleamBlur),
    WideCone "wideCone" Some(Kit::Cones),
    NoProbes "noProbes" Some(Kit::ProbePlaces),
    NoTiles "noTiles" Some(Kit::MirrorTiles),
    LampsNone "lampsNone" Some(Kit::LampTiles),
    LampsKnown "lampsKnown" Some(Kit::LampTiles),
    LampsTaken "lampsTaken" Some(Kit::LampTiles),
    FogLight "fogLight" Some(Kit::Haze),
    AirKnown "airKnown" Some(Kit::Haze),
    GlassPut "glassPut" Some(Kit::GlassPut),
    WaterPut "waterPut" Some(Kit::Gleam),
}

/// A root signature with what the recorder sets in it, for programs that run on the engine's tables.
pub(crate) struct Given {
    pub(crate) signature: ID3D12RootSignature,
    pub(crate) plan: Plan,
}

/// All of it for one size.
pub(crate) struct Own {
    /// Of the programs that trace; see [`arguments`].
    root: ID3D12RootSignature,
    kits: Vec<Given>,
    states: Vec<ID3D12PipelineState>,
    /// The shading once more, where the card puts threads in order.
    sorted: Option<Sorted>,
}

static OWN: [OnceLock<Own>; 2] = [OnceLock::new(), OnceLock::new()];

pub(super) fn own(size: Size) -> Option<&'static Own> {
    OWN[size as usize].get()
}

/// Begins to make them, once for each size.
pub(super) fn prepare(device: &ID3D12Device, size: Size) {
    static BEGUN: [OnceLock<()>; 2] = [OnceLock::new(), OnceLock::new()];
    if BEGUN[size as usize].set(()).is_err() {
        return;
    }
    let device = device.clone();
    let make = move || {
        let began = Instant::now();
        match Own::new(&device, size) {
            Ok(made) => {
                let _ = OWN[size as usize].set(made);
                tracing::info!(?size, ms = began.elapsed().as_millis() as u64, "path tracing: its programs are there");
            }
            Err(why) => {
                tracing::warn!(?size, why, "path tracing: its programs were refused");
                super::refused();
            }
        }
    };
    if let Err(why) = std::thread::Builder::new().name("path tracing".into()).spawn(make) {
        tracing::warn!(%why, "path tracing: no thread to make its programs");
        super::refused();
    }
}

/// How many programs are made at a time: the game wants most of the processor.
const AT_ONCE: usize = 4;

impl Own {
    fn new(device: &ID3D12Device, size: Size) -> Result<Own, String> {
        // SAFETY: the program has its root signature with it.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, Program::Settings.code(size)) }.map_err(err("the rays' root signature"))?;
        let mut kits = Vec::with_capacity(Kit::ALL.len());
        for &kit in Kit::ALL {
            let made = rootsig::build(&[(crate::render::desc::Stage::Compute, &kit.bindings())], false).map_err(|why| format!("{kit:?}: {why}"))?;
            // SAFETY: the bytes were made for this.
            let signature = unsafe { device.CreateRootSignature(0, &made.bytes) }.map_err(|e| format!("{kit:?}: {e}"))?;
            kits.push(Given { signature, plan: made.plan });
        }
        let next = AtomicUsize::new(0);
        let made: Vec<OnceLock<Result<ID3D12PipelineState, String>>> = Program::ALL.iter().map(|_| OnceLock::new()).collect();
        std::thread::scope(|threads| {
            for _ in 0..AT_ONCE {
                threads.spawn(|| {
                    while let Some(&program) = Program::ALL.get(next.fetch_add(1, Relaxed)) {
                        let root = program.kit().map_or(&root, |kit| &kits[kit as usize].signature);
                        let _ = made[program as usize].set(state(device, root, program, size));
                    }
                });
            }
        });
        let (mut states, mut refused) = (Vec::with_capacity(made.len()), Vec::new());
        for one in made {
            match one.into_inner() {
                Some(Ok(state)) => states.push(state),
                Some(Err(why)) => refused.push(why),
                None => refused.push("a program nobody made".into()),
            }
        }
        if !refused.is_empty() {
            return Err(format!("{} of {}: {}", refused.len(), Program::ALL.len(), refused.join("; ")));
        }
        let sorted = Sorted::new(device, &root, size);
        tracing::info!(by_the_card = sorted.is_some(), "path tracing: how its hits are sorted");
        Ok(Own { root, kits, states, sorted })
    }

    pub(crate) fn state(&self, program: Program) -> &ID3D12PipelineState {
        &self.states[program as usize]
    }

    /// What a program that runs on the engine's tables is given.
    pub(crate) fn given(&self, program: Program) -> Option<&Given> {
        program.kit().map(|kit| &self.kits[kit as usize])
    }
}

fn state(device: &ID3D12Device, root: &ID3D12RootSignature, program: Program, size: Size) -> Result<ID3D12PipelineState, String> {
    let code = program.code(size);
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        // SAFETY: the same pointer without another count of it, for the time of the call.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        // (The structures may have opacity micromaps.)
        Flags: if program.kit().is_none() && micromaps::usable(device) { micromaps::TRACES_THEM } else { D3D12_PIPELINE_STATE_FLAG_NONE },
        ..Default::default()
    };
    // SAFETY: a description on our stack; the code is the program's own.
    unsafe { device.CreateComputePipelineState(&desc) }.map_err(|e| format!("{}: {e}", program.name()))
}

/// What the rays go through, as addresses: the structures of what is far and near, and where in the pool their instances' triangles are. `near`: there
/// is one of what is near.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scenes {
    pub(crate) scenes: [u64; 2],
    pub(crate) places: [u64; 2],
    pub(crate) pool: u64,
    pub(crate) near: bool,
}

/// A list in which programs of ours run on their own root signature.
pub(crate) struct Run<'a> {
    list: &'a List<'a>,
    own: &'a Own,
    /// The shading by programs the card puts in order.
    sorted: Option<&'a Sorted>,
    world: &'a World,
    /// The arguments of so many groups, 12 bytes: the card's own dispatch.
    indirect: &'a ID3D12CommandSignature,
    /// Called with the name of what comes next, for the card's clock.
    mark: &'a mut dyn FnMut(&'static str),
    /// The picture in groups of 8 x 8.
    full: [u32; 2],
}

/// Which numbers of groups a run of rays reads and writes ([`World::orders`]).
#[derive(Clone, Copy)]
enum Orders {
    Rays,
    Glass,
    Water,
}

/// What the picture of so many pixels takes in groups of `side` pixels.
pub(crate) fn groups([w, h]: [u32; 2], side: u32) -> [u32; 2] {
    [w.div_ceil(side), h.div_ceil(side)]
}

impl<'a> Run<'a> {
    /// Sets the root signature and all its arguments. The list has the engine's heaps set.
    ///
    /// # Safety
    /// `list` is open and everything named here outlives its execution; `shifts` is the address of the views' shifts ([`crate::render::views`]).
    /// `unsorted`: the card's own order is not made use of.
    #[expect(clippy::too_many_arguments, reason = "all of it is the frame's")]
    pub(crate) unsafe fn new(
        list: &'a List<'a>,
        own: &'a Own,
        world: &'a World,
        indirect: &'a ID3D12CommandSignature,
        scenes: &Scenes,
        shifts: u64,
        words: &[u32; 16],
        picture: [u32; 2],
        unsorted: bool,
        mark: &'a mut dyn FnMut(&'static str),
    ) -> Run<'a> {
        // SAFETY: the caller's; the parameters are `RS`'s of `shaders/paths/trace.hlsl`.
        unsafe {
            list.SetComputeRootSignature(&own.root);
            list.SetComputeRoot32BitConstants(0, words, 0);
            list.SetComputeRootUnorderedAccessView(1, world.va);
            list.SetComputeRootUnorderedAccessView(2, scenes.places[0]);
            list.SetComputeRootUnorderedAccessView(3, scenes.pool);
            list.SetComputeRootUnorderedAccessView(4, world.orders[0].1);
            list.SetComputeRootShaderResourceView(5, scenes.scenes[0]);
            list.SetComputeRootShaderResourceView(6, shifts);
            list.SetComputeRootShaderResourceView(7, scenes.scenes[1]);
            list.SetComputeRootUnorderedAccessView(8, scenes.places[1]);
        }
        Run { list, own, sorted: own.sorted.as_ref().filter(|_| !unsorted), world, indirect, mark, full: groups(picture, 8) }
    }

    unsafe fn word(&self, at: u32, word: u32) {
        // SAFETY: one of the root signature's sixteen.
        unsafe { self.list.SetComputeRoot32BitConstants(0, &[word], at) };
    }

    /// Runs one beside what comes next: neither reads what the other writes.
    unsafe fn beside(&self, program: Program, [x, y, z]: [u32; 3]) {
        // SAFETY: the root signature is the program's.
        unsafe {
            self.list.SetPipelineState(self.own.state(program));
            self.list.Dispatch(x, y, z);
        }
    }

    /// Runs one, and lets nothing after it begin before it is done.
    unsafe fn go(&self, program: Program, groups: [u32; 3]) {
        // SAFETY: as in `beside`.
        unsafe { self.beside(program, groups) };
        done(self.list);
    }

    unsafe fn picture(&self, program: Program) {
        // SAFETY: as in `go`.
        unsafe { self.go(program, [self.full[0], self.full[1], 1]) };
    }

    /// One that writes how many groups others need.
    unsafe fn count(&self, program: Program) {
        // SAFETY: as in `go`.
        unsafe {
            self.list.SetPipelineState(self.own.state(program));
            self.list.Dispatch(1, 1, 1);
        }
        counted(self.list, true);
    }

    /// One with as many groups as were counted, at `at` of the numbers.
    unsafe fn as_counted(&self, program: Program, orders: Orders, at: u64) {
        // SAFETY: numbers a program of ours wrote ([`Self::count`]).
        unsafe {
            self.list.SetPipelineState(self.own.state(program));
            self.list.ExecuteIndirect(self.indirect, 1, &self.world.orders[orders as usize].0, at);
        }
        done(self.list);
    }

    /// The colour of what the rays met, or of the heavy materials among it.
    unsafe fn shade(&self, heavy: bool) {
        // SAFETY: as in `go`; the widths were written with the numbers of groups.
        unsafe {
            match self.sorted {
                Some(sorted) => {
                    sorted.run(self.list, self.world, heavy);
                    done(self.list);
                }
                None if heavy => self.as_counted(Program::ShadeHeavy, Orders::Rays, 64),
                None => self.as_counted(Program::Shade, Orders::Rays, 48),
            }
        }
    }

    /// Everything that waits in the row of rays goes its way: what each meets, its colour, the sun behind leaves, and on from there.
    unsafe fn rays(&mut self) {
        // SAFETY: as in `go`.
        unsafe {
            (self.mark)("paths: shoot");
            self.count(Program::Tally);
            self.as_counted(Program::Shoot, Orders::Rays, 0);
            (self.mark)("paths: shade");
            self.shade(false);
            counted(self.list, false);
            self.count(Program::TallyMore);
            self.shade(true);
            counted(self.list, false);
            (self.mark)("paths: leaf sun");
            self.count(Program::TallyMore);
            self.as_counted(Program::LeafSun, Orders::Rays, 16);
            (self.mark)("paths: go on");
            self.as_counted(Program::GoOn, Orders::Rays, 32);
            counted(self.list, false);
        }
    }

    /// All the light of a frame, from what its picture shows to what lies in the buffer for the engine's own passes to take.
    ///
    /// # Safety
    /// The materials, the lamps, the sky and the picture of the frame were taken over ([`Kit`]).
    pub(crate) unsafe fn light(mut self, words: &[u32; 16]) -> Run<'a> {
        const LIT: [u32; 3] = [64, (CELLS_LIT / 64 / 64) as u32, 1];
        // SAFETY: the caller's.
        unsafe {
            (self.mark)("paths: what is set");
            if let Some(sorted) = self.sorted {
                sorted.describe(self.list, self.world);
            }
            self.go(Program::Settings, [1; 3]);
            self.go(Program::Ready, [1; 3]);
            // None of these four needs another: from where light comes, the lamps near each place, the cells whose turn it is, where the
            // picture's rays start.
            let (hinted, cells) = (words[14] & HINTED != 0, words[14] & CACHE != 0);
            (self.mark)("paths: hints, lamps, cells, starts");
            if hinted {
                self.beside(Program::Hints, [256, (HINTS / 256) as u32, 1]);
            }
            if words[14] & GRID != 0 {
                self.beside(Program::Grid, GRID_GROUPS);
            }
            if cells {
                self.beside(Program::CellsFind, [(CELLS / 64) as u32, 1, 1]);
            }
            self.picture(Program::Starts);
            // The cells' rays and the picture's have places of their own in one row.
            (self.mark)("paths: aim");
            if cells {
                self.beside(Program::CellsAim, LIT);
            }
            self.picture(Program::Aim);
            for part in 0..RAYS as u32 {
                self.word(6, words[6] | part << 24);
                self.rays();
            }
            self.word(6, words[6]);
            (self.mark)("paths: settle");
            if cells {
                self.beside(Program::CellsSettle, LIT);
            }
            self.picture(Program::Settle);
            (self.mark)("paths: choose");
            self.picture(Program::Choose);
            (self.mark)("paths: look");
            self.picture(Program::Look);
            // The haze has nothing to do with the picture: it runs beside the next one.
            (self.mark)("paths: haze and mix");
            self.word(0, words[0].min(2));
            self.word(11, HAZE.to_bits());
            self.beside(Program::Fog, [16, 9, 6]);
            self.word(0, words[0]);
            self.word(11, words[11]);
            self.picture(Program::Mix);
            (self.mark)("paths: even");
            self.picture(Program::EvenFind);
            self.picture(Program::Even);
            (self.mark)("paths: skin");
            self.picture(Program::Skin);
        }
        self
    }

    /// The first bytes of the buffer, for the log ([`super::told`]).
    ///
    /// # Safety
    /// `to` is a buffer of 8 KiB in the state for unordered access.
    pub(crate) unsafe fn notes(&self, to: u64) {
        // SAFETY: the caller's.
        unsafe {
            self.list.SetComputeRootUnorderedAccessView(4, to);
            self.go(Program::Notes, [1; 3]);
        }
    }

    /// The sun's shadows: a ray to it where the engine found it lit, one to what is near for each pixel, and ours over the engine's. `near`: the
    /// near things as the engine's own rays of the sun have them, and where in the pool their triangles are.
    ///
    /// # Safety
    /// The engine's own were made in this list, and what they read was taken over.
    pub(crate) unsafe fn sun(self, near: Option<(u64, u64)>) {
        // SAFETY: the caller's.
        unsafe {
            (self.mark)("paths: sun starts");
            self.picture(Program::SunStarts);
            // (What the first pass found is for all rays after it, which go through the probes' structures.)
            if let Some((scene, places)) = near {
                self.list.SetComputeRootShaderResourceView(7, scene);
                self.list.SetComputeRootUnorderedAccessView(8, places);
            }
            self.word(7, u32::from(near.is_some()));
            (self.mark)("paths: sun trace");
            self.picture(Program::SunTrace);
            (self.mark)("paths: sun compose");
            self.picture(Program::SunCompose);
        }
    }

    /// What windows mirror, or water (`wet`). The numbers of groups are their own: the engine may have them run beside others.
    ///
    /// # Safety
    /// What the engine's pass over them reads was taken over.
    pub(crate) unsafe fn panes(self, wet: bool, words: &[u32; 16]) {
        use Program::*;
        let (orders, [find, tally, trace]) = if wet { (Orders::Water, [WaterFind, WaterTally, WaterTrace]) } else { (Orders::Glass, [GlassFind, GlassTally, GlassTrace]) };
        // SAFETY: the caller's.
        unsafe {
            (self.mark)(if wet { "paths: water" } else { "paths: glass" });
            self.list.SetComputeRootUnorderedAccessView(4, self.world.orders[orders as usize].1);
            self.go(Ready, [1; 3]);
            if words[14] & GRID != 0 {
                self.go(Grid, GRID_GROUPS);
            }
            self.picture(find);
            self.count(tally);
            self.as_counted(trace, orders, 0);
            // (Of water not every pixel has a ray, but each is mixed.)
            if wet {
                self.as_counted(WaterMix, orders, 16);
            }
            counted(self.list, false);
        }
    }
}

/// The lamps near each place: 48 x 48 x 12 of them (`GRID_N` of `shaders/paths/shared.hlsli`), a layer below the other.
const GRID_GROUPS: [u32; 3] = [48 / 8, 48 * 12 / 8, 1];

/// Where programs of ours run.
pub(super) const OURS: D3D12_BARRIER_SYNC = D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 | D3D12_BARRIER_SYNC_RAYTRACING.0);

const WRITES: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: OURS,
    SyncAfter: OURS,
    AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
};

/// What a program of ours wrote is seen by the next one.
pub(crate) fn done(list: &List) {
    put(list, &[WRITES]);
}

/// What compute wrote so far is seen by a program of ours next, or by the engine's, however it reads it.
pub(crate) fn seen(list: &List) {
    put(list, &[D3D12_GLOBAL_BARRIER { AccessAfter: D3D12_BARRIER_ACCESS_COMMON, ..WRITES }]);
}

/// Numbers of groups were written and are read by the card's front end next (`now`), or the other way round.
fn counted(list: &List, now: bool) {
    let read = D3D12_GLOBAL_BARRIER { SyncAfter: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT, AccessAfter: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT, ..WRITES };
    let write = D3D12_GLOBAL_BARRIER { SyncBefore: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT, AccessBefore: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT, ..WRITES };
    if now { put(list, &[WRITES, read]) } else { put(list, &[write]) }
}

pub(super) fn put(list: &List, all: &[D3D12_GLOBAL_BARRIER]) {
    // SAFETY: a list of the caller's.
    unsafe { list.barriers(all, &[]) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_program_is_whole() {
        for size in [Size::Usual, Size::Large] {
            for &program in Program::ALL {
                let code = program.code(size);
                assert_eq!(code.get(..4), Some(&b"DXBC"[..]), "{} for {size:?}", program.name());
                // (A program nobody signed is refused by the card.)
                assert!(code[4..20].iter().any(|&b| b != 0), "{} for {size:?} is not signed", program.name());
            }
        }
    }

    /// The whole of it, made by the card the tests draw with.
    #[test]
    #[ignore = "takes the driver half a minute the first time"]
    fn the_card_takes_them_all() {
        let Some(gpu) = crate::render::testgpu::Gpu::get() else { return };
        let mut refused = Vec::new();
        for size in [Size::Usual, Size::Large] {
            match Own::new(&gpu.device, size) {
                Ok(own) => {
                    let sorts = super::super::sorted::sorts(&gpu.device);
                    println!("{size:?}: all {} there; the card sorts: {sorts}, by programs of ours: {}", own.states.len(), own.sorted.is_some());
                    if sorts && own.sorted.is_none() {
                        refused.push(format!("{size:?}: the sorted ones: {}", Sorted::made(&gpu.device, &own.root, size).err().unwrap_or_default()));
                    }
                }
                Err(why) => refused.push(format!("{size:?}: {why}")),
            }
        }
        assert!(refused.is_empty(), "{}", refused.join("\n"));
    }
}
