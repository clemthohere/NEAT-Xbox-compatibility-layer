//! Path traced light in the place of the title's own (`path_tracing`): its light probes, its reflections, its lamps and the sun's shadows, with
//! what glass and water mirror and the light in the haze. For NVIDIA RTX cards: DLSS Ray Reconstruction makes the picture of what the rays find.
//!
//! The renderer is noasden's: VIPT 0.3.4 (<https://github.com/noasden/VIPT>, GPL-3.0-or-later). Its programs are in `shaders/paths`, what follows
//! here is what its `full_pt.rs` does, written anew for this renderer. The rays walk the engine's own structures and read its own records of
//! materials, textures, lamps, sun and sky. The engine's passes are known by the hash of their programs:
//!
//! * before some of them passes of ours take over what they are given ([`tables`]): the materials of the frame, its lamps, the sun and the sky, the
//!   view with its depth and normals;
//! * before the first that gathers the light of the frame all the rays are traced ([`passes`]);
//! * behind others ours is written over what they made, and some need not run at all ([`skips`]).
//!
//! Everything of the frame lies in one buffer of ours, [`World`], whose layout is `shaders/paths/shared.hlsli`'s. While the setting is off there is no
//! such buffer, nothing is dispatched and nothing of the engine's is left out.
pub(super) mod passes;
mod sorted;
pub(super) mod tables;
pub(super) mod told;

pub(crate) use sorted::others_turn;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use larp_game::settings::Target;
use windows::Win32::Graphics::Direct3D12::*;

use super::rays::own_buffer;

/// What the programs were built for: the most pixels a frame may have. Each takes some 200 bytes of the card's memory, used or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    /// 1920 x 1088: DLSS Performance at 4K, Quality at 1440p.
    Usual,
    /// 3440 x 1440 (`-DBIG`): DLAA at 1440p, DLSS Quality at 4K.
    Large,
}

impl Size {
    pub(crate) const fn pixels(self) -> u64 {
        match self {
            Size::Usual => 1 << 21,
            Size::Large => 19 << 18,
        }
    }

    /// The least that has room for a picture of this size.
    fn for_picture([w, h]: [u32; 2]) -> Option<Size> {
        let pixels = u64::from(w) * u64::from(h);
        [Size::Usual, Size::Large].into_iter().find(|s| pixels <= s.pixels())
    }

    /// The areas of the buffer that others than its programs read (`shared.hlsli`).
    pub(crate) const fn areas(self) -> Areas {
        let n = self.pixels();
        let small = 4096 + 256 * 256 * 8 + 256 * 256 * 8 + 256 * 256 + (64 + 64 * 36 * 24 * 16) + (48 * 48 * 12 * 32 + 1088);
        let stuff = FACE + n * 40 + n / 16 + small + n * 56 + 256 + CELLS * 56 + CELLS_LIT * 4 + 64 + n * RAYS * 16;
        let hints = stuff + n * 4;
        let seen = hints + HINTS * (16 + 512 + 512 + 32) + n * 4;
        let glass = seen + 256 + n / 4 * 16 + 16384 * 16 + n / 4 * 3 + 49152 + 17664 + 133120;
        let rise = glass + 256 + n * 20 + n / 8 + 8192 + 4096;
        let sea = rise + 16 + n / 4 + 16384;
        Areas { face: FACE, light: FACE + n * 16, mirrored: FACE + n * 24, sun: FACE + n * 36, stuff, glass, rise, sea, end: sea + 256 + n * 16 + CELLS_LIT * 20 + 16 + 8 * 16 * 8 }
    }
}

/// See [`Size::areas`].
pub(crate) struct Areas {
    /// What each pixel's surface is, 16 bytes.
    pub(crate) face: u64,
    /// Our light on it, 8 bytes, and what it mirrors with how far that is.
    pub(crate) light: u64,
    pub(crate) mirrored: u64,
    /// The sun there, 4 bytes.
    pub(crate) sun: u64,
    /// What is woven or velvet, 4 bytes.
    pub(crate) stuff: u64,
    /// Glass in front of the picture.
    pub(crate) glass: u64,
    /// Where the light of each tile comes from.
    pub(crate) rise: u64,
    /// Water in front of the picture.
    pub(crate) sea: u64,
    pub(crate) end: u64,
}

const FACE: u64 = 65536;
/// The cells of the light cache, and how many of them get new light in a frame at most.
const CELLS: u64 = 1 << 19;
const CELLS_LIT: u64 = 1 << 17;
/// The rays of a frame, to a pixel.
const RAYS: u64 = 2;
/// Places that are known by where their light comes from.
const HINTS: u64 = 1 << 14;

/// The buffer all of it lies in, and the numbers of groups the card works out for itself: of the picture's rays, of the glass and of the water.
pub(crate) struct World {
    pub(crate) size: Size,
    _buffer: ID3D12Resource,
    pub(crate) va: u64,
    pub(crate) orders: [(ID3D12Resource, u64); 3],
}

impl World {
    fn new(device: &ID3D12Device, size: Size) -> Result<World, String> {
        let made = |bytes| {
            let buffer = own_buffer(device, bytes)?;
            // SAFETY: a live buffer.
            let va = unsafe { buffer.GetGPUVirtualAddress() };
            Ok::<_, String>((buffer, va))
        };
        let (buffer, va) = made(size.areas().end)?;
        Ok(World { size, _buffer: buffer, va, orders: [made(sorted::ORDERS)?, made(256)?, made(256)?] })
    }
}

/// How much of it the player wants: `path_tracing`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Profile {
    pub(crate) samples: u32,
    pub(crate) bounces: u32,
    /// Lamps asked at each place the light bounces at.
    pub(crate) picks: u32,
    /// Every other pixel sends no new path while it still knows a way.
    pub(crate) half: bool,
    /// Cells of the light cache that get new light each frame, in thousands.
    pub(crate) cells: u32,
    /// How far rays go, in metres.
    pub(crate) reach: f32,
}

/// By the setting's value less one.
const PROFILES: [Profile; 4] = [
    Profile { samples: 1, bounces: 3, picks: 1, half: true, cells: 32, reach: 1200.0 },
    Profile { samples: 1, bounces: 6, picks: 1, half: false, cells: 48, reach: 2000.0 },
    Profile { samples: 2, bounces: 6, picks: 2, half: false, cells: 96, reach: 2500.0 },
    Profile { samples: 4, bounces: 8, picks: 4, half: false, cells: 128, reach: 3500.0 },
];

/// The setting as it was at the frame's beginning; 0: off.
static WANTED: AtomicU32 = AtomicU32::new(0);
/// The size of the last picture that was upscaled: width, height above. And whether it was made larger.
static PICTURE: AtomicU64 = AtomicU64::new(0);
static ENLARGED: AtomicBool = AtomicBool::new(true);
static WORLD: Mutex<Option<Arc<World>>> = Mutex::new(None);
/// Buffers nobody asks for any more, and since which frame: the card may still be at work with them.
static LEAVING: Mutex<Vec<(u64, Arc<World>)>> = Mutex::new(Vec::new());
/// No frame is under way this long.
const GONE: u64 = 16;
/// Why it cannot be on this card.
static REFUSED: OnceLock<&'static str> = OnceLock::new();

/// What this frame's light is made of: 1 paths on every pixel, 2 the lamps too, 4 what is mirrored too, 8 with what glows. 0: none of it is ours.
static WHOLE: AtomicU32 = AtomicU32::new(0);
const ALL: u32 = 15;
const MIRRORS: u32 = 4;
/// What is left out of the engine's own while ours stands in its place: 1 its probes, 2 its mirrors, 4 the filter of its light, 16 its gather of the
/// probes and what smooths the narrow places for that filter (`cut` of `shaders/paths/instead.hlsl`).
static CUT: AtomicU32 = AtomicU32::new(0);
const PROBES: u32 = 1;
const REFLECTIONS: u32 = 2;
const FILTER: u32 = 4;
const GATHERS: u32 = 16;

/// All of it, or what `LARP_PATH_CUT` says, to compare.
fn leaves_out() -> u32 {
    static GIVEN: OnceLock<u32> = OnceLock::new();
    const ALL: u32 = PROBES | REFLECTIONS | FILTER | GATHERS;
    *GIVEN.get_or_init(|| std::env::var("LARP_PATH_CUT").ok().and_then(|v| v.trim().parse().ok()).map_or(ALL, |v: u32| v & ALL))
}

/// What is mirrored lies in the haze too, unless `LARP_PATH_HAZE=0` says otherwise, to compare.
fn misty() -> u32 {
    static GIVEN: OnceLock<u32> = OnceLock::new();
    *GIVEN.get_or_init(|| if std::env::var("LARP_PATH_HAZE").is_ok_and(|v| v.trim() == "0") { 0 } else { MISTY })
}

/// Whether the player wants it. Nothing here is asked for while they do not.
#[inline]
pub(crate) fn on() -> bool {
    WANTED.load(Relaxed) != 0
}

/// The light of the last frame was ours.
pub(crate) fn running() -> bool {
    on() && WHOLE.load(Relaxed) != 0
}

fn profile() -> Option<Profile> {
    PROFILES.get((WANTED.load(Relaxed) as usize).checked_sub(1)?).copied()
}

/// The size of the picture that is drawn, once one was upscaled.
pub(super) fn picture() -> Option<[u32; 2]> {
    let both = PICTURE.load(Relaxed);
    (both != 0).then_some([both as u32, (both >> 32) as u32])
}

/// A picture of size `render` is upscaled to `output`.
pub(crate) fn upscaled(render: [u32; 2], output: [u32; 2]) {
    PICTURE.store(u64::from(render[0]) | u64::from(render[1]) << 32, Relaxed);
    ENLARGED.store(render != output, Relaxed);
}

fn world() -> Option<Arc<World>> {
    WORLD.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The buffer with its passes, once both are there.
pub(crate) fn there() -> Option<(Arc<World>, &'static passes::Own)> {
    let world = world()?;
    let own = passes::own(world.size)?;
    Some((world, own))
}

/// The light of a frame is gathered next. Whether ours is made for it, and what is left out of the engine's then.
pub(super) fn begins() -> bool {
    let whole = if hindered().is_some() || !on() { 0 } else { ALL };
    let cut = if whole == 0 { 0 } else { leaves_out() };
    if WHOLE.swap(whole, Relaxed) != whole {
        tracing::info!(whole, why = hindered(), "path tracing: whose light it is");
    }
    CUT.store(cut, Relaxed);
    whole != 0
}

/// Ours cannot be made for this frame: all of it is the engine's.
pub(super) fn rests() {
    WHOLE.store(0, Relaxed);
    CUT.store(0, Relaxed);
}

/// Why the light cannot be ours although it is asked for, for the menu.
pub(crate) fn hindered() -> Option<&'static str> {
    if !on() {
        return None;
    }
    unready().or_else(|| {
        if crate::engine::reflections::full() {
            // (Asked for as soon as the rest is there: [`ready`].)
            Some("waiting for the engine's reflections to rest")
        } else if !super::rrhit::taken() {
            Some("waiting for Ray Reconstruction")
        } else {
            None
        }
    })
}

/// Ours is wanted, and nothing that lasts is in its way: the engine's own reflections need not be fine any more. Until then the player has them.
pub(crate) fn ready() -> bool {
    on() && unready().is_none()
}

const BEING_MADE: &str = "getting ready, longer the first time";

/// Ours is wanted, and only its programs are missing: that ends by itself.
pub(crate) fn being_made() -> bool {
    on() && unready() == Some(BEING_MADE)
}

/// What keeps ours away for longer than a few frames.
fn unready() -> Option<&'static str> {
    if let Some(why) = REFUSED.get() {
        Some(why)
    } else if !super::dlss::active() {
        Some("needs DLSS")
    } else if super::dlss::rr_broken() {
        Some("needs Ray Reconstruction, which is not running")
    } else if picture().is_some_and(|p| Size::for_picture(p).is_none()) {
        Some("the picture is too large: lower the upscaler mode")
    } else if !there().is_some_and(|(world, _)| super::rrdecode::paths_ready(world.size)) {
        Some(BEING_MADE)
    } else {
        None
    }
}

/// The engine ended a frame: takes up what the player chose meanwhile.
pub(super) fn frame(device: &ID3D12Device, rays: bool) {
    let now = super::frames::now();
    told::frame(now);
    LEAVING.lock().unwrap_or_else(PoisonError::into_inner).retain(|(since, _)| now < since + GONE);
    let wanted = crate::settings::wanted(Target::PathTracing).map_or(0, |v| v as u32).min(PROFILES.len() as u32);
    if WANTED.swap(wanted, Relaxed) != wanted {
        tracing::info!(wanted, "path tracing: the player's choice");
    }
    let mut world = WORLD.lock().unwrap_or_else(PoisonError::into_inner);
    let size = if wanted == 0 { None } else { picture().and_then(Size::for_picture) };
    if world.as_ref().map(|w| w.size) == size {
        return;
    }
    if let Some(old) = world.take() {
        rests();
        LEAVING.lock().unwrap_or_else(PoisonError::into_inner).push((now, old));
        return;
    }
    let Some(size) = size.filter(|_| REFUSED.get().is_none()) else { return };
    if !rays || !nvidia() {
        let _ = REFUSED.set("needs an NVIDIA RTX card");
        return;
    }
    passes::prepare(device, size);
    super::rrdecode::prepare_paths(size);
    match World::new(device, size) {
        Ok(made) => {
            tracing::info!(?size, bytes = size.areas().end, "path tracing: its memory");
            *world = Some(Arc::new(made));
        }
        Err(why) => {
            tracing::warn!(why, "path tracing: no memory for it");
            let _ = REFUSED.set("not enough video memory");
        }
    }
}

/// The card the game runs on is one of NVIDIA's.
fn nvidia() -> bool {
    super::card::is_nvidias()
}

/// The passes were refused: said where it was tried.
fn refused() {
    let _ = REFUSED.set("the card refused a step: update its driver");
}

/// What a frame is made with, for whoever makes its picture ([`super::rrdecode`]); none while the light is not ours.
#[derive(Clone)]
pub(crate) struct Guides {
    pub(crate) world: Arc<World>,
    /// How much of the surfaces' relief the denoiser is told of: all where it makes the picture larger; one that has every pixel looks grainy with it.
    pub(crate) relief: f32,
    /// How quickly it follows the light, 0 to 1.
    pub(crate) quick: f32,
}

pub(crate) fn guides() -> Option<Guides> {
    if !running() || WHOLE.load(Relaxed) & MIRRORS == 0 {
        return None;
    }
    Some(Guides { world: world()?, relief: if ENLARGED.load(Relaxed) { 1.0 } else { 0.0 }, quick: 0.5 })
}

/// What a dispatch of the engine's is to ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// `CS_ScreenProbes_TraceRays`: has the structures of what is far and near and the frame's records of materials.
    Probes,
    /// `CS_IrradianceCache_Shade`: has the lamps, the sun and the sky.
    Lights,
    /// Of the materials: what they are made of, and what is said of things in series.
    Materials,
    Series,
    /// The sun's shadows: records for far off, the first of the passes over the picture, and the last.
    SunRecords,
    /// (One of its traces of the near things. In which entry of the second table their structure is.)
    SunRays(u32),
    SunFirst,
    SunLast,
    /// The lamps' shadows: has the view when the sun has none.
    LampShadows,
    /// The last gather of the light, in its two kinds: before the first of them ours is made.
    GatherA,
    GatherB,
    /// The filter of that light.
    Light,
    /// The first pass that reads what each surface is of.
    Matter,
    /// The last pass over the reflections, and the blur that may follow it.
    Gleam,
    GleamBlur,
    /// The lists of the lamps of each tile.
    LampTiles,
    /// How open each pixel is, that the engine darkens its mirrors by.
    Cones,
    /// Where it puts its light probes, and its lists of tiles that mirror.
    ProbePlaces,
    MirrorTiles,
    /// The last pass over the lamps that shine in the haze.
    Haze,
    /// The last pass over what glass and water mirror.
    Glass,
    Water,
    /// Only to be left out, of its probes, of its mirrors or of the gather.
    OfProbes,
    OfMirrors,
    OfGather,
}

impl Role {
    /// By the hash of the program.
    pub(crate) fn of(program: u64) -> Option<Role> {
        use Role::*;
        Some(match program {
            0xf22a_76fc_b967_ee59 => Probes,
            0xa53a_7977_fe76_2268 => Lights,
            0x3273_8648_a576_fea0 => Materials,
            0x008f_3e09_ac72_b1e0 => Series,
            0xa1b2_0bc4_7e3c_9597 => SunRecords,
            // `RTShadowTrace32HQ` and `RTShadowTrace32TemporalHQ` with their rates, by tiles or not (`shaders/replace/<hash>.compute.views`).
            0xfb51_5ca9_5d69_4c18 | 0x1250_dc06_56b3_c091 | 0xffd9_788b_a9fe_c033 | 0x693d_1d78_7d4a_22eb | 0x7ec1_22fc_9eed_f367 => SunRays(3),
            0xe9c3_9e7e_fe3c_508d | 0x43ce_3255_529b_200a | 0xc2d3_fdef_fa83_9418 | 0x9ad3_5778_22ed_8af2 | 0xd50c_03da_6d93_5d87 => SunRays(2),
            0x191e_caed_66ee_a3b1 => SunFirst,
            // (The last of its eighteen kinds of tiles. Each writes tiles of its own: ours would be lost in those of a kind behind it.)
            0xabd7_a221_0689_8c66 => SunLast,
            0x559d_9f01_84e1_5fe3 => LampShadows,
            0x2dc3_64df_5d32_78b8 => GatherA,
            0x940c_2635_dc13_12f4 => GatherB,
            0x34fb_51b8_a031_2e82 => Light,
            0xf0c9_1b4d_2578_f5bf => Matter,
            0x7188_3e40_620a_567a => Gleam,
            0xdce0_85c0_7b94_14b6 => GleamBlur,
            0x307e_048e_4cdd_99d4 => LampTiles,
            0x1171_43a2_78e9_a631 => Cones,
            0xb538_852f_58c9_9307 => ProbePlaces,
            0x2cc4_c197_ee29_e291 => MirrorTiles,
            0x9c15_f00b_c280_65f6 => Haze,
            0x3499_2f2b_65a7_89a5 => Glass,
            0x9a33_a94e_2820_9a2f => Water,
            0x39f0_e9ae_b156_a61c
            | 0xcb6a_dcc6_da26_13ff
            | 0x66d8_f8f6_a74f_eddb
            | 0xffdb_4344_5541_c981
            | 0xb48d_48f8_304e_5bd3
            | 0x6bb4_93a3_9685_ddcc
            | 0x8cb2_7ccf_2d50_c606
            | 0x51b2_cf55_e244_b3f5
            | 0x17e7_3620_4a05_a105 => OfProbes,
            0x7168_dd78_1ca7_efb9 => OfMirrors,
            0x3811_b073_4e38_9cd6 => OfGather,
            _ => return None,
        })
    }

    /// Whether the engine's own work is left out: ours stands in its place.
    pub(crate) fn skipped(self) -> bool {
        let cut = CUT.load(Relaxed);
        match self {
            Role::Probes | Role::OfProbes => cut & PROBES != 0,
            Role::OfMirrors => cut & REFLECTIONS != 0,
            Role::Light => cut & FILTER != 0,
            Role::GatherA | Role::GatherB => cut & GATHERS != 0,
            // (Only the filter reads it.)
            Role::OfGather => cut & (FILTER | GATHERS) == FILTER | GATHERS,
            _ => false,
        }
    }
}

/// The structures the engine's probes were traced through: what is far, made simply, then all that is near (0: none). The far one holds the near
/// places too and counts only from where a ray leaves what is near (`farFrom` of `shaders/paths/trace.hlsl`).
pub(super) static SCENES: Mutex<[u64; 2]> = Mutex::new([0; 2]);

/// The near things as the engine's rays of the sun went through them since ours last did, 0: they did not. (A list of its own: there they are
/// made as finely as they are drawn, where the probes have to do with leaves without holes.)
pub(super) static SUN_SCENE: Mutex<u64> = Mutex::new(0);

/// The frame's switches (`tune` of `shaders/paths/trace.hlsl`).
const MISTY: u32 = 8;
pub(super) const CACHE: u32 = 0x200;
const HALF: u32 = 0x1000;
pub(super) const GRID: u32 = 0x2000;
pub(super) const HINTED: u32 = 0x4000;
const EARLY: u32 = 0x8000;
/// How strong the light is that surfaces send into the haze.
pub(super) const HAZE: f32 = 1.0;

/// What of water in front of the picture is ours, as `samples` of `glass.hlsl` has it: a way out of every pixel; how much of what lies under it is
/// seen by a ray of ours (63rds); how much stronger it mirrors than the engine has it, the sun's glints on it, and how dark the shadows in it (16ths).
const WATER: u32 = 1 | 14 << 2 | 18 << 8 | 8 << 24;
/// The sun's shadows are put into the water ([`WATER`]).
pub(crate) const DROWNS: bool = WATER >> 24 != 0;

/// The settings as our passes read them (`Settings` of `shaders/paths/trace.hlsl`). `near`: there is a second structure.
fn set(p: &Profile, whole: u32, cut: u32, near: bool) -> [u32; 16] {
    // For how many frames a way and a lamp are kept (2 to this), and how many pixels around share theirs.
    const KEPT: u32 = 1;
    const SHARED: u32 = 2;
    // The least radius of a lamp's shadow edge, in 500ths of a metre; how much of the light that bounces outdoors counts, and how much the shade
    // there gets, in hundredths; how much narrower than they are mirrors spread, in fiftieths; how much of the frames before counts.
    const LEAST: u32 = 2;
    const OUTDOOR: u32 = 100;
    const SHADE: u32 = 75;
    const SHARP: u32 = 50;
    const MERGE: u32 = 50;
    // The engine's own measure of narrow places, in hundredths: everywhere, among plants, and for what dull surfaces mirror.
    const NARROW: u32 = 55 | 100 << 10 | 100 << 20;
    let tune = KEPT | misty() | SHARED << 6 | CACHE | GRID | HINTED | if p.half { HALF } else { 0 };
    [
        p.bounces,
        p.samples,
        1f32.to_bits(),
        NARROW,
        1f32.to_bits(),
        0f32.to_bits(),
        whole | MERGE << 8 | cut << 16 | SHARP << 26,
        u32::from(near),
        20000f32.to_bits(),
        100f32.to_bits(),
        // How near a lamp its own housing does not shade it, and how near a plant its own leaves do not.
        0.35f32.to_bits(),
        0.5f32.to_bits(),
        p.reach.to_bits(),
        p.reach.to_bits(),
        tune | LEAST << 16 | OUTDOOR << 24,
        p.picks | (p.cells * 16) << 8 | SHADE << 20,
    ]
}

/// This frame's; none: the player has just switched it off.
pub(super) fn words(near: bool) -> Option<[u32; 16]> {
    Some(set(&profile()?, WHOLE.load(Relaxed), CUT.load(Relaxed), near))
}

/// The same for what glass mirrors, or water (`wet`): it comes before the frame's own light.
pub(super) fn pane_words(near: bool, wet: bool) -> Option<[u32; 16]> {
    let mut words = words(near)?;
    words[14] |= EARLY;
    if wet {
        words[1] = WATER;
    }
    Some(words)
}

/// And for the sun's two passes.
pub(super) fn sun_words(near: bool) -> Option<[u32; 16]> {
    let p = profile()?;
    let mut words = [0; 16];
    // The engine's shadow counts where it lets less than all of this through; for the shade of far lumps of trees it alone does.
    (words[0], words[1]) = (1f32.to_bits(), 1);
    words[4] = 1f32.to_bits();
    words[7] = u32::from(near);
    words[13] = p.reach.to_bits();
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_areas_are_where_the_programs_have_them() {
        // The header's own sums, one after the other (`shaders/paths/shared.hlsli`).
        for size in [Size::Usual, Size::Large] {
            let n = size.pixels();
            let light = 65536 + n * 16;
            let glow = light + n * 8;
            let sun = glow + n * 8 + n * 4;
            let gone = sun + n * 4 + n / 16;
            let clip = gone + 4096 + 524288 + 256 * 256 * 8;
            let grid = clip + 65536 + 64 + 64 * 36 * 24 * 16;
            let paths = grid + 884736 + 1088;
            let held = paths + n * 32 + n * 8;
            let lit = held + n * 16 + 256 + 524288 * (4 + 4 + 16);
            let rays = lit + 524288 * 32 + 131072 * 4;
            let stuff = rays + 64 + n * 2 * 16;
            let hinted = stuff + n * 4 + 16384 * (16 + 512 + 512);
            let seen = hinted + n * 4 + 16384 * 32;
            let even = seen + 256 + n / 4 * 16 + 16384 * 16;
            let shore = even + n / 4 * 3 + 49152 + 17664;
            let glass = shore + 133120;
            let fit = glass + 256 + n * 20;
            let rise = fit + n / 8 + 8192 + 4096;
            let water = rise + 16 + n / 4 + 16384;
            let a = size.areas();
            assert_eq!([a.face, a.light, a.mirrored, a.sun, a.stuff], [65536, light, glow, sun, stuff]);
            assert_eq!([a.glass, a.rise, a.sea, a.end], [glass, rise, water, water + 256 + n * 16 + 131072 * 20 + 1040]);
            assert!(a.end < 1 << 32, "the programs count its bytes in 32 bits");
        }
    }

    #[test]
    fn a_picture_gets_the_least_buffer_it_fits_in() {
        assert_eq!(Size::for_picture([1920, 1080]), Some(Size::Usual));
        assert_eq!(Size::for_picture([2560, 1440]), Some(Size::Large));
        assert_eq!(Size::for_picture([3440, 1440]), Some(Size::Large));
        assert_eq!(Size::for_picture([3840, 2160]), None);
    }

    #[test]
    fn the_words_are_the_usual_ones() {
        let w = set(&PROFILES[1], ALL, PROBES | REFLECTIONS, true);
        assert_eq!((w[0], w[1], w[6], w[7]), (6, 1, 15 | 50 << 8 | 3 << 16 | 50 << 26, 1));
        assert_eq!(w[14], 1 | 2 << 6 | MISTY | 0x200 | 0x2000 | 0x4000 | 2 << 16 | 100 << 24);
        assert_eq!(w[15], 1 | 768 << 8 | 75 << 20);
        assert_eq!(set(&PROFILES[0], ALL, 0, false)[14] & HALF, HALF);
        assert_eq!(w[3] & 1023, 55);
    }
}
