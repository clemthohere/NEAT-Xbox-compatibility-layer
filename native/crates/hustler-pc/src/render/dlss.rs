//! DLSS Super Resolution, answering the title's FidelityFX pass.
//!
//! The title picks who upscales (`engine::small`): mode 7 is its FidelityFX pass, and there it asks the console's loader
//! (`amd_fidelityfx_loader_xbox.dll`, stubbed in `system::absent`) for four functions. Those four are ours here, as they are in the
//! old renderer (`larp-gpu`): the description layouts are `ffx_upscale.h`'s, the resources in a dispatch are the engine's texture
//! objects, and evaluation is NGX on a command list of ours, recorded by the recorder at that point of the frame
//! ([`super::hooks::dlss_evaluate`]) and read by what comes after, the screen included.
//!
//! Where DLSS is not wanted, or NGX is not loaded, or anything here fails, the title keeps its own upscaler (mode 6) as it had it:
//! the pick is only turned to 7 while [`active`], and a failure latches that off ([`BROKEN`]) so the next pick is 6 again.
//!
//! Ray Reconstruction (`ray_reconstruction = on`, which needs DLSS Super Resolution above) evaluates the same way
//! where it can: NGX's Ray Reconstruction capability and library are asked for ([`super::ngx`]), the recorder notes
//! the title's G-buffer when it binds it ([`note_targets`], by the old renderer's formats), and a dispatch records
//! the guide decode of [`super::rrdecode`] and the mask combine of [`super::rrmask`] (both runtime-compiled HLSL,
//! [`super::hlsl`]) on its `aside` list, then evaluates Ray Reconstruction with the decoded guides, the dispatch's
//! depth, motion vectors, colour and exposure, the title's camera from its viewport record (the source of the
//! constant buffer the old renderer intercepts by program hash — Hustler records no upscale dispatch to read a
//! binding from, and `aside` puts the previous one's away; see [`camera_matrices`]) and the dispatch's masks.
//! Anything missing — no fresh G-buffer, no camera the dispatch's own planes and field of view vouch for, a pass
//! that could not be made — falls back to Super Resolution below for that dispatch (said once per reason), and a
//! permanent failure (no NGX Ray Reconstruction, a shader that does not compile, an evaluation NGX refuses)
//! latches Ray Reconstruction off for the run. Super Resolution is untouched either way.
//!
//! Beer RR's raw reflections are carried the way the old PC renderer carries them: not as an NGX parameter
//! but by making the title trace them at the size that is drawn, every ray unless `reflection_rays = game`
//! ([`crate::engine::reflections`], gated by [`own_rays`]), and by the word ([`super::rrhit::word`]) that
//! leaves the title's own smoothing of them out while Ray Reconstruction takes the frames. The traced
//! reflections then stand in the colour this dispatch evaluates, sanitised in the decode itself (the
//! fused colour sanitisation of LarpSandwich Native's guide decode, which is bound as the colour here),
//! over the decoded guides as before. What the reflections went through is bound where the recorder
//! noted it ([`super::rrhit::find`]): the specular hit-distance snapshot of the title's TemporalResolve
//! pass (`DLSSD.SpecularHitDistance`, or a mirror image's depth at the highest quality, turned into
//! distances in the decode), the specular motion vectors of the reflected things
//! (`GBuffer.SpecularMvec`), and the water and glass in front of the G-buffer surface, whose own rays'
//! distances the decode takes for theirs. Where a frame lacks any of them (a menu, a cut, a snapshot
//! unnoted) that parameter is null, the old renderer's own no-hit path, and Ray Reconstruction evaluates
//! without it rather than falling back. Not carried, here as in LarpSandwich Native: the reflected
//! thing's own motion through the trace's hit words (unbound there too), the skin's guide and the
//! responsivity mask (both bound null there too, `DLSSD.ResponsivityMask` included — the bias mask
//! of the dispatch's own masks is what is bound here, as [`super::rrmask`] combines it).
//!
//! Beer RR (`beer_rr = on`) composes DLSS + Ray Reconstruction + raw reflections on top of that at read time
//! (`crate::settings`), and [`RrRawRoute`] carries its effective values here. In the old renderer none of raw
//! reflections, the RR/RT blend or RT ultra is an NGX Ray Reconstruction parameter: raw reflections are the
//! traced-at-drawn-size chain above, the blend a shader strip it only logs at Ray Reconstruction creation, and
//! RT ultra a denoiser preset of its own — so the parameter-level part here remains Ray Reconstruction's
//! creation set.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use larp_game::settings::Target;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface as _;

use super::ngx::{self, Map};
use super::textures::Tex;

// FidelityFX API (`ffx_api.h`, `ffx_upscale.h`), as the old renderer reads them.
const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;
const FFX_UNKNOWN_DESCTYPE: u32 = 2;
const FFX_PARAMETER: u32 = 6;
const CREATE_UPSCALE: u64 = 0x0001_0000;
const DISPATCH_UPSCALE: u64 = 0x0001_0001;
const QUERY_PHASE_COUNT: u64 = 0x0001_0004;
const QUERY_JITTER_OFFSET: u64 = 0x0001_0005;
const QUERY_GPU_MEMORY: u64 = 0x0001_0008;
/// `FFX_UPSCALE_ENABLE_*` create flags.
pub(super) const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
pub(crate) const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;

// NGX DLSS create flags (`nvsdk_ngx_defs.h`).
const DLSS_IS_HDR: i32 = 1 << 0;
const DLSS_MV_LOW_RES: i32 = 1 << 1;
const DLSS_MV_JITTERED: i32 = 1 << 2;
const DLSS_DEPTH_INVERTED: i32 = 1 << 3;
const DLSS_AUTO_EXPOSURE: i32 = 1 << 6;
/// Render presets of the split default (`0`: K through Balanced, M for Performance, L for UltraPerformance), as the old renderer hints.
const PRESET_K: u32 = 11;
const PRESET_M: u32 = 13;
const PRESET_L: u32 = 12;
/// `NVSDK_NGX_PerfQuality_Value_DLAA` and `_MaxQuality`.
const DLAA: i32 = 5;
const MAX_QUALITY: i32 = 2;
/// `LARP_DLSS_RR_PRESET`, as a letter or its number; else the newest of ray reconstruction's models the
/// driver runs: F from 580.00 on, E before it (LarpSandwich Native's `denoiser_preset`, whose driver
/// number is [`super::card::nvidia_driver`]'s).
fn denoiser_preset(said: Option<&str>, driver: u32) -> u32 {
    let said = said.unwrap_or_default().trim().to_ascii_uppercase();
    match (said.parse(), said.as_bytes()) {
        (Ok(n), _) => n,
        (_, [c @ b'A'..=b'O']) => u32::from(c - b'A') + 1,
        _ if driver >= 580_00 => 6,
        _ => 5,
    }
}

/// The six Ray Reconstruction render-preset hints at `preset`, as the old renderer sets them.
fn rr_preset_hints(preset: u32) -> [(&'static std::ffi::CStr, u32); 6] {
    [
        (c"RayReconstruction.Hint.Render.Preset.DLAA", preset),
        (c"RayReconstruction.Hint.Render.Preset.UltraQuality", preset),
        (c"RayReconstruction.Hint.Render.Preset.Quality", preset),
        (c"RayReconstruction.Hint.Render.Preset.Balanced", preset),
        (c"RayReconstruction.Hint.Render.Preset.Performance", preset),
        (c"RayReconstruction.Hint.Render.Preset.UltraPerformance", preset),
    ]
}
/// A gap between dispatches over this restarts DLSS's history, as in the old renderer.
const PAUSED: Duration = Duration::from_secs(1);

/// DLSS failed once: the pick goes back to the title's own upscaler (see the module's).
static BROKEN: AtomicBool = AtomicBool::new(false);

/// Whether DLSS answers the title's FidelityFX pass now: wanted (`upscaler = dlss`), NGX loaded with Super Resolution there, and
/// nothing has failed yet. Read at every pick, so a change in the settings counts at the next frame reset.
pub(crate) fn active() -> bool {
    !BROKEN.load(Relaxed) && crate::settings::wanted(Target::Upscaler) == Some(1.0) && ngx::available()
}

/// Ray Reconstruction failed (or is known to be unavailable) once: Super Resolution goes on without it.
static RR_BROKEN: AtomicBool = AtomicBool::new(false);

/// Whether Ray Reconstruction latched off ([`RR_BROKEN`]): hooks asks
/// before resolving guides or a camera for a dispatch.
pub(crate) fn rr_broken() -> bool {
    RR_BROKEN.load(Relaxed)
}

/// Whether the recorder is to note the title's G-buffer binds for Ray Reconstruction ([`note_targets`]): set at a
/// dispatch while Ray Reconstruction is wanted with DLSS and not latched off, so binds go unexamined otherwise.
static RR_WATCHING: AtomicBool = AtomicBool::new(false);

/// Whether the player asked for Ray Reconstruction (`ray_reconstruction = on`, or Beer RR composes it on), or for
/// path traced light, whose rays nothing else makes a picture of ([`super::paths`]).
pub(crate) fn rr_wanted() -> bool {
    crate::settings::wanted(Target::RayReconstruction) == Some(1.0) || super::paths::on()
}

/// Beer RR's raw-reflections route, at its effective values (`crate::settings` composes Beer RR there): raw
/// reflections on, the RR/RT blend off, ray tracing quality on while Beer RR is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RrRawRoute {
    pub(crate) beer_rr: bool,
    pub(crate) raw_reflections: bool,
    pub(crate) rt_blend: bool,
    pub(crate) rt_ultra: bool,
}

impl RrRawRoute {
    fn from_effective(beer_rr: bool, raw_reflections: bool, rt_blend: bool, rt_ultra: bool) -> Self {
        Self { beer_rr, raw_reflections, rt_blend, rt_ultra }
    }
}

/// The Beer RR route as the player effectively set it.
fn rr_raw_route() -> RrRawRoute {
    let on = |target: Target| crate::settings::wanted(target) == Some(1.0);
    RrRawRoute::from_effective(on(Target::BeerRr), on(Target::RrRaw), on(Target::RrRtBlend), on(Target::RtUltra))
}

/// The reflections are to be traced at the size that is drawn: DLSS answering, Ray Reconstruction wanted and
/// not latched off, and raw reflections effectively on (Beer RR composes that on). It is the gate of
/// `engine::reflections`, asked for at the engine's install and at each frame's begin: at a change of any of
/// those settings the engine is asked to make its pictures anew, and the change counts from there on. Whether
/// every ray is traced then is the `reflection_rays` setting's (`engine::reflections::ask`), picked up at the
/// engine's next frame. (Path traced light has reflections of its own, once it is there.)
pub(crate) fn own_rays() -> bool {
    active() && !super::paths::ready() && rr_wanted() && !RR_BROKEN.load(Relaxed) && rr_raw_route().raw_reflections
}

/// Whether the recorder notes G-buffer binds now ([`RR_WATCHING`]).
pub(crate) fn watching() -> bool {
    RR_WATCHING.load(Relaxed)
}

/// One dispatch, as the title describes it: its texture objects, sizes, jitter and scalars, and what its context was made with.
pub(crate) struct Ask {
    pub(crate) color: usize,
    pub(crate) depth: usize,
    pub(crate) vectors: usize,
    /// 0: the title gave no exposure texture.
    pub(crate) exposure: usize,
    pub(crate) output: usize,
    pub(crate) jitter: [f32; 2],
    pub(crate) mv_scale: [f32; 2],
    pub(crate) render: [u32; 2],
    pub(crate) upscale: [u32; 2],
    pub(crate) pre_exposure: f32,
    pub(crate) frame_ms: f32,
    pub(crate) reset: bool,
    pub(crate) flags: u32,
    pub(crate) max_render: [u32; 2],
    /// Whether the exposure texture is bound (the old renderer's contract: not when the preset exposes by itself).
    pub(crate) bind_exposure: bool,
    pub(crate) auto_exposure: bool,
    /// The dispatch's near and far planes, as the title states them (0x19C, 0x1A0).
    pub(crate) planes: [f32; 2],
    /// The dispatch's vertical field of view, in radians (0x1A4).
    pub(crate) fov: f32,
    /// The reactive mask's object (0xD8; 0: the title gave none).
    pub(crate) reactive: usize,
    /// The transparency-and-composition mask's object (0x108; 0: none).
    pub(crate) transparency: usize,
}

/// One dispatch with its textures found: the card's resources DLSS reads and writes.
pub(crate) struct Inputs {
    pub(crate) color: *mut c_void,
    pub(crate) depth: *mut c_void,
    pub(crate) vectors: *mut c_void,
    /// Null where [`Ask::bind_exposure`] is false.
    pub(crate) exposure: *mut c_void,
    pub(crate) output: *mut c_void,
    pub(crate) jitter: [f32; 2],
    pub(crate) mv_scale: [f32; 2],
    pub(crate) render: [u32; 2],
    pub(crate) upscale: [u32; 2],
    pub(crate) pre_exposure: f32,
    pub(crate) frame_ms: f32,
    pub(crate) reset: bool,
    pub(crate) flags: u32,
    pub(crate) max_render: [u32; 2],
    pub(crate) bind_exposure: bool,
    pub(crate) auto_exposure: bool,
    pub(crate) planes: [f32; 2],
    pub(crate) fov: f32,
    /// The G-buffer guides, where Ray Reconstruction is wanted and a fresh
    /// pass wrote this dispatch's motion vectors ([`guides_for`]); none
    /// where it is not wanted, latched off, or there are none.
    pub(crate) guides: Option<Guides>,
    /// `[WorldToView, ViewToClip]`, left-handed row-vector matrices, from
    /// the title's viewport record where the dispatch's planes and field of
    /// view vouch for it ([`camera_matrices`]); none otherwise.
    pub(crate) camera: Option<[[[f32; 4]; 4]; 2]>,
    /// The dispatch's reactive mask texture, where it named one that
    /// resolves to a texture of ours.
    pub(crate) reactive: Option<Arc<Tex>>,
    /// The dispatch's transparency-and-composition mask texture, likewise.
    pub(crate) transparency: Option<Arc<Tex>>,
    /// The depth texture as a shader reads its depth (`Tex::view`'s format),
    /// for the guide decode; 0 where it has no such view.
    pub(crate) depth_format: u32,
    /// The dispatch's depth texture itself, for the guide decode's view of
    /// it (the raw `depth` pointer above is NGX's, lent).
    pub(crate) depth_tex: Option<Arc<Tex>>,
    /// The dispatch's colour texture itself, for the mask combiner's
    /// firefly term.
    pub(crate) color_tex: Option<Arc<Tex>>,
    /// What a fresh frame left of its reflections for the guide decode
    /// ([`super::rrhit::find`], resolved in [`super::hooks`]): the hit
    /// snapshot, the motion vectors, the water and glass layers. `None`
    /// where Ray Reconstruction is not wanted or nothing was noted; every
    /// piece of it is optional at the evaluation either way.
    pub(crate) extras: Option<super::rrhit::Found>,
}

/// One dispatch's depth and motion vectors, kept for the present that
/// follows it: Skodar's Streamline frame generation tags copies of them
/// (made at the present, in [`super::skodar`]), so the textures are noted
/// here with what the dispatch said of them. Depth and vectors are at the
/// render size, as the dispatch checks them.
pub(crate) struct Captured {
    pub(crate) depth: Arc<Tex>,
    pub(crate) vectors: Arc<Tex>,
    /// Render size, in pixels.
    pub(crate) render: [u32; 2],
    pub(crate) jitter: [f32; 2],
    /// Multiplies the motion vectors into render pixels.
    pub(crate) mv_scale: [f32; 2],
    pub(crate) reset: bool,
    /// The context's create flags (`FFX_DEPTH_INVERTED`, `FFX_MV_JITTERED`).
    pub(crate) flags: u32,
    /// `[WorldToView, ViewToClip]`, left-handed row-vector matrices, from
    /// the title's viewport record where the dispatch vouches for them
    /// ([`Inputs::camera`]); none otherwise. For XeSS frame generation
    /// ([`super::xess`]), whose constants are made with them.
    pub(crate) camera: Option<[[[f32; 4]; 4]; 2]>,
}

impl Captured {
    /// The depth is inverted, as the context was made.
    pub(crate) fn depth_inverted(&self) -> bool {
        self.flags & FFX_DEPTH_INVERTED != 0
    }

    /// The motion vectors are jittered, as the context was made.
    pub(crate) fn vectors_jittered(&self) -> bool {
        self.flags & FFX_MV_JITTERED != 0
    }
}

/// The last dispatch noted for a present, until the screen takes it
/// ([`take_captured`]). One dispatch comes to a present.
static CAPTURED: Mutex<Option<Captured>> = Mutex::new(None);

/// Notes a dispatch's depth and motion vectors for the next present.
pub(crate) fn note_captured(captured: Captured) {
    *CAPTURED.lock().unwrap_or_else(PoisonError::into_inner) = Some(captured);
}

/// Takes what [`note_captured`] noted, for a present.
pub(crate) fn take_captured() -> Option<Captured> {
    CAPTURED.lock().unwrap_or_else(PoisonError::into_inner).take()
}

// ---- The title's G-buffer, noted for Ray Reconstruction ----------------------------------------------------------------------------------
//
// The old renderer's evidence (`larp-gpu`'s `gbuffer`): its opaque deferred pass binds six colour targets
// `[29, 28, 28, 28, 34, 28]` with depth — formats below — and slots 0 (diffuse albedo), 1 (normals with smoothness)
// and 2 (specular albedo) are the guides, slot 4 the motion vectors the dispatch names. The recorder notes such a
// bind ([`note_targets`], called in `super::recorder` where the targets are bound), and a dispatch takes the guides
// of the fresh pass that wrote its own motion vectors and depth. Everything after the identification — the decode
// of the three slots, the camera, the masks — is in [`super::rrdecode`], [`super::rrmask`] and below.

/// DXGI formats of the title's deferred pass (old renderer's).
const RGBA8_UNORM: u32 = 28;
const RGBA8_UNORM_SRGB: u32 = 29;
const RG16_FLOAT: u32 = 34;
/// The G-buffer's colour targets, and the slot of its motion vectors.
const COLOUR_TARGETS: usize = 6;
const MOTION_SLOT: usize = 4;
/// The slots the guides are read from: albedo, normals with smoothness, specular.
const GUIDE_SLOTS: [usize; 3] = [0, 1, 2];
/// Frames a G-buffer seen stays good for the upscaling (old renderer's).
const FRESH_FRAMES: u64 = 1;
/// G-buffers kept sight of, as the old renderer keeps them.
const KEPT_GBUFFERS: usize = 8;

/// Whether a bound target set (eight colour formats, then depth's presence) is the title's G-buffer: RGBA8 (sRGB or
/// not) in slots 0 to 3 and 5, RG16F in slot 4, nothing in 6 and 7, with depth.
fn is_gbuffer(formats: &[u32; 9]) -> bool {
    let rgba8 = |f: u32| f == RGBA8_UNORM || f == RGBA8_UNORM_SRGB;
    (0..COLOUR_TARGETS).all(|s| if s == MOTION_SLOT { formats[s] == RG16_FLOAT } else { rgba8(formats[s]) })
        && formats[COLOUR_TARGETS..8].iter().all(|&f| f == 0)
        && formats[8] != 0
}

/// Whether a G-buffer seen at frame `seen` of `size` can guide an upscaling at frame `now` of a `render` scene.
fn usable(seen: u64, now: u64, size: [u32; 2], render: [u32; 2]) -> Result<(), &'static str> {
    if now.saturating_sub(seen) > FRESH_FRAMES {
        return Err("no G-buffer bound in the last frames");
    }
    if size[0] < render[0] || size[1] < render[1] {
        return Err("the G-buffer is smaller than the scene");
    }
    Ok(())
}

/// Each guide covers the active render rectangle.
fn guides_cover(sizes: [[u32; 2]; 3], render: [u32; 2]) -> bool {
    sizes.iter().all(|[w, h]| *w >= render[0] && *h >= render[1])
}

/// A G-buffer pass pairs with a dispatch when the motion vectors and depth it bound are the dispatch's own objects.
fn pairs(seen: (usize, usize), dispatch: (usize, usize)) -> bool {
    seen.0 != 0 && seen.1 != 0 && seen == dispatch
}

#[derive(Clone, Copy)]
struct Sighting {
    frame: u64,
    size: [u32; 2],
    own: bool,
}

fn area(size: [u32; 2]) -> u64 {
    u64::from(size[0]) * u64::from(size[1])
}

/// Which sighting guides an upscaling: its own fresh pass first (smallest that fits), else the freshest largest
/// fresh pass, as the old renderer picks.
fn pick(seen: &[Sighting], now: u64, render: [u32; 2]) -> Result<usize, &'static str> {
    let fresh = |s: &Sighting| usable(s.frame, now, s.size, render).is_ok();
    let best = seen
        .iter()
        .enumerate()
        .filter(|(_, s)| s.own && fresh(s))
        .min_by_key(|(_, s)| (now.saturating_sub(s.frame), area(s.size)));
    if let Some((at, _)) = best {
        return Ok(at);
    }
    if seen.is_empty() {
        return Err("no G-buffer bound yet");
    }
    if let Some(s) = seen.iter().filter(|s| s.own).max_by_key(|s| s.frame) {
        return usable(s.frame, now, s.size, render).and(Err("no G-buffer bound in the last frames"));
    }
    seen.iter()
        .enumerate()
        .filter(|(_, s)| fresh(s))
        .min_by_key(|(_, s)| (now.saturating_sub(s.frame), std::cmp::Reverse(area(s.size))))
        .map(|(at, _)| at)
        .ok_or("no G-buffer pass wrote the dispatch's motion vectors and depth")
}

/// One colour target as the recorder bound it: its texture, the title's object behind the view, and the format the
/// view binds it in (the view's own format where it has one, else the texture's description's).
pub(crate) struct BoundTarget {
    pub(crate) tex: Arc<Tex>,
    pub(crate) object: usize,
    pub(crate) format: u32,
}

/// A G-buffer bind the recorder noted: the guide textures, whether the albedo target was bound sRGB, its size and frame.
struct Seen {
    guides: [Arc<Tex>; 3],
    sizes: [[u32; 2]; 3],
    albedo_srgb: bool,
    frame: u64,
    vectors: usize,
    depth: usize,
}

static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

fn keep(all: &mut Vec<Seen>, seen: Seen) {
    if let Some(at) = all.iter().position(|s| s.sizes[0] == seen.sizes[0] && s.vectors == seen.vectors && s.depth == seen.depth) {
        all[at] = seen;
        return;
    }
    if all.len() >= KEPT_GBUFFERS
        && let Some((at, frame, size)) = all.iter().enumerate().min_by_key(|(_, s)| (s.frame, area(s.sizes[0]))).map(|(at, s)| (at, s.frame, area(s.sizes[0])))
    {
        // A smaller pass of the same frame never evicts a larger one kept (the old renderer's).
        if frame == seen.frame && size > area(seen.sizes[0]) {
            return;
        }
        all.swap_remove(at);
    }
    all.push(seen);
}

/// Colour (and depth) targets were bound (`super::recorder`): kept, where they are the G-buffer ([`is_gbuffer`]),
/// with the frame they were bound in. Nothing is kept while [`watching`] is false.
pub(crate) fn note_targets(colours: &[BoundTarget], depth: Option<usize>) {
    if !watching() {
        return;
    }
    let mut formats = [0u32; 9];
    for (i, t) in colours.iter().take(8).enumerate() {
        formats[i] = t.format;
    }
    formats[8] = u32::from(depth.is_some());
    if !is_gbuffer(&formats) {
        return;
    }
    let mut guides = Vec::with_capacity(3);
    let mut sizes = [[0u32; 2]; 3];
    for (slot, size) in GUIDE_SLOTS.iter().zip(&mut sizes) {
        let Some(t) = colours.get(*slot) else { return };
        let Ok(width) = u32::try_from(t.tex.title.width) else { return };
        *size = [width, t.tex.title.height];
        guides.push(t.tex.clone());
    }
    let Some(vectors) = colours.get(MOTION_SLOT).map(|t| t.object) else { return };
    let seen = Seen {
        guides: [guides[0].clone(), guides[1].clone(), guides[2].clone()],
        sizes,
        albedo_srgb: formats[0] == RGBA8_UNORM_SRGB,
        frame: super::frames::now(),
        vectors,
        depth: depth.unwrap_or(0),
    };
    let mut all = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if all.is_empty() {
        tracing::info!(size = format_args!("{}x{}", seen.sizes[0][0], seen.sizes[0][1]), formats = format_args!("{formats:?}"), "DLSS Ray Reconstruction: the title's G-buffer found (its guides would come from it)");
    }
    keep(&mut all, seen);
}

/// The G-buffer guides for a `render`-sized dispatch naming motion vectors `vectors` and depth `depth`; why not, if
/// there are none fresh and covering it.
pub(crate) struct Guides {
    /// Diffuse albedo, normals with smoothness, specular albedo, as the title bound them (not yet decoded).
    pub(crate) targets: [Arc<Tex>; 3],
    /// The albedo target was bound sRGB.
    pub(crate) albedo_srgb: bool,
}

pub(crate) fn guides_for(render: [u32; 2], vectors: usize, depth: usize) -> Result<Guides, &'static str> {
    let all = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let sightings: Vec<Sighting> = all
        .iter()
        .map(|s| Sighting { frame: s.frame, size: s.sizes[0], own: pairs((s.vectors, s.depth), (vectors, depth)) })
        .collect();
    let at = pick(&sightings, super::frames::now(), render)?;
    let seen = &all[at];
    if !guides_cover(seen.sizes, render) {
        return Err("a guide is missing or smaller than the scene");
    }
    Ok(Guides { targets: seen.guides.clone(), albedo_srgb: seen.albedo_srgb })
}

/// Ray Reconstruction's readiness at a dispatch, said once (and latched
/// where permanent): its library and capability first, then the guides,
/// the camera and the decode pass. Resolution of the guides and the camera
/// happened in hooks ([`super::hooks::dlss_evaluate`]); here they are only
/// judged, so a dispatch Ray Reconstruction cannot take falls back to
/// Super Resolution for that dispatch and asks again at the next.
enum RrAttempt {
    /// Everything Ray Reconstruction is handed is there.
    Ready,
    /// Not this dispatch: `(latch, why)`. A latch (no library, a pass that
    /// failed to compile) ends the asking for this run; a missing guide or
    /// camera does not.
    Not(bool, String),
}

fn rr_attempt(ngx: &ngx::Ngx, input: &Inputs) -> RrAttempt {
    if !ngx.rr_available() {
        let cap = &ngx.capability;
        return RrAttempt::Not(
            true,
            format!(
                "DLSS Ray Reconstruction unavailable (SuperSamplingDenoising.Available {:?}, NeedsUpdatedDriver {:?}, \
                 FeatureInitResult {}; nvngx_dlssd.dll beside the program in dlss\\ or streamline\\: {})",
                cap.rr_available,
                cap.rr_needs_updated_driver,
                ngx::init_result_text(cap.rr_init_result),
                ngx::rr_dll_present(),
            ),
        );
    }
    if input.guides.is_none() {
        // (The reason guides_for gave in hooks is not kept with the dispatch;
        // the common ones are told apart by whether any pass was noted.)
        let noted = !SEEN.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        return RrAttempt::Not(
            false,
            if noted {
                "no fresh G-buffer pass wrote this dispatch's motion vectors and depth at a size covering the scene".into()
            } else {
                "no G-buffer bound yet".into()
            },
        );
    }
    if input.camera.is_none() {
        return RrAttempt::Not(
            false,
            format!(
                "no validated title camera for this dispatch (its viewport record, or the planes {:?} and fov {} it \
                 states, do not agree): WorldToViewMatrix cannot be given, a projection alone is not enough",
                input.planes, input.fov
            ),
        );
    }
    if super::rrdecode::failed() {
        return RrAttempt::Not(true, "the guide decode pass failed to compile".into());
    }
    if !super::rrdecode::ready() {
        return RrAttempt::Not(false, "the guide decode pass is not made (yet)".into());
    }
    RrAttempt::Ready
}

/// The last Ray Reconstruction fallback reason said.
static RR_FELL_BACK: Mutex<Option<String>> = Mutex::new(None);

/// Says a fallback reason once and, where permanent, latches Ray
/// Reconstruction off. Super Resolution is untouched.
fn note_rr_fallback(latch: bool, why: &str) {
    {
        let mut said = RR_FELL_BACK.lock().unwrap_or_else(|e| e.into_inner());
        if said.as_deref() != Some(why) {
            *said = Some(why.to_owned());
            tracing::info!(why, "DLSS Ray Reconstruction: Super Resolution fallback");
        }
    }
    if latch && !RR_BROKEN.swap(true, Relaxed) {
        RR_WATCHING.store(false, Relaxed);
        tracing::warn!(why, "DLSS Ray Reconstruction: latched off for this run; Super Resolution is unchanged");
    }
}

/// Whether Ray Reconstruction evaluates at this dispatch, and if not, why
/// ([`note_rr_fallback`]).
fn rr_ready(ngx: &ngx::Ngx, input: &Inputs) -> bool {
    if !rr_wanted() || RR_BROKEN.load(Relaxed) {
        return false;
    }
    match rr_attempt(ngx, input) {
        RrAttempt::Ready => true,
        RrAttempt::Not(latch, why) => {
            note_rr_fallback(latch, &why);
            false
        }
    }
}

// ---- The title's camera, from its viewport record ------------------------------------------------------------------------------
//
// The old renderer takes Ray Reconstruction's matrices from the constant
// buffer its TemporalResolve passes bind (`CBV(1,152)`, by program hash on
// its own D3D12 layer), validated against the dispatch. Hustler records no
// upscale dispatch — the title's FidelityFX shaders never run here — and
// the `aside` list puts the last recorded dispatch's bindings away before
// anything of Ray Reconstruction's could read them, so that buffer is not
// reachable at a dispatch. Its source is: the title's viewport record for
// the frame being drawn, which `pass_postfx_chain_q` itself takes the
// dispatch's planes and field of view from, and which the old renderer's
// frame generation reads through `larp_game::hooks::Viewports` (the same
// table Hustler's one build names). Hooks reads the record
// ([`super::hooks`]); the conversion and its checks are here, ported from
// the old renderer's `dlssfg::View::of_parts`, which Ray Reconstruction's
// `camera_matrices` also uses.

/// At and past this far plane a projection is the infinite-far one (the old
/// renderer's `FAR_LIMIT`).
const FAR_LIMIT: f64 = 1e30;

/// A left-handed perspective projection (row vectors): depth 0 at `near`
/// and 1 at `far`, or reversed where depth is inverted; an endless far
/// plane gives the infinite form. `None` where the numbers are no
/// projection. (The old renderer's `dlssfg::perspective_lh`, its
/// `from_clip` half not needed here.)
fn perspective_lh(near: f64, far: f64, fov: f64, aspect: f64, depth_inverted: bool) -> Option<[[f32; 4]; 4]> {
    if !(near.is_finite()
        && !far.is_nan()
        && near > 0.0
        && near < far.min(FAR_LIMIT)
        && fov.is_finite()
        && fov > 0.01
        && fov < 3.1
        && aspect.is_finite()
        && aspect > 0.1
        && aspect < 10.0)
    {
        return None;
    }
    let sy = 1.0 / (fov * 0.5).tan();
    let sx = sy / aspect;
    let (a, b) = match (far >= FAR_LIMIT, depth_inverted) {
        (false, false) => (far / (far - near), -near * far / (far - near)),
        (false, true) => (-near / (far - near), near * far / (far - near)),
        (true, false) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    let to_clip = [
        [sx, 0.0, 0.0, 0.0],
        [0.0, sy, 0.0, 0.0],
        [0.0, 0.0, a, 1.0],
        [0.0, 0.0, b, 0.0],
    ];
    to_clip
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then(|| to_clip.map(|row| row.map(|v| v as f32)))
}

/// `[WorldToView, ViewToClip]` (row-major, row vectors, left-handed: `+X`
/// right, `+Y` up, `+Z` forward) from a viewport record's camera matrix
/// (rows right, up, back and position in the world) and perspective (near,
/// far, vertical field of view in degrees, aspect), where the record is a
/// camera at all — finite, its axes of length one and at right angles —
/// and its projection is the one the dispatch names (`planes`, `fov` in
/// radians). The title's basis is right-handed (`-Z` forward); it is
/// converted here, as the old renderer's `View::of_parts` converts it.
pub(crate) fn camera_matrices(
    matrix: [[f32; 4]; 4],
    perspective: [f32; 4],
    planes: [f32; 2],
    dispatch_fov: f32,
    depth_inverted: bool,
) -> Option<[[[f32; 4]; 4]; 2]> {
    let axis = |i: usize| [f64::from(matrix[i][0]), f64::from(matrix[i][1]), f64::from(matrix[i][2])];
    let (right, up, back, at) = (axis(0), axis(1), axis(2), axis(3));
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let all = [right, up, back, at];
    if !all.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    let unit = |a: [f64; 3]| (dot(a, a) - 1.0).abs() < 0.02;
    let square = |a: [f64; 3], b: [f64; 3]| dot(a, b).abs() < 0.02;
    if !(unit(right) && unit(up) && unit(back) && square(right, up) && square(up, back) && square(back, right)) {
        return None;
    }
    let (rec_near, rec_far, fov_degrees, aspect) = (perspective[0], perspective[1], perspective[2], perspective[3]);
    if rec_near.is_nan() || rec_far.is_nan() || planes.iter().any(|p| p.is_nan()) {
        return None;
    }
    let (near, far) = (f64::from(rec_near.min(rec_far)), f64::from(rec_near.max(rec_far)));
    let fov = f64::from(fov_degrees).to_radians();
    let aspect = f64::from(aspect);
    let (least, most) = (f64::from(planes[0].min(planes[1])), f64::from(planes[0].max(planes[1])));
    let close = |a: f64, b: f64| (a >= FAR_LIMIT && b >= FAR_LIMIT) || (a - b).abs() <= 1e-3 * a.abs().max(b.abs());
    if !(close(near, least) && close(far, most) && close(fov, f64::from(dispatch_fov))) {
        return None;
    }
    let to_clip = perspective_lh(near, far, fov, aspect, depth_inverted)?;
    let forward = [-back[0], -back[1], -back[2]];
    let from_world = [
        [right[0], up[0], forward[0], 0.0],
        [right[1], up[1], forward[1], 0.0],
        [right[2], up[2], forward[2], 0.0],
        [-dot(at, right), -dot(at, up), -dot(at, forward), 1.0],
    ];
    Some([from_world.map(|row| row.map(|v| v as f32)), to_clip])
}

/// The title's FidelityFX context, as [`create_context`] made it.
struct Context {
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    dispatches: AtomicU64,
    seen: Mutex<Option<Instant>>,
}

fn read<T: Copy>(desc: *const u8, offset: usize) -> T {
    // SAFETY: a field of the description the title passed, by the layout of `ffx_upscale.h`.
    unsafe { desc.add(offset).cast::<T>().read_unaligned() }
}

/// A description's type, first in it.
fn header_type(desc: *const u8) -> u64 {
    // SAFETY: the title's description, its type first.
    unsafe { desc.cast::<u64>().read_unaligned() }
}

fn once_unknown(what: &str, kind: u64) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::warn!(call = what, kind = format_args!("{kind:#x}"), "DLSS: a FidelityFX description of a kind not answered (said once)");
    }
}

/// `ffxCreateContext`: the title does not test the result, and a context is written whatever NGX answered (as in the old renderer).
/// Nothing is made on the card here: a feature is made at the first dispatch, on a list of ours.
pub(crate) extern "system" fn create_context(context: *mut *mut c_void, desc: *const u8, _alloc: *const c_void) -> u32 {
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != CREATE_UPSCALE {
        once_unknown("create", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    let ctx = Context {
        flags: read(desc, 0x10),
        max_render: [read(desc, 0x14), read(desc, 0x18)],
        max_upscale: [read(desc, 0x1C), read(desc, 0x20)],
        dispatches: AtomicU64::new(0),
        seen: Mutex::new(None),
    };
    tracing::info!(
        flags = format_args!("{:#x}", ctx.flags),
        hdr = ctx.flags & FFX_HDR != 0,
        depth_inverted = ctx.flags & FFX_DEPTH_INVERTED != 0,
        auto_exposure = ctx.flags & FFX_AUTO_EXPOSURE != 0,
        max_render = format_args!("{}x{}", ctx.max_render[0], ctx.max_render[1]),
        max_upscale = format_args!("{}x{}", ctx.max_upscale[0], ctx.max_upscale[1]),
        "DLSS: the title made its FidelityFX context"
    );
    // SAFETY: the title's slot for the context; the reference is the title's, given back at destroy.
    unsafe { context.write(std::sync::Arc::into_raw(std::sync::Arc::new(ctx)).cast_mut().cast()) };
    FFX_OK
}

/// `ffxDestroyContext`.
pub(crate) extern "system" fn destroy_context(context: *mut *mut c_void, _alloc: *const c_void) -> u32 {
    if context.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx = unsafe { context.read() };
    if ctx.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: the title owns one reference, made by `create_context`.
    drop(unsafe { std::sync::Arc::from_raw(ctx.cast::<Context>()) });
    // SAFETY: the title's slot.
    unsafe { context.write(std::ptr::null_mut()) };
    tracing::debug!("DLSS: the title destroyed its FidelityFX context");
    FFX_OK
}

/// The jitter phases DLSS takes for a render-to-display ratio: `ceil(8 * ratio^2)`, sixteen at the least. (The old renderer asked
/// NGX's driver version for more; here the floor is enough.)
fn jitter_phase_count(render: u32, display: u32) -> i32 {
    let ratio = display as f32 / render.max(1) as f32;
    ((8.0 * ratio * ratio).ceil() as i32).max(16)
}

/// FSR's Halton number (`ffx_fsr3upscaler.cpp` `halton`), as the old renderer answers it.
fn halton(index: i32, base: i32) -> f32 {
    let (mut f, mut result) = (1.0f32, 0.0f32);
    let mut current = index;
    while current > 0 {
        f /= base as f32;
        result += f * (current % base) as f32;
        current = (current as f32 / base as f32).floor() as i32;
    }
    result
}

/// `ffxQuery`: the phases, the jitter of a phase (which the title then renders with, and passes back in the dispatch), and the
/// memory DLSS takes (none is asked of the title: NGX keeps its own).
pub(crate) extern "system" fn query(_context: *mut *mut c_void, desc: *mut u8) -> u32 {
    if desc.is_null() {
        return FFX_PARAMETER;
    }
    let desc = desc.cast_const();
    match header_type(desc) {
        QUERY_PHASE_COUNT => {
            let render: u32 = read(desc, 0x10);
            let display: u32 = read(desc, 0x14);
            let out: *mut i32 = read(desc, 0x18);
            if render == 0 || out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: the title's out pointer.
            unsafe { out.write(jitter_phase_count(render, display)) };
            FFX_OK
        }
        QUERY_JITTER_OFFSET => {
            let index: i32 = read(desc, 0x10);
            let count: i32 = read(desc, 0x14);
            let (x, y): (*mut f32, *mut f32) = (read(desc, 0x18), read(desc, 0x20));
            if count <= 0 || x.is_null() || y.is_null() {
                return FFX_PARAMETER;
            }
            let i = index.rem_euclid(count) + 1;
            // SAFETY: the title's out pointers.
            unsafe {
                x.write(halton(i, 2) - 0.5);
                y.write(halton(i, 3) - 0.5);
            }
            FFX_OK
        }
        QUERY_GPU_MEMORY => {
            let out: *mut u64 = read(desc, 0x10);
            if out.is_null() {
                return FFX_PARAMETER;
            }
            // SAFETY: two words at the title's out pointer (total, aliasable).
            unsafe {
                out.write_unaligned(0);
                out.add(1).write_unaligned(0);
            }
            FFX_OK
        }
        other => {
            once_unknown("query", other);
            FFX_UNKNOWN_DESCTYPE
        }
    }
}

/// The perf-quality value for a render-to-output ratio (the old renderer's, on the title's grid). DLAA only at an exact 1:1.
fn perf_quality(ratio: f32) -> i32 {
    match ratio {
        r if r >= 0.98 => DLAA,
        r if r >= 0.65 => MAX_QUALITY,
        r if r >= 0.57 => 1,
        r if r >= 0.49 => 0,
        _ => 3,
    }
}

/// [`perf_quality`] for two sizes: both axes count, and a smaller subrect of a native frame is never DLAA.
fn sr_quality(render: [u32; 2], output: [u32; 2]) -> i32 {
    if output[0] > 0 && output[1] > 0 && render == output {
        return DLAA;
    }
    let rx = render[0] as f32 / output[0].max(1) as f32;
    let ry = render[1] as f32 / output[1].max(1) as f32;
    let q = perf_quality(rx.min(ry));
    if q == DLAA { MAX_QUALITY } else { q }
}

/// Whether the split-default preset at `quality` exposes by itself (Preset L, UltraPerformance only).
fn sr_auto_exposure(quality: i32) -> bool {
    quality == 3
}

// ---- The render size of the mode the player chose ----------------------------------------------------------------------------------------

/// Both sides of the render size are multiples of this (the old renderer's grid): targets of a half, a quarter and a sixteenth of
/// the size round down, and the counts of tiles round up.
const GRID: i32 = 16;
/// The most tiles of [`GRID`] pixels a side of the render size has: past pixel 4096 the title's tiled lighting lists tile 256 of a
/// row as tile 0 of another, so nothing there is lit.
const MAX_TILES: i32 = 256;

/// What `upscaler_mode` asks for: native 1.0 (DLAA), ultra quality 0.77, quality 2/3, balanced 0.58, performance 0.5, ultra
/// performance 1/3 (`larp-game`'s choices, whose values are the scales). None set: the title's own two thirds, as DLSS had it
/// before the modes were wired.
fn wanted_scale() -> f64 {
    match crate::settings::wanted(Target::UpscalerScale) {
        Some(scale) if scale.is_finite() && (0.2..=1.0).contains(&scale) => scale,
        _ => 2.0 / 3.0,
    }
}

/// What decides the size the engine draws at: the scale asked for while DLSS answers (the bits of an `f32`), 0 while it does not. The engine asks
/// for the size only where it makes its pictures anew, and is told to when this changes (`engine::reflections`).
pub(crate) fn drawn() -> u32 {
    if active() { (wanted_scale() as f32).to_bits() } else { 0 }
}

/// `scale`, or the largest one that keeps both sides of the render size within [`MAX_TILES`]: one scale for the two, so the
/// picture keeps its shape (the old renderer's limit).
fn lit_scale(width: i32, height: i32, scale: f64) -> f64 {
    let longest = f64::from(width.max(height).max(1));
    scale.min(f64::from(MAX_TILES * GRID) / longest)
}

/// Each side `scale` of the output's, to the nearest line of the title's grid that is not past the output's. Native 1.0x keeps
/// the exact output dimensions (the old renderer's rounding).
fn scaled_size(width: i32, height: i32, scale: f64) -> (i32, i32) {
    let unit = if scale == 1.0 { 1 } else { GRID };
    let side = |output: i32| {
        let lines = (f64::from(output) * scale / f64::from(unit) + 0.5).floor() as i32;
        lines.min(output / unit).max(1) * unit
    };
    (side(width), side(height))
}

/// Render sizes asked of NGX, by (output, scale): the optimal-settings question is not one to ask at every frame reset a second
/// time for the same sizes.
static SIZES: Mutex<Vec<((i32, i32, u32), (i32, i32))>> = Mutex::new(Vec::new());

/// The render sizes NGX recommends for an output of `out` at `quality`, by its optimal settings: none where the core offers no
/// such function, the call fails, or it answers nothing we can read. The parameter names are NGX's (`OutWidth`/`OutHeight` and
/// `PerfQualityValue` in, `OptimalSettings.InWidth`/`InHeight` out); a core that knows them under other names answers nothing
/// readable here and the caller falls back to its own sizes.
fn optimal_size(out: [u32; 2], quality: i32) -> Option<[u32; 2]> {
    let ngx = ngx::loaded()?;
    let get = ngx.optimal_settings?;
    let _held = ngx::lock();
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !ngx::succeeded(result) || params.is_null() {
        return None;
    }
    let map = Map { params, layout: ngx.layout };
    map.set_u32(c"OutWidth", out[0]);
    map.set_u32(c"OutHeight", out[1]);
    map.set_i32(c"PerfQualityValue", quality);
    // SAFETY: the export, with a live map of the core's.
    let result = unsafe { get(params) };
    let size = if ngx::succeeded(result) {
        match (map.get_u32(c"OptimalSettings.InWidth"), map.get_u32(c"OptimalSettings.InHeight")) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some([w, h]),
            _ => None,
        }
    } else {
        None
    };
    // SAFETY: a map from `allocate`.
    unsafe { (ngx.destroy)(params) };
    size
}

/// The render size for an output of `out_width` x `out_height` at the mode the player chose: NGX's recommended sizes where they
/// say what the mode says (within a fiftieth of its scale, and never past the output; native is exactly the output), else
/// [`scaled_size`] of the mode's scale. Asked at the title's frame resets, through its render-size function
/// (`engine::small::fsr_render_size`), so a change of mode takes effect at a reset, as the title's own settings do; it asks
/// for one ([`drawn`]).
/// Where DLSS does not answer nothing here is called.
pub(crate) fn render_size_for(out_width: i32, out_height: i32) -> (i32, i32) {
    if out_width <= 0 || out_height <= 0 {
        return (out_width, out_height);
    }
    let scale = wanted_scale();
    let key = (out_width, out_height, (scale as f32).to_bits());
    if let Some(&(_, size)) = SIZES.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(k, _)| *k == key) {
        return size;
    }
    let scaled = scaled_size(out_width, out_height, lit_scale(out_width, out_height, scale));
    let out = [out_width as u32, out_height as u32];
    let quality = sr_quality([scaled.0 as u32, scaled.1 as u32], out);
    let size = optimal_size(out, quality)
        .filter(|in_size| {
            let fits = in_size[0] <= out[0] && in_size[1] <= out[1];
            let says = if scale == 1.0 {
                *in_size == out
            } else {
                (f64::from(in_size[0]) / f64::from(out[0]) - scale).abs() <= 0.02
                    && (f64::from(in_size[1]) / f64::from(out[1]) - scale).abs() <= 0.02
            };
            fits && says
        })
        .map_or(scaled, |[w, h]| (w as i32, h as i32));
    let mut sizes = SIZES.lock().unwrap_or_else(PoisonError::into_inner);
    if sizes.len() >= 8 {
        sizes.clear();
    }
    sizes.push((key, size));
    size
}

/// `ffxDispatch`: DLSS evaluated where the title's frame stands, into the output it named. The title's own FSR shaders never run.
pub(crate) extern "system" fn dispatch(context: *mut *mut c_void, desc: *const u8) -> u32 {
    if context.is_null() || desc.is_null() {
        return FFX_PARAMETER;
    }
    if header_type(desc) != DISPATCH_UPSCALE {
        once_unknown("dispatch", header_type(desc));
        return FFX_UNKNOWN_DESCTYPE;
    }
    // SAFETY: the title's slot, holding what `create_context` wrote.
    let ctx_ptr = unsafe { context.read() }.cast::<Context>();
    if ctx_ptr.is_null() {
        return FFX_PARAMETER;
    }
    // SAFETY: made by `create_context`, alive until the title destroys it; only atomics and one mutex are touched here.
    let ctx = unsafe { &*ctx_ptr };
    // `FfxApiResource`: the resource first, 0x30 bytes each.
    let resource = |offset: usize| read::<usize>(desc, offset);
    let (color, depth, vectors, exposure, output) = (resource(0x18), resource(0x48), resource(0x78), resource(0xA8), resource(0x138));
    let mut jitter: [f32; 2] = [read(desc, 0x168), read(desc, 0x16C)];
    jitter.iter_mut().for_each(|j| {
        if !j.is_finite() {
            *j = 0.0;
        }
    });
    let mut mv_scale: [f32; 2] = [read(desc, 0x170), read(desc, 0x174)];
    mv_scale.iter_mut().for_each(|s| {
        if !s.is_finite() || *s == 0.0 {
            *s = 1.0;
        }
    });
    let render: [u32; 2] = [read(desc, 0x178), read(desc, 0x17C)];
    let upscale: [u32; 2] = [read(desc, 0x180), read(desc, 0x184)];
    let frame_ms = read::<f32>(desc, 0x190);
    let frame_ms = if frame_ms.is_finite() && frame_ms >= 0.0 { frame_ms } else { 16.667 };
    let pre_exposure = read::<f32>(desc, 0x194);
    let pre_exposure = if pre_exposure.is_finite() && pre_exposure > 0.0 { pre_exposure } else { 1.0 };
    let quality = sr_quality(render, upscale);
    let by_itself = sr_auto_exposure(quality);
    let exposure_given = exposure != 0;
    // A gap over a second restarts the history, as a reset does.
    let paused = {
        let mut seen = ctx.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let paused = seen.is_some_and(|t| t.elapsed() > PAUSED);
        *seen = Some(Instant::now());
        paused
    };
    let ask = Ask {
        color,
        depth,
        vectors,
        exposure,
        output,
        jitter,
        mv_scale,
        render,
        upscale,
        pre_exposure,
        frame_ms,
        reset: read::<u8>(desc, 0x198) != 0 || paused,
        flags: ctx.flags,
        max_render: ctx.max_render,
        bind_exposure: exposure_given && !by_itself,
        auto_exposure: ctx.flags & FFX_AUTO_EXPOSURE != 0 || !exposure_given || by_itself,
        planes: [read(desc, 0x19C), read(desc, 0x1A0)],
        fov: read(desc, 0x1A4),
        // The mask resources of the dispatch description (the old renderer's
        // `REACTIVE_MASK_OFFSET` / `TRANSPARENCY_AND_COMPOSITION_OFFSET`).
        reactive: resource(0xD8),
        transparency: resource(0x108),
    };
    let was_active = active();
    super::paths::upscaled(render, upscale);
    super::mirror_leaves::finished(upscale[1], ask.fov);
    RR_WATCHING.store(rr_wanted() && was_active && !RR_BROKEN.load(Relaxed), Relaxed);
    if RR_WATCHING.load(Relaxed) {
        // Start the guide decode and mask passes compiling now: until they
        // are made a dispatch falls back to Super Resolution (the old
        // renderer's `prepare`).
        super::rrdecode::prepare();
        super::rrmask::prepare();
    }
    match super::hooks::dlss_evaluate(ask) {
        Ok(()) => {
            let n = ctx.dispatches.fetch_add(1, Relaxed) + 1;
            if n == 1 {
                tracing::info!(
                    render = format_args!("{}x{}", render[0], render[1]),
                    upscale = format_args!("{}x{}", upscale[0], upscale[1]),
                    jitter = format_args!("{} {}", jitter[0], jitter[1]),
                    "DLSS: the title's first upscaler dispatch, evaluated by DLSS"
                );
            }
            FFX_OK
        }
        Err(why) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            static SAID_INACTIVE: AtomicBool = AtomicBool::new(false);
            if was_active && !SAID.swap(true, Relaxed) {
                tracing::error!(why, "DLSS: a dispatch could not be evaluated; the title's own upscaler takes over (said once)");
            } else if !was_active && !SAID_INACTIVE.swap(true, Relaxed) {
                tracing::warn!(why, "DLSS: a dispatch arrived while DLSS is not active; nothing is written (said once)");
            }
            if was_active {
                BROKEN.store(true, Relaxed);
            }
            FFX_ERROR
        }
    }
}

/// A feature made for one (render, output) pair: its handle and the parameter map it evaluates with, kept for the run. What a
/// size change leaves behind is not released here (NGX releases on its own schedule in the old renderer; a handle a size); the
/// sizes a run asks for are few.
struct Feature {
    wanted_render: [u32; 2],
    upscale: [u32; 2],
    flags: i32,
    quality: i32,
    /// Ray Reconstruction's, not Super Resolution's: the two are kept apart
    /// by this and by their create flags.
    rr: bool,
    handle: usize,
    params: usize,
    evaluated: bool,
    /// A Ray Reconstruction feature's camera matrices, kept at a stable
    /// address (boxed, updated in place): the evaluation hands NGX their
    /// pointers ([`evaluate_rr`]). Unused by Super Resolution.
    camera: Box<[[[f32; 4]; 4]; 2]>,
}

static FEATURES: Mutex<Vec<Feature>> = Mutex::new(Vec::new());

fn features() -> std::sync::MutexGuard<'static, Vec<Feature>> {
    FEATURES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The create flags for one dispatch, from what its context was made with.
fn create_flags(input: &Inputs) -> i32 {
    let mut flags = 0;
    if input.flags & FFX_HDR != 0 {
        flags |= DLSS_IS_HDR;
    }
    if input.flags & FFX_DISPLAY_RESOLUTION_MV == 0 {
        flags |= DLSS_MV_LOW_RES;
    }
    if input.flags & FFX_MV_JITTERED != 0 {
        flags |= DLSS_MV_JITTERED;
    }
    if input.flags & FFX_DEPTH_INVERTED != 0 {
        flags |= DLSS_DEPTH_INVERTED;
    }
    if input.auto_exposure {
        flags |= DLSS_AUTO_EXPOSURE;
    }
    flags
}

/// One texture's change of layout, for [`turn`].
pub(super) struct Turn {
    resource: *mut c_void,
    from: D3D12_BARRIER_LAYOUT,
    to: D3D12_BARRIER_LAYOUT,
    before: D3D12_BARRIER_ACCESS,
    after: D3D12_BARRIER_ACCESS,
    sync_before: D3D12_BARRIER_SYNC,
    sync_after: D3D12_BARRIER_SYNC,
}

impl Turn {
    fn back(&self) -> Turn {
        Turn {
            resource: self.resource,
            from: self.to,
            to: self.from,
            before: self.after,
            after: self.before,
            sync_before: self.sync_after,
            sync_after: self.sync_before,
        }
    }
}

/// Puts one barrier call of layout changes into `list`. The resources whole: DLSS reads and writes whole textures.
pub(super) fn turn(list: &ID3D12GraphicsCommandList7, changes: &[Turn]) {
    let barriers: Vec<D3D12_TEXTURE_BARRIER> = changes
        .iter()
        .map(|c| D3D12_TEXTURE_BARRIER {
            SyncBefore: c.sync_before,
            SyncAfter: c.sync_after,
            AccessBefore: c.before,
            AccessAfter: c.after,
            LayoutBefore: c.from,
            LayoutAfter: c.to,
            // SAFETY: the texture's own pointer, kept alive by the recorder's list; it is only lent (nothing counts it), as in `layouts`.
            pResource: unsafe { std::mem::transmute::<usize, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(c.resource as usize) },
            Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE { IndexOrFirstMipLevel: u32::MAX, ..Default::default() },
            Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
        })
        .collect();
    let group = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: barriers.len() as u32,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: barriers.as_ptr() },
    }];
    // SAFETY: an open list of ours; the barriers live for the call, the resources are kept by the recorder's list.
    unsafe { list.Barrier(&group) };
}

/// What DLSS reads comes from `COMMON`, where the recorder keeps every texture between its lists, and what it writes goes there.
pub(super) fn srv_turn(resource: *mut c_void, to_srv: bool) -> Turn {
    if to_srv {
        Turn {
            resource,
            from: D3D12_BARRIER_LAYOUT_COMMON,
            to: D3D12_BARRIER_LAYOUT_SHADER_RESOURCE,
            before: D3D12_BARRIER_ACCESS_COMMON,
            after: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
            sync_before: D3D12_BARRIER_SYNC_ALL,
            sync_after: D3D12_BARRIER_SYNC_ALL_SHADING,
        }
    } else {
        Turn {
            resource,
            from: D3D12_BARRIER_LAYOUT_SHADER_RESOURCE,
            to: D3D12_BARRIER_LAYOUT_COMMON,
            before: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
            after: D3D12_BARRIER_ACCESS_COMMON,
            sync_before: D3D12_BARRIER_SYNC_ALL_SHADING,
            sync_after: D3D12_BARRIER_SYNC_ALL,
        }
    }
}

/// The output's turn, to unordered access and back.
pub(super) fn uav_turn(resource: *mut c_void, to_uav: bool) -> Turn {
    const WRITTEN: D3D12_BARRIER_SYNC = D3D12_BARRIER_SYNC(D3D12_BARRIER_SYNC_ALL_SHADING.0 | D3D12_BARRIER_SYNC_CLEAR_UNORDERED_ACCESS_VIEW.0);
    if to_uav {
        Turn {
            resource,
            from: D3D12_BARRIER_LAYOUT_COMMON,
            to: D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
            before: D3D12_BARRIER_ACCESS_COMMON,
            after: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            sync_before: D3D12_BARRIER_SYNC_ALL,
            sync_after: WRITTEN,
        }
    } else {
        Turn {
            resource,
            from: D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
            to: D3D12_BARRIER_LAYOUT_COMMON,
            before: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            after: D3D12_BARRIER_ACCESS_COMMON,
            sync_before: WRITTEN,
            sync_after: D3D12_BARRIER_SYNC_ALL,
        }
    }
}

/// Why a Ray Reconstruction attempt of this dispatch could not evaluate:
/// permanent failures (a pass that failed to compile, NGX refusing the
/// evaluation) latch Ray Reconstruction off; transient ones fall back to
/// Super Resolution for this dispatch only.
enum RrFail {
    Transient(String),
    Permanent(String),
}

impl RrFail {
    fn permanent(&self) -> bool {
        matches!(self, RrFail::Permanent(_))
    }
    fn why(&self) -> &str {
        match self {
            RrFail::Transient(w) | RrFail::Permanent(w) => w,
        }
    }
}

/// What a Ray Reconstruction decode wrote that the evaluation binds: the
/// combined mask, the hit distance (where a snapshot was bound in the
/// decode) and the specular motion vectors (where they were made). The
/// decoded guides and the sanitised colour are always bound.
struct RrDone {
    mask: bool,
    hit: bool,
    spec_mv: bool,
    /// How quickly to follow the light: path traced light only.
    quick: bool,
}

/// What a Ray Reconstruction dispatch needs beyond the common pictures:
/// the decoded guides' textures and, where the combiner is made and a mask
/// input is there, its output.
struct RrStuff {
    decoded: Arc<super::rrdecode::Outputs>,
    mask: Option<Arc<super::rrmask::MaskOut>>,
    /// The light of this picture is path traced: what that knows of it.
    paths: Option<super::paths::Guides>,
}

/// Evaluates DLSS on `list`, which is open and ours: the feature for these sizes made if it is not there yet, the pictures put in
/// the layouts DLSS wants and back to `COMMON` after, whatever came of it. Where Ray Reconstruction is wanted and
/// everything it is handed is there ([`rr_ready`]), its guide decode and mask combine are dispatched first and it
/// evaluates in place of Super Resolution; any failure of that attempt (said once, latched where permanent) leaves
/// Super Resolution to evaluate this dispatch exactly as it would have. NGX's calls are not thread-safe and go
/// under its lock.
pub(crate) fn run(list: &ID3D12GraphicsCommandList7, input: &Inputs) -> Result<(), String> {
    let ngx = ngx::loaded().ok_or("DLSS: NGX is not loaded")?;
    let _held = ngx::lock();
    let route = rr_raw_route();
    // The decoded textures, allocated before any turn of this dispatch, so
    // a failure here leaves the Super Resolution path exactly as it was.
    let stuff = if rr_ready(ngx, input) { rr_stuff(input) } else { None };
    let guides = input.guides.as_ref().filter(|_| stuff.is_some());
    let mut changes = vec![srv_turn(input.color, true), srv_turn(input.depth, true), srv_turn(input.vectors, true)];
    // (Exposure is read by Super Resolution where its contract binds it and
    // by Ray Reconstruction where the title gave one; turned once if either.)
    if !input.exposure.is_null() && (input.bind_exposure || stuff.is_some()) {
        changes.push(srv_turn(input.exposure, true));
    }
    changes.push(uav_turn(input.output, true));
    let rr_turns = match (&stuff, guides) {
        (Some(stuff), Some(guides)) => rr_turns(input, guides, stuff, &changes),
        _ => Vec::new(),
    };
    turn(list, &changes);
    turn(list, &rr_turns);
    let mut second: Vec<Turn> = Vec::new();
    let mut evaluated_rr = false;
    let done = match (&stuff, guides) {
        (Some(stuff), Some(guides)) => match rr_dispatches(list, input, guides, stuff) {
            Ok(bound) => {
                // The decoded guides go from unordered access to shader
                // resource for the evaluation. What was not written stays in
                // unordered access and goes home by the turns' flipping below.
                second.extend(decoded(stuff, &bound).into_iter().map(turn_uav_to_srv));
                turn(list, &second);
                match evaluate_rr(list, ngx, input, route, guides, stuff, bound) {
                    Ok(()) => {
                        evaluated_rr = true;
                        Ok(())
                    }
                    Err(fail) => {
                        note_rr_fallback(fail.permanent(), fail.why());
                        evaluate_sr(list, ngx, input, route)
                    }
                }
            }
            Err(fail) => {
                note_rr_fallback(fail.permanent(), fail.why());
                evaluate_sr(list, ngx, input, route)
            }
        },
        _ => evaluate_sr(list, ngx, input, route),
    };
    // (Back in reverse order: a picture turned twice (common, unordered,
    // shader resource) comes home the way it went out.)
    let back: Vec<Turn> = second.iter().rev().chain(rr_turns.iter().rev()).chain(changes.iter().rev()).map(Turn::back).collect();
    turn(list, &back);
    // (The word the reflection programs read goes by whether this dispatch was Ray Reconstruction's.)
    super::rrhit::took(evaluated_rr);
    note(input, evaluated_rr);
    IN_A_ROW.store(if evaluated_rr && !input.reset { IN_A_ROW.load(Relaxed) + 1 } else { 0 }, Relaxed);
    if evaluated_rr {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!("DLSS Ray Reconstruction: evaluated with decoded guides, camera and masks (said once)");
        }
    }
    done
}

/// What an attempt needs beyond the common pictures; `None`, said once: it is not to be had.
fn rr_stuff(input: &Inputs) -> Option<RrStuff> {
    let device = super::card::get().map(|c| c.device.clone());
    let paths = super::paths::guides();
    let made = device
        .ok_or_else(|| RrFail::Transient("DLSS: there is no device yet".into()))
        .and_then(|device| {
            let decoded = super::rrdecode::outputs_for(&device, input.render, paths.is_some()).map_err(|e| {
                if e.permanent() {
                    RrFail::Permanent(e.why().into())
                } else {
                    RrFail::Transient(e.why().into())
                }
            })?;
            // (The mask is optional: a combiner that is not made, or an
            // output that cannot be made, leaves the bias parameter
            // null rather than Ray Reconstruction itself.)
            let mask = if (input.reactive.is_some() || input.transparency.is_some()) && super::rrmask::ready() {
                super::rrmask::output_for(&device, input.render).ok()
            } else {
                None
            };
            Ok(RrStuff { decoded, mask, paths })
        });
    made.inspect_err(|fail| note_rr_fallback(fail.permanent(), fail.why())).ok()
}

/// The turns of what the decode and the mask take and write, but for the pictures `changes` has already.
fn rr_turns(input: &Inputs, guides: &Guides, stuff: &RrStuff, changes: &[Turn]) -> Vec<Turn> {
    // (A picture already turned, or turned twice here, takes one barrier:
    // two barriers for one resource in a group are not a turn the card takes.)
    let mut turned: Vec<usize> = changes.iter().map(|c| c.resource as usize).collect();
    let mut rr_turns: Vec<Turn> = Vec::new();
    let mut srv_turn_once = |resource: *mut c_void, rr_turns: &mut Vec<Turn>| {
        if !turned.contains(&(resource as usize)) {
            turned.push(resource as usize);
            rr_turns.push(srv_turn(resource, true));
        }
    };
    for tex in &guides.targets {
        srv_turn_once(tex.viewed(false, 0).as_raw(), &mut rr_turns);
    }
    if let Some(extras) = &input.extras {
        for tex in extras.textures() {
            srv_turn_once(tex.viewed(false, 0).as_raw(), &mut rr_turns);
        }
    }
    if let Some(reactive) = &input.reactive {
        srv_turn_once(reactive.viewed(false, 0).as_raw(), &mut rr_turns);
    }
    if let Some(transparency) = &input.transparency {
        srv_turn_once(transparency.viewed(false, 0).as_raw(), &mut rr_turns);
    }
    for resource in [
        stuff.decoded.albedo.as_raw(),
        stuff.decoded.normal_roughness.as_raw(),
        stuff.decoded.specular.as_raw(),
        stuff.decoded.hit_distance.as_raw(),
        stuff.decoded.specular_mv.as_raw(),
        stuff.decoded.colour.as_raw(),
    ] {
        rr_turns.push(uav_turn(resource, true));
    }
    if let Some(quick) = &stuff.decoded.quick {
        rr_turns.push(uav_turn(quick.as_raw(), true));
    }
    if let Some(mask) = &stuff.mask {
        rr_turns.push(uav_turn(mask.resource.as_raw(), true));
    }
    rr_turns
}

/// What the evaluation reads of what the decode and the mask wrote: the
/// three guides and the sanitised colour always, the hit distance and
/// specular motion where the decode had them, and the mask where one was
/// combined.
fn decoded(stuff: &RrStuff, bound: &RrDone) -> Vec<*mut c_void> {
    let of = &stuff.decoded;
    let mut all = vec![of.albedo.as_raw(), of.normal_roughness.as_raw(), of.specular.as_raw(), of.colour.as_raw()];
    all.extend(bound.hit.then(|| of.hit_distance.as_raw()));
    all.extend(bound.spec_mv.then(|| of.specular_mv.as_raw()));
    all.extend(of.quick.as_ref().filter(|_| bound.quick).map(|q| q.as_raw()));
    all.extend(stuff.mask.as_ref().filter(|_| bound.mask).map(|m| m.resource.as_raw()));
    all
}

// ---- Beside the start of the next frame ------------------------------------------------------------------------------------------
//
// Once Ray Reconstruction goes on from picture to picture, a dispatch of it is two lists ([`super::overlap`]). The first is on the
// engine's queue as ever: it decodes the guides and combines the masks, from pictures the next frame draws anew, and copies what
// else of the engine's the evaluation reads. The second has the evaluation alone, and runs on a queue of its own while the engine's
// queue goes on.

/// So many pictures of Ray Reconstruction in a row, without a reset.
static IN_A_ROW: AtomicU32 = AtomicU32::new(0);
/// Before the evaluation goes beside the next frame there were as many.
const STEADY: u32 = 8;

/// One picture as DLSS was given it, for [`lately`].
#[derive(Clone, Copy)]
struct Given {
    jitter: [f32; 2],
    ms: f32,
    reset: bool,
    rr: bool,
}
/// As many as [`lately`] looks back on.
const LOOKS_BACK: usize = 64;
static GIVEN: Mutex<std::collections::VecDeque<Given>> = Mutex::new(std::collections::VecDeque::new());

fn note(input: &Inputs, rr: bool) {
    let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
    if given.len() == LOOKS_BACK {
        given.pop_front();
    }
    given.push_back(Given { jitter: input.jitter, ms: input.frame_ms, reset: input.reset, rr });
}

/// What the last pictures were made from, in one line: a picture that stands still gets its detail only from many shifts of less than a pixel, one after
/// the other, and from a history nobody throws away.
pub(crate) fn lately() -> String {
    said(&GIVEN.lock().unwrap_or_else(PoisonError::into_inner).iter().copied().collect::<Vec<_>>())
}

fn said(given: &[Given]) -> String {
    let mut shifts: Vec<[u32; 2]> = given.iter().map(|g| g.jitter.map(f32::to_bits)).collect();
    shifts.sort_unstable();
    shifts.dedup();
    let of = |of: fn(&Given) -> bool| given.iter().filter(|g| of(g)).count();
    let last: Vec<String> = given.iter().rev().take(4).map(|g| format!("{:.3} {:.3}", g.jitter[0], g.jitter[1])).collect();
    let ms = given.iter().map(|g| g.ms);
    format!(
        "the last {} pictures: {} different shifts (newest first {}), {} resets, {} by Ray Reconstruction, {:.1} to {:.1} ms each",
        given.len(),
        shifts.len(),
        last.join(", "),
        of(|g| g.reset),
        of(|g| g.rr),
        ms.clone().fold(f32::INFINITY, f32::min),
        ms.fold(0.0, f32::max),
    )
}

/// What [`decodes`] leaves for [`evaluates`].
pub(super) struct Halfway(RrStuff, RrDone);

/// Whether this dispatch is one like those before it: Ray Reconstruction's, with a feature that is there and has evaluated.
pub(super) fn goes_on(input: &Inputs) -> bool {
    IN_A_ROW.load(Relaxed) >= STEADY
        && !input.reset
        && ngx::loaded().is_some_and(|ngx| rr_ready(ngx, input))
        && rr_made(&features(), input).is_some_and(|f| f.evaluated)
}

/// The feature Ray Reconstruction has for these sizes.
fn rr_made<'a>(made: &'a [Feature], input: &Inputs) -> Option<&'a Feature> {
    let (wanted_render, flags, quality) = rr_kind(input);
    made.iter().find(|f| f.rr && f.wanted_render == wanted_render && f.upscale == input.upscale && f.flags == flags && f.quality == quality)
}

/// The first list: all that goes by pictures the next frame draws anew. Everything is at home before and after.
pub(super) fn decodes(list: &ID3D12GraphicsCommandList7, input: &Inputs) -> Result<Halfway, String> {
    let Some((stuff, guides)) = rr_stuff(input).zip(input.guides.as_ref()) else { return Err("Ray Reconstruction has no room for its guides".into()) };
    let mut turns = vec![srv_turn(input.color, true), srv_turn(input.depth, true), srv_turn(input.vectors, true)];
    turns.extend(rr_turns(input, guides, &stuff, &turns));
    turn(list, &turns);
    let bound = rr_dispatches(list, input, guides, &stuff);
    turn(list, &turns.iter().rev().map(Turn::back).collect::<Vec<_>>());
    match bound {
        Ok(bound) => Ok(Halfway(stuff, bound)),
        Err(fail) => {
            note_rr_fallback(fail.permanent(), fail.why());
            Err(fail.why().into())
        }
    }
}

/// The second: the evaluation, on `list`, which only computes. `input` names the copies where there are some. On an error the
/// output is not Ray Reconstruction's, and nothing else is to be had for this picture.
pub(super) fn evaluates(list: &ID3D12GraphicsCommandList7, input: &Inputs, Halfway(stuff, bound): Halfway) -> Result<(), String> {
    let ngx = ngx::loaded().ok_or("DLSS: NGX is not loaded")?;
    let _held = ngx::lock();
    let guides = input.guides.as_ref().ok_or("Ray Reconstruction has no guides")?;
    let mut turns = vec![srv_turn(input.depth, true), srv_turn(input.vectors, true), uav_turn(input.output, true)];
    turns.extend((!input.exposure.is_null()).then(|| srv_turn(input.exposure, true)));
    turns.extend(decoded(&stuff, &bound).into_iter().map(|resource| srv_turn(resource, true)));
    turn(list, &turns);
    let done = evaluate_rr(list, ngx, input, rr_raw_route(), guides, &stuff, bound);
    turn(list, &turns.iter().rev().map(Turn::back).collect::<Vec<_>>());
    super::rrhit::took(done.is_ok());
    note(input, done.is_ok());
    IN_A_ROW.store(if done.is_ok() { IN_A_ROW.load(Relaxed) + 1 } else { 0 }, Relaxed);
    done.map_err(|fail| {
        note_rr_fallback(fail.permanent(), fail.why());
        fail.why().into()
    })
}

/// One picture's turn from unordered access to shader resource, for
/// [`run`]'s second step.
fn turn_uav_to_srv(resource: *mut c_void) -> Turn {
    Turn {
        resource,
        from: D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
        to: D3D12_BARRIER_LAYOUT_SHADER_RESOURCE,
        before: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        after: D3D12_BARRIER_ACCESS_SHADER_RESOURCE,
        sync_before: D3D12_BARRIER_SYNC_ALL_SHADING,
        sync_after: D3D12_BARRIER_SYNC_ALL_SHADING,
    }
}

/// Records the guide decode and, where bound, the mask combine on `list`
/// (its inputs in shader resource and its outputs in unordered access by
/// [`run`]'s first turns). `Ok(RrDone)`: what was written and is to be
/// bound at the evaluation. A mask that cannot be recorded (said once)
/// leaves the parameter null; a decode that cannot is an [`RrFail`].
fn rr_dispatches(
    list: &ID3D12GraphicsCommandList7,
    input: &Inputs,
    guides: &Guides,
    stuff: &RrStuff,
) -> Result<RrDone, RrFail> {
    let Some(card) = super::card::get() else {
        return Err(RrFail::Transient("DLSS Ray Reconstruction: there is no device yet".into()));
    };
    let device = &card.device;
    let guide_input = |i: usize| {
        let tex = &guides.targets[i];
        super::rrdecode::Input {
            resource: tex.viewed(false, 0),
            format: super::rrdecode::view_format(tex.format, i == 0 && guides.albedo_srgb, &tex.casts),
        }
    };
    let depth = match (&input.depth_tex, input.depth_format) {
        (Some(tex), format) if format != 0 => Some((tex.viewed(false, 0), format)),
        _ => None,
    };
    let camera = input.camera.as_ref().expect("checked by rr_ready");
    // (What a fresh frame left of its reflections, as the decode views it; nothing where there is none.)
    fn read_input<'a>(r: &'a super::rrhit::Read) -> super::rrdecode::Input<'a> {
        super::rrdecode::Input { resource: r.tex.viewed(false, 0), format: r.format }
    }
    let extra = match &input.extras {
        Some(found) => super::rrdecode::Extra {
            hit: found.hit.as_ref().map(read_input),
            hit_size: found.hit_size,
            mirror: found.mirror,
            vectors: found.vectors.as_ref().map(read_input),
            water: found.water.as_ref().map(|(a, b, c)| (read_input(a), read_input(b), read_input(c))),
            water_rays: found.water_rays.as_ref().map(read_input),
            glass: found.glass.as_ref().map(|(a, b)| (read_input(a), read_input(b))),
            glass_rays: found.glass_rays.as_ref().map(read_input),
            bias: found.bias,
        },
        None => super::rrdecode::Extra { hit: None, hit_size: [0; 2], mirror: false, vectors: None, water: None, water_rays: None, glass: None, glass_rays: None, bias: 0.0 },
    };
    let hit_bound = extra.hit.is_some() || stuff.paths.is_some();
    let colour_tex = input.color_tex.as_ref().expect("hooks resolves the dispatch's colour");
    let colour_format = colour_tex.view(None, false).map(|(words, _)| words[0]).filter(|&f| f != 0).unwrap_or(colour_tex.format);
    let colour = super::rrdecode::Input { resource: colour_tex.viewed(false, 0), format: colour_format };
    // (The specular motion vectors, where this frame's motion is at the drawn size and there is a
    // frame before this one: [`super::rrhit::spec_mv_words`] keeps this dispatch's camera either way.)
    let spec_mv = super::rrhit::spec_mv_words(
        camera,
        input.reset,
        input.flags & FFX_DISPLAY_RESOLUTION_MV == 0,
        extra.vectors.is_some(),
        input.planes,
        input.mv_scale,
    );
    super::rrdecode::record(
        list,
        device,
        [guide_input(0), guide_input(1), guide_input(2)],
        &stuff.decoded,
        depth,
        extra,
        colour,
        spec_mv,
        input.planes,
        input.flags & FFX_DEPTH_INVERTED != 0,
        camera,
        stuff.paths.as_ref(),
    )
    .map_err(|e| {
        if e.permanent() {
            RrFail::Permanent(e.why().into())
        } else {
            RrFail::Transient(e.why().into())
        }
    })?;
    let mask_bound = match &stuff.mask {
        Some(mask) => {
            let reactive = input.reactive.as_ref().map(|t| super::rrmask::Input { resource: t.viewed(false, 0), format: t.format });
            let transparency =
                input.transparency.as_ref().map(|t| super::rrmask::Input { resource: t.viewed(false, 0), format: t.format });
            match super::rrmask::record(
                list,
                device,
                reactive,
                transparency,
                // (Path traced light is as noisy where it is bright as elsewhere: not past the denoiser for that.)
                input.color_tex.as_ref().filter(|_| stuff.paths.is_none()).map(|t| super::rrmask::Input { resource: t.viewed(false, 0), format: t.format }),
                &mask.resource,
                input.render,
            ) {
                Ok(()) => true,
                Err(fail) => {
                    static SAID: AtomicBool = AtomicBool::new(false);
                    if !SAID.swap(true, Relaxed) {
                        tracing::info!(why = fail.why(), "DLSS Ray Reconstruction: the mask combiner could not be recorded; the bias mask is left unbound for this run");
                    }
                    false
                }
            }
        }
        None => false,
    };
    Ok(RrDone { mask: mask_bound, hit: hit_bound, spec_mv: spec_mv.is_some(), quick: stuff.paths.is_some() })
}

/// The index in `made` of the feature for these sizes and kind, made on
/// `list` if it is not there yet. A Ray Reconstruction feature must match
/// the wanted render size exactly, as the old renderer holds it; both
/// kinds are keyed by that size here, the match being equality.
fn feature_at(
    made: &mut Vec<Feature>,
    list: &ID3D12GraphicsCommandList7,
    ngx: &ngx::Ngx,
    wanted_render: [u32; 2],
    upscale: [u32; 2],
    flags: i32,
    quality: i32,
    rr: bool,
    route: RrRawRoute,
) -> Result<usize, String> {
    if let Some(at) = made
        .iter()
        .position(|f| f.rr == rr && f.wanted_render == wanted_render && f.upscale == upscale && f.flags == flags && f.quality == quality)
    {
        return Ok(at);
    }
    let (handle, params) = create(
        list,
        ngx,
        wanted_render,
        upscale,
        flags,
        quality,
        if rr { ngx::FEATURE_RAY_RECONSTRUCTION } else { ngx::FEATURE_SUPER_SAMPLING },
        rr,
        route,
    )?;
    made.push(Feature {
        wanted_render,
        upscale,
        flags,
        quality,
        rr,
        handle,
        params,
        evaluated: false,
        camera: Box::new([[[0.0; 4]; 4]; 2]),
    });
    Ok(made.len() - 1)
}

/// The parameters every evaluation of either feature takes of this dispatch. `colour` is the dispatch's
/// own colour for Super Resolution, the decode's sanitised colour for Ray Reconstruction.
fn bind_common(map: &Map, input: &Inputs, colour: *mut c_void, exposure: *mut c_void, reset: bool) {
    map.set_resource(c"Color", colour);
    map.set_resource(c"Output", input.output);
    map.set_resource(c"Depth", input.depth);
    map.set_resource(c"MotionVectors", input.vectors);
    map.set_resource(c"ExposureTexture", exposure);
    map.set_f32(c"Jitter.Offset.X", input.jitter[0]);
    map.set_f32(c"Jitter.Offset.Y", input.jitter[1]);
    map.set_f32(c"MV.Scale.X", input.mv_scale[0]);
    map.set_f32(c"MV.Scale.Y", input.mv_scale[1]);
    map.set_i32(c"Reset", i32::from(reset));
    map.set_f32(c"Sharpness", 0.0);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Width", input.render[0]);
    map.set_u32(c"DLSS.Render.Subrect.Dimensions.Height", input.render[1]);
    map.set_f32(c"DLSS.Pre.Exposure", input.pre_exposure);
    map.set_f32(c"DLSS.Exposure.Scale", 1.0);
    map.set_f32(c"FrameTimeDeltaInMsec", input.frame_ms);
}

/// Makes the Super Resolution feature for `input` on `list` if it is not
/// there yet, sets every parameter of this dispatch, and evaluates it.
fn evaluate_sr(list: &ID3D12GraphicsCommandList7, ngx: &ngx::Ngx, input: &Inputs, route: RrRawRoute) -> Result<(), String> {
    let quality = sr_quality(input.render, input.upscale);
    let flags = create_flags(input);
    let wanted_render = [input.max_render[0].max(input.render[0]), input.max_render[1].max(input.render[1])];
    let raw = list.as_raw();
    let mut made = features();
    let at = feature_at(&mut made, list, ngx, wanted_render, input.upscale, flags, quality, false, route)?;
    let feature = &mut made[at];
    let reset = input.reset || !feature.evaluated;
    let map = Map { params: feature.params as *mut ngx::Params, layout: ngx.layout };
    bind_common(&map, input, input.color, if input.bind_exposure { input.exposure } else { std::ptr::null_mut() }, reset);
    map.set_resource(c"DLSS.Input.Bias.Current.Color.Mask", std::ptr::null_mut());
    // SAFETY: an open list of ours, a live feature and its map, under NGX's lock.
    let result = unsafe { (ngx.evaluate)(raw, feature.handle as *const c_void, map.params, std::ptr::null()) };
    if !ngx::succeeded(result) {
        return Err(format!("DLSS: evaluating failed ({})", ngx::result_text(result)));
    }
    feature.evaluated = true;
    Ok(())
}

/// What Ray Reconstruction's feature for this dispatch is made with: the size, the flags and the quality.
fn rr_kind(input: &Inputs) -> ([u32; 2], i32, i32) {
    // (Ray Reconstruction never exposes by itself: no auto-exposure flag.)
    let flags = create_flags(input) & !DLSS_AUTO_EXPOSURE;
    ([input.max_render[0].max(input.render[0]), input.max_render[1].max(input.render[1])], flags, sr_quality(input.render, input.upscale))
}

/// Evaluates Ray Reconstruction on `list` (its decode and mask already
/// dispatched by [`rr_dispatches`], its pictures in shader resource by
/// [`run`]'s turns): the feature for these sizes made if it is not there
/// yet, every parameter of this dispatch set — the decoded guides, the
/// camera, the mask where one was combined, the hit distance and specular
/// motion vectors where the decode had them, and the sanitised colour —
/// and evaluated. The exposure contract is the old renderer's for Ray
/// Reconstruction: bound where the title gave one, never auto-exposure by
/// itself ([`resolve_exposure`]'s `rr` arm, here inline: the feature's
/// flags carry no auto-exposure). `DLSSD.SpecularHitDistance` and
/// `GBuffer.SpecularMvec` are null where a fresh frame left no snapshot
/// or no frame before this one (see the module's). Where Beer RR's raw
/// route is on, the title has traced its reflections at the size that is
/// drawn (`engine::reflections`, asked for at the dispatch), so they stand
/// in the sanitised colour; the route is said once and evaluation proceeds
/// on the decoded guides over it.
fn evaluate_rr(
    list: &ID3D12GraphicsCommandList7,
    ngx: &ngx::Ngx,
    input: &Inputs,
    route: RrRawRoute,
    _guides: &Guides,
    stuff: &RrStuff,
    bound: RrDone,
) -> Result<(), RrFail> {
    if route.raw_reflections {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(
                beer_rr = route.beer_rr,
                "DLSS Ray Reconstruction: Beer RR raw reflections on: the title traces its reflections at the size that is drawn \
                 (every ray unless reflection_rays = game); evaluating on the decoded guides over the sanitised colour"
            );
        }
    }
    let (wanted_render, flags, quality) = rr_kind(input);
    let raw = list.as_raw();
    let mut made = features();
    let at = feature_at(&mut made, list, ngx, wanted_render, input.upscale, flags, quality, true, route)
        .map_err(|why| RrFail::Permanent(why))?;
    let feature = &mut made[at];
    let camera = input.camera.as_ref().expect("checked by rr_ready");
    *feature.camera = *camera;
    let reset = input.reset || !feature.evaluated;
    let map = Map { params: feature.params as *mut ngx::Params, layout: ngx.layout };
    bind_common(&map, input, stuff.decoded.colour.as_raw(), input.exposure, reset);
    let mask_ptr = if bound.mask {
        stuff.mask.as_ref().map_or(std::ptr::null_mut(), |m| m.resource.as_raw())
    } else {
        std::ptr::null_mut()
    };
    map.set_resource(c"DLSS.Input.Bias.Current.Color.Mask", mask_ptr);
    // (Null here as in LarpSandwich Native's evaluation: no skin guide. The combined bias mask above is
    // the mask Ray Reconstruction is given, and a responsivity one only with path traced light.)
    map.set_resource(c"DLSSD.ScreenSpaceSubsurfaceScatteringGuide", std::ptr::null_mut());
    let quick = stuff.decoded.quick.as_ref().filter(|_| bound.quick);
    map.set_resource(c"DLSSD.ResponsivityMask", quick.map_or(std::ptr::null_mut(), |q| q.as_raw()));
    map.set_resource(c"DLSS.Input.DiffuseAlbedo", stuff.decoded.albedo.as_raw());
    map.set_resource(c"DLSS.Input.SpecularAlbedo", stuff.decoded.specular.as_raw());
    map.set_resource(c"GBuffer.Normals", stuff.decoded.normal_roughness.as_raw());
    map.set_resource(
        c"DLSSD.SpecularHitDistance",
        if bound.hit { stuff.decoded.hit_distance.as_raw() } else { std::ptr::null_mut() },
    );
    map.set_resource(
        c"GBuffer.SpecularMvec",
        if bound.spec_mv { stuff.decoded.specular_mv.as_raw() } else { std::ptr::null_mut() },
    );
    // SAFETY: the feature's camera box lives in `made`, held for this call;
    // NGX reads the matrices at the evaluation under its lock.
    map.set_pointer(c"WorldToViewMatrix", feature.camera[0].as_ptr().cast());
    map.set_pointer(c"ViewToClipMatrix", feature.camera[1].as_ptr().cast());
    // SAFETY: an open list of ours, a live feature and its map, under NGX's lock.
    let result = unsafe { (ngx.evaluate)(raw, feature.handle as *const c_void, map.params, std::ptr::null()) };
    if !ngx::succeeded(result) {
        return Err(RrFail::Permanent(format!(
            "DLSS Ray Reconstruction: evaluating failed ({})",
            ngx::result_text(result)
        )));
    }
    feature.evaluated = true;
    Ok(())
}

/// Makes one feature (`feature`: Super Resolution or Ray Reconstruction, `rr` saying which parameters it takes) on
/// `list` for a render size up to `wanted_render` and an output of `upscale`. Returns its handle and the parameter
/// map made for it, which the caller keeps with the feature.
///
/// Ray Reconstruction's creation parameters are exactly the old renderer's (`DLSS.Denoise.Mode`,
/// `DLSS.Roughness.Mode`, `DLSS.Use.HW.Depth` and the preset hints — `larp-gpu` `dlss.rs` at its Ray Reconstruction
/// branch): it sets no further NGX parameter for raw reflections, the RR/RT blend or RT ultra, which there are
/// trace/shader-level (the blend is only logged at creation; the raw trace is `engine::reflections`). So `route`
/// adds no parameter here either; it is logged with the feature.
fn create(
    list: &ID3D12GraphicsCommandList7,
    ngx: &ngx::Ngx,
    wanted_render: [u32; 2],
    upscale: [u32; 2],
    flags: i32,
    quality: i32,
    feature: i32,
    rr: bool,
    route: RrRawRoute,
) -> Result<(usize, usize), String> {
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !ngx::succeeded(result) || params.is_null() {
        return Err(format!("DLSS: allocating a parameter map failed ({})", ngx::result_text(result)));
    }
    let map = Map { params, layout: ngx.layout };
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", wanted_render[0]);
    map.set_u32(c"Height", wanted_render[1]);
    map.set_u32(c"OutWidth", upscale[0]);
    map.set_u32(c"OutHeight", upscale[1]);
    map.set_i32(c"PerfQualityValue", quality);
    map.set_i32(c"DLSS.Feature.Create.Flags", flags);
    map.set_i32(c"DLSS.Enable.Output.Subrects", 0);
    map.set_i32(c"FreeMemOnReleaseFeature", 1);
    if rr {
        map.set_i32(c"DLSS.Denoise.Mode", 1);
        map.set_u32(c"DLSS.Roughness.Mode", 1);
        map.set_u32(c"DLSS.Use.HW.Depth", 1);
        let preset = denoiser_preset(std::env::var("LARP_DLSS_RR_PRESET").ok().as_deref(), super::card::nvidia_driver());
        for (hint, preset) in rr_preset_hints(preset) {
            map.set_u32(hint, preset);
        }
    } else {
        for (hint, preset) in [
            (c"DLSS.Hint.Render.Preset.DLAA", PRESET_K),
            (c"DLSS.Hint.Render.Preset.UltraQuality", PRESET_K),
            (c"DLSS.Hint.Render.Preset.Quality", PRESET_K),
            (c"DLSS.Hint.Render.Preset.Balanced", PRESET_K),
            (c"DLSS.Hint.Render.Preset.Performance", PRESET_M),
            (c"DLSS.Hint.Render.Preset.UltraPerformance", PRESET_L),
        ] {
            map.set_u32(hint, preset);
        }
    }
    let mut handle = std::ptr::null_mut();
    let raw = list.as_raw();
    // SAFETY: an open list of ours, a map of the core's and its out pointer.
    let result = unsafe { (ngx.create)(raw, feature, params, &mut handle) };
    if !ngx::succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        return Err(format!("DLSS: making the feature failed ({})", ngx::result_text(result)));
    }
    if rr {
        tracing::info!(
            beer_rr = route.beer_rr,
            rr_raw = route.raw_reflections,
            rr_rt_blend = route.rt_blend,
            rt_ultra = route.rt_ultra,
            "DLSS Ray Reconstruction: Beer RR route carried at creation; raw reflections, the blend and RT ultra are \
             trace/shader-level in the old renderer (raw reflections: traced at the drawn size, see this module's doc)"
        );
    }
    tracing::info!(
        render = format_args!("{}x{}", wanted_render[0], wanted_render[1]),
        output = format_args!("{}x{}", upscale[0], upscale[1]),
        perf_quality = quality,
        flags = format_args!("{flags:#x}"),
        ray_reconstruction = rr,
        "DLSS: feature made"
    );
    Ok((handle as usize, params as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_pictures_are_told_in_one_line() {
        let of = |x: f32, reset, rr| Given { jitter: [x, -0.25], ms: 30.0 + x, reset, rr };
        let line = said(&[of(0.0, true, false), of(0.5, false, true), of(0.0, false, true)]);
        assert!(line.starts_with("the last 3 pictures: 2 different shifts (newest first 0.000 -0.250, 0.500 -0.250, 0.000 -0.250), 1 resets, 2 by Ray"), "{line}");
        assert!(line.ends_with("30.0 to 30.5 ms each"), "{line}");
    }

    #[test]
    fn quality_follows_the_ratio_and_dlaa_is_only_native() {
        assert_eq!(sr_quality([2560, 1440], [2560, 1440]), DLAA);
        assert_eq!(sr_quality([1706, 960], [2560, 1440]), MAX_QUALITY);
        assert_eq!(sr_quality([1280, 720], [2560, 1440]), 0);
        assert_eq!(sr_quality([853, 480], [2560, 1440]), 3);
        // A smaller subrect of a native frame is scaled, never DLAA (which would leave a black band).
        assert_eq!(sr_quality([2500, 1400], [2560, 1440]), MAX_QUALITY);
    }

    #[test]
    fn phases_and_halton_are_the_ones_the_title_renders_with() {
        assert_eq!(jitter_phase_count(1706, 2560), 19);
        assert_eq!(jitter_phase_count(2560, 2560), 16);
        assert!((halton(1, 2) - 0.5).abs() < 1e-6);
        assert!((halton(2, 2) - 0.25).abs() < 1e-6);
        assert!((halton(3, 2) - 0.75).abs() < 1e-6);
        assert!((halton(1, 3) - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn a_modes_size_is_on_the_grid_and_within_the_lighting_limit() {
        // (The old renderer's: native is exact, and past 4096 a side the scale is held to the most tiles the lighting lists.)
        assert_eq!(scaled_size(2560, 1440, 1.0), (2560, 1440));
        assert_eq!(scaled_size(2560, 1440, 2.0 / 3.0), (1712, 960));
        assert_eq!(scaled_size(3840, 2160, 0.77), (2960, 1664));
        assert_eq!(scaled_size(5120, 1440, lit_scale(5120, 1440, 1.0)), (4096, 1152));
        for (w, h) in [(5120, 2160), (7680, 2160)] {
            for scale in [1.0, 0.77, 0.58, 1.0 / 3.0] {
                let (rw, rh) = scaled_size(w, h, lit_scale(w, h, scale));
                assert_eq!((rw % GRID, rh % GRID), (0, 0), "{w}x{h} at {scale}: {rw}x{rh}");
                assert!([(rw - 1) / GRID, (rh - 1) / GRID].iter().all(|&t| t < MAX_TILES), "{w}x{h} at {scale}: {rw}x{rh}");
            }
        }
    }

    #[test]
    fn exposure_follows_the_contract() {
        assert!(sr_auto_exposure(3));
        assert!(!sr_auto_exposure(MAX_QUALITY));
    }

    #[test]
    fn the_gbuffer_is_recognised_by_its_formats() {
        let mut f = [29, 28, 28, 28, 34, 28, 0, 0, 45];
        assert!(is_gbuffer(&f));
        f[0] = 28;
        assert!(is_gbuffer(&f));
        // Without depth, a seventh target, RG16F last, the decals' six RGBA8, the lit scene's targets: not it.
        assert!(!is_gbuffer(&[29, 28, 28, 28, 34, 28, 0, 0, 0]));
        assert!(!is_gbuffer(&[29, 28, 28, 28, 34, 28, 28, 0, 45]));
        assert!(!is_gbuffer(&[28, 28, 28, 28, 28, 34, 0, 0, 45]));
        assert!(!is_gbuffer(&[29, 28, 28, 28, 28, 28, 0, 0, 45]));
        assert!(!is_gbuffer(&[10, 42, 0, 0, 0, 0, 0, 0, 45]));
    }

    #[test]
    fn a_gbuffer_guides_while_fresh_and_large_enough() {
        assert!(usable(100, 100, [1707, 960], [1707, 960]).is_ok());
        assert!(usable(100, 100 + FRESH_FRAMES, [2560, 1440], [1707, 960]).is_ok());
        assert!(usable(100, 101 + FRESH_FRAMES, [2560, 1440], [1707, 960]).is_err());
        assert!(usable(100, 100, [1280, 720], [1707, 960]).is_err());
        assert!(guides_cover([[2560, 1440]; 3], [2560, 1440]));
        assert!(!guides_cover([[2560, 1440], [2559, 1440], [2560, 1440]], [2560, 1440]));
        assert!(!guides_cover([[2560, 1440], [2560, 1440], [2560, 1439]], [2560, 1440]));
    }

    #[test]
    fn a_pass_pairs_only_by_the_dispatchs_vectors_and_depth() {
        assert!(pairs((0x40, 0x80), (0x40, 0x80)));
        assert!(!pairs((0x40, 0x81), (0x40, 0x80)));
        assert!(!pairs((0x41, 0x80), (0x40, 0x80)));
        assert!(!pairs((0x41, 0x81), (0x40, 0x80)));
        assert!(!pairs((0, 0x80), (0, 0x80)));
    }

    #[test]
    fn an_own_pass_beats_a_newer_or_larger_pass_that_is_not_own() {
        let render = [1707, 960];
        let at = |frame, size, own| Sighting { frame, size, own };
        assert_eq!(pick(&[at(100, [2560, 1440], false), at(100, [1707, 960], true)], 100, render), Ok(1));
        assert_eq!(pick(&[at(100, [3840, 2160], false), at(100, [2560, 1440], true)], 100, render), Ok(1));
        assert_eq!(pick(&[at(99, [2560, 1440], true), at(100, [2560, 1440], false)], 100, render), Ok(0));
        assert_eq!(pick(&[at(100, [2560, 1440], false), at(99, [1707, 960], true), at(100, [512, 512], false)], 100, render), Ok(1));
    }

    #[test]
    fn without_any_own_pass_the_freshest_largest_fitting_pass_is_taken() {
        let render = [1707, 960];
        let at = |frame, size, own| Sighting { frame, size, own };
        let probe = at(100, [512, 512], false);
        let mirror = at(100, [1707, 960], false);
        let resolve = at(100, [2560, 1440], false);
        let last = at(99, [3840, 2160], false);
        assert_eq!(pick(&[probe, mirror, resolve, last], 100, render), Ok(2));
        assert_eq!(pick(&[probe, last], 100, render), Ok(1));
        assert!(pick(&[probe], 100, render).is_err());
        assert!(pick(&[at(98, [2560, 1440], false)], 100, render).is_err());
        assert!(pick(&[resolve, at(98, [2560, 1440], true)], 100, render).is_err());
        assert!(pick(&[resolve, at(100, [1280, 720], true)], 100, render).is_err());
    }

    #[test]
    fn beer_rr_route_is_raw_on_blend_off_and_rt_ultra_on() {
        // (Beer RR effective: `crate::settings` composes dlss + RR + raw on, blend off, ultra on.)
        let beer = RrRawRoute::from_effective(true, true, false, true);
        assert!(beer.beer_rr && beer.raw_reflections && !beer.rt_blend && beer.rt_ultra);
        let plain = RrRawRoute::from_effective(false, false, true, false);
        assert!(!plain.beer_rr && !plain.raw_reflections && plain.rt_blend && !plain.rt_ultra);
        // (No NGX parameter beyond the old renderer's Ray Reconstruction set: the hints are the one model.)
        assert!(rr_preset_hints(6).iter().all(|&(_, preset)| preset == 6));
    }

    #[test]
    fn ray_reconstruction_takes_the_newest_model_the_driver_runs() {
        assert_eq!([(None, 621_47), (None, 580_00), (None, 576_80), (Some("d"), 621_47), (Some("0"), 621_47)].map(|(said, driver)| denoiser_preset(said, driver)), [6, 6, 5, 4, 0]);
        let hints = rr_preset_hints(denoiser_preset(None, 621_47));
        assert_eq!(hints.len(), 6);
        assert!(hints.iter().all(|&(_, preset)| preset == 6));
        assert_eq!(hints[0].0.to_str().unwrap(), "RayReconstruction.Hint.Render.Preset.DLAA");
        assert_eq!(hints[5].0.to_str().unwrap(), "RayReconstruction.Hint.Render.Preset.UltraPerformance");
    }

    #[test]
    fn a_viewport_camera_becomes_lh_world_to_view_and_projection() {
        // Right-handed camera at (1, 2, 3): right +X, up +Y, back +Z (forward -Z).
        let matrix = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [1.0, 2.0, 3.0, 1.0],
        ];
        let fov_deg = 60.0f32;
        let perspective = [0.15, 5000.0, fov_deg, 16.0 / 9.0];
        let fov = fov_deg.to_radians();
        let [view, clip] = camera_matrices(matrix, perspective, [0.15, 5000.0], fov, true).expect("this dispatch's camera");
        // Left-handed forward is -back: the third column negated, translation -at·axes.
        assert_eq!(view[2], [0.0, 0.0, -1.0, 0.0]);
        assert_eq!(view[3], [-1.0, -2.0, 3.0, 1.0]);
        // Inverted depth: near maps to 1, far to 0 (row vectors, w = +z forward).
        let depth = |z: f32| clip[2][2] + clip[3][2] / z;
        assert!((depth(0.15) - 1.0).abs() < 1e-5, "near: {}", depth(0.15));
        assert!(depth(5000.0).abs() < 1e-5, "far: {}", depth(5000.0));
        assert!((clip[0][0] - 1.0 / (fov * 0.5).tan() / (16.0 / 9.0)).abs() < 1e-6, "sx: {}", clip[0][0]);
        // Swapped planes (the title swaps them where depth is inverted) agree too.
        assert!(camera_matrices(matrix, [5000.0, 0.15, fov_deg, 16.0 / 9.0], [5000.0, 0.15], fov, true).is_some());
        // A record the dispatch does not name is not its camera.
        assert!(camera_matrices(matrix, perspective, [0.3, 5000.0], fov, true).is_none());
        assert!(camera_matrices(matrix, perspective, [0.15, 5000.0], fov.to_degrees().to_radians() * 1.1, true).is_none());
        // A scaled axis is no camera.
        let mut bent = matrix;
        bent[0][0] = 2.0;
        assert!(camera_matrices(bent, perspective, [0.15, 5000.0], fov, true).is_none());
        // And no projection where the numbers are none.
        assert!(perspective_lh(0.0, 5000.0, fov as f64, 16.0 / 9.0, false).is_none());
        assert!(perspective_lh(0.15, 0.1, fov as f64, 16.0 / 9.0, false).is_none());
    }
}
