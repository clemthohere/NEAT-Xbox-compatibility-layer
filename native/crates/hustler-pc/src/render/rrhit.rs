//! What Ray Reconstruction wants of the title's reflections beyond the G-buffer, noted at the recorder's
//! dispatches: how far the reflected rays went, the water and the glass drawn after the G-buffer, and the
//! word that leaves the title's own smoothing of its reflections out while Ray Reconstruction makes the
//! picture ([`word`]).
//!
//! The recorder looks at a dispatch of one of [`notes`]' programs through [`Given`] (its tables and its
//! constants, as bound for that dispatch) and [`noted`] keeps what it read, for the dispatch of the
//! upscaler to take ([`find`]). All of it is only looked at while [`super::dlss::watching`] (Ray
//! Reconstruction wanted, DLSS answering, not latched off), and only what a fresh frame left is taken.
//!
//! (From LarpSandwich Native's `render/upscaler/rays.rs`, which is from LarpSandwich's
//! `larp-gpu/src/{rrhit,rr_layers,rr_raw}.rs`: larp, VODKA, rickestrickster/larp, Fidelity and Foxhound's
//! beer, GPL-3.0-or-later. The G-buffer itself and the camera stay where this renderer already has them,
//! in [`super::dlss`].)
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::textures::Tex;

/// `CS_TemporalResolve2_Opaque_FrameStatistics`, and `CS_TemporalResolveOpaque_FrameStatistics` which
/// runs in its place at the highest quality (there the snapshot has the mirror image's depth instead of
/// the distance).
const RESOLVE: u64 = 0x71883e40620a567a;
const ULTRA_RESOLVE: u64 = 0x4031c6c05fa7ec48;
/// The water's ray passes, and `CS_TemporalResolveWater` and `CS_TemporalResolveAlpha` (glass) at the
/// highest quality.
const WATER_RAYS: [u64; 2] = [0x049459e0c78e0d50, 0x11276d0c8bbe180a];
const WATER_RESOLVE: u64 = 0x441c0b3940ddfa2d;
const GLASS_RESOLVE: u64 = 0x1069ceb574bc92ca;

/// The programs that read a word of ours: the number of it among the words the engine hands them, and
/// whether it counts where a reflection stands for several pixels too. There the resolves go on mixing
/// earlier frames in, which has the ripples of puddles in it.
pub(crate) const PROGRAMS: [(u64, u32, bool); 10] = [
    // CS_RayBudgeting_Cull_RayBinning, the rays each pixel is given.
    (0x03e3e26783a5799b, 7, false),
    (GLASS_RESOLVE, 7, false),
    (ULTRA_RESOLVE, 7, false),
    (WATER_RESOLVE, 7, false),
    // CS_SpatialFilter_Std.
    (0x63381c3250b287fa, 6, true),
    // CS_RayPrePass_Opaque_SSR.
    (0x7168dd781ca7efb9, 7, false),
    (RESOLVE, 6, false),
    // BilateralBlur.
    (0xdce085c07b9414b6, 6, true),
    // The rays' first pass without steps on the screen.
    (0xfd8393c7f4e0e3da, 7, false),
    // CS_SpatialFilter.
    (0xff6fdf23ce0b9048, 6, true),
];

/// By 31 a count or a weight that is shifted right by it is none.
const RAW: u32 = 31;

/// The last dispatch was Ray Reconstruction's ([`took`]).
static TAKES: AtomicBool = AtomicBool::new(false);
/// Each pixel's reflection is a ray's of its own, as the last resolve's snapshot said.
static OWN_RAYS: AtomicBool = AtomicBool::new(false);
/// The width that is drawn, for that.
static DRAWN: AtomicU32 = AtomicU32::new(0);

/// The word a program reads and its number, if it is one of [`PROGRAMS`]. (Always one for those: what
/// the engine left there is not meant for them, and the rules that read it
/// (`larp-shader`'s `by_hash/raw_reflections.rs`) compute what the title has it compute by 0.)
#[inline]
pub(crate) fn word(program: u64) -> Option<(u32, u32)> {
    let (_, number, always) = PROGRAMS[PROGRAMS.binary_search_by_key(&program, |p| p.0).ok()?];
    let raw = raw() && (always || OWN_RAYS.load(Relaxed));
    Some((number, if raw { RAW } else { 0 }))
}

/// Ray Reconstruction makes the picture: it did the last one, and still is to.
#[inline]
pub(crate) fn raw() -> bool {
    TAKES.load(Relaxed) && super::dlss::watching()
}

/// The last upscaling was Ray Reconstruction's.
#[inline]
pub(crate) fn taken() -> bool {
    TAKES.load(Relaxed)
}

/// The last upscaling was Ray Reconstruction's, or it was Super Resolution's.
pub(crate) fn took(it: bool) {
    TAKES.store(it, Relaxed);
}

/// Whether the reflections are traced at the size that is drawn, as the last resolve's snapshot said.
#[cfg(test)]
fn own_rays() -> bool {
    OWN_RAYS.load(Relaxed)
}

/// What is noted of a program: views of its tables, by the root parameter and the 32-byte record in it.
#[inline]
pub(crate) fn notes(program: u64) -> bool {
    matches!(program, RESOLVE | ULTRA_RESOLVE | WATER_RESOLVE | GLASS_RESOLVE) || WATER_RAYS.contains(&program)
}

/// How [`noted`] looks at what a program is given.
pub(crate) trait Given {
    fn texture(&mut self, table: u8, record: u32) -> Option<Arc<Tex>>;
    /// Words of the constants there, from a byte on.
    fn constants(&mut self, table: u8, record: u32, from: u32) -> Option<[f32; 2]>;
}

/// The frame's constants, in every program's first table: the size of the reflections first, and the
/// water's roughness besides its own.
const FRAME: (u8, u32) = (0, 129);
const WATER_BIAS: u32 = 0x264;

#[derive(Clone)]
struct Noted<T> {
    frame: u64,
    of: T,
}

struct Hit {
    tex: Weak<Tex>,
    size: [u32; 2],
    /// It has the depth of the mirror image, not the distance.
    mirror: bool,
}

struct Water {
    surface: Weak<Tex>,
    depth: Weak<Tex>,
    distance: Weak<Tex>,
    bias: f32,
}

struct Glass {
    layer: Weak<Tex>,
    distance: Weak<Tex>,
    rays: Option<Weak<Tex>>,
}

struct Notes {
    hit: Option<Noted<Hit>>,
    water: Option<Noted<Water>>,
    water_rays: Option<Noted<Weak<Tex>>>,
    glass: Option<Noted<Glass>>,
}

const NOTHING: Notes = Notes { hit: None, water: None, water_rays: None, glass: None };
static NOTES: Mutex<Notes> = Mutex::new(NOTHING);
/// How many frames a noted pass stays good for.
const FRESH: u64 = 2;

fn notes_of() -> std::sync::MutexGuard<'static, Notes> {
    NOTES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fresh<T>(note: &Noted<T>, now: u64) -> bool {
    note.frame.abs_diff(now) <= FRESH
}

fn size(t: &Tex) -> [u32; 2] {
    [t.title.width as u32, t.title.height]
}

/// One of the programs of [`notes`] is about to run: what it is given is noted for the upscaler.
pub(crate) fn noted(program: u64, given: &mut dyn Given, frame: u64) {
    let weak = |t: Arc<Tex>| Arc::downgrade(&t);
    match program {
        RESOLVE => {
            let Some(tex) = given.texture(1, 2) else { return };
            let whole = size(&tex);
            let said = given.constants(FRAME.0, FRAME.1, 0).unwrap_or_default().map(|v| if v.is_finite() { v.round() as u32 } else { 0 });
            if said.contains(&0) || said[0] > whole[0] || said[1] > whole[1] {
                return;
            }
            OWN_RAYS.store(4 * said[0] >= 3 * DRAWN.load(Relaxed).max(1), Relaxed);
            notes_of().hit = Some(Noted { frame, of: Hit { tex: weak(tex), size: said, mirror: false } });
        }
        ULTRA_RESOLVE => {
            OWN_RAYS.store(true, Relaxed);
            let Some(tex) = given.texture(1, 5) else { return };
            let of = Hit { size: size(&tex), tex: weak(tex), mirror: true };
            notes_of().hit = Some(Noted { frame, of });
        }
        WATER_RESOLVE => {
            let rays = given.texture(1, 5).map(|t| Noted { frame, of: weak(t) });
            notes_of().water_rays = rays;
        }
        GLASS_RESOLVE => {
            let (Some(layer), Some(distance)) = (given.texture(0, 117), given.texture(1, 2)) else { return };
            let of = Glass { layer: weak(layer), distance: weak(distance), rays: given.texture(1, 5).map(weak) };
            notes_of().glass = Some(Noted { frame, of });
        }
        _ => {
            let (Some(surface), Some(depth), Some(distance)) = (given.texture(1, 9), given.texture(1, 3), given.texture(1, 15)) else { return };
            let bias = given.constants(FRAME.0, FRAME.1, WATER_BIAS).map_or(0.0, |v| v[0]);
            let bias = if bias.is_finite() && bias.abs() <= 1.0 { bias } else { 0.0 };
            notes_of().water = Some(Noted { frame, of: Water { surface: weak(surface), depth: weak(depth), distance: weak(distance), bias } });
        }
    }
}

// ---- What a fresh frame left, for the guide decode -------------------------------------------------------------------------------------

/// How a texture is read: the format of the view, if there is one for what is expected in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reads {
    Bytes { srgb: bool },
    Depth,
    Floats,
    Pair,
    Word,
    Words,
}

/// The format a texture of `format` (with the casts it may be shown in besides) is read in, where it can
/// be read as its kind wants: the view the old code asks for, where the card can show it of this texture.
fn view_format(format: u32, casts: &[u32], reads: Reads) -> Option<u32> {
    let want = match (reads, format) {
        (Reads::Bytes { srgb: true }, 27 | 29) => 29,
        (Reads::Bytes { .. }, 27..=29) => 28,
        (Reads::Depth, 19 | 20) => 21,
        (Reads::Depth, 39..=41) => 41,
        (Reads::Depth, 44 | 45) => 46,
        (Reads::Depth, 53 | 55 | 56) => 56,
        (Reads::Floats, 1 | 2) => 2,
        (Reads::Floats, 9 | 10) => 10,
        (Reads::Floats, 26) => 26,
        (Reads::Floats | Reads::Pair, 15 | 16) => 16,
        (Reads::Floats | Reads::Pair, 33 | 34) => 34,
        (Reads::Floats, 39 | 41) => 41,
        (Reads::Floats, 53 | 54) => 54,
        (Reads::Word, 39 | 42) => 42,
        (Reads::Words, 15 | 17) => 17,
        _ => return None,
    };
    (format == want || casts.contains(&want)).then_some(want)
}

/// A texture, and the format it is read in.
#[derive(Clone)]
pub(crate) struct Read {
    pub(crate) tex: Arc<Tex>,
    pub(crate) format: u32,
}

impl Read {
    fn of(tex: &Weak<Tex>, reads: Reads) -> Option<Read> {
        let tex = tex.upgrade()?;
        // (Depth is read with the view this renderer gives a depth texture for shaders, as the
        // dispatch's own depth is in `super::hooks`.)
        let format = if reads == Reads::Depth {
            if !tex.depth() {
                return None;
            }
            tex.view(None, false).map(|(words, _)| words[0]).filter(|&f| f != 0)?
        } else {
            view_format(tex.format, &tex.casts, reads)?
        };
        Some(Read { tex, format })
    }

    fn covers(&self, render: [u32; 2]) -> bool {
        let s = size(&self.tex);
        s[0] >= render[0] && s[1] >= render[1]
    }

    fn within(&self, render: [u32; 2]) -> bool {
        let s = size(&self.tex);
        s[0] <= render[0] && s[1] <= render[1]
    }
}

/// What a fresh frame left for the guide decode, at the places it reads them: the reflections' hit
/// distance (as a snapshot, or a mirror image's depth), the motion vectors, the water and the glass
/// with their rays' distances and words, and the water's roughness bias. Anything absent is simply not
/// bound there; Ray Reconstruction goes on without it, as it does without a hit distance.
pub(crate) struct Found {
    pub(crate) hit: Option<Read>,
    pub(crate) hit_size: [u32; 2],
    /// The snapshot holds a mirror image's depth, not the distance.
    pub(crate) mirror: bool,
    pub(crate) vectors: Option<Read>,
    pub(crate) water: Option<(Read, Read, Read)>,
    pub(crate) water_rays: Option<Read>,
    pub(crate) glass: Option<(Read, Read)>,
    pub(crate) glass_rays: Option<Read>,
    pub(crate) bias: f32,
}

impl Found {
    /// The textures to be made readable for the decode, besides the upscaler's own.
    pub(crate) fn textures(&self) -> Vec<Arc<Tex>> {
        let mut all: Vec<Arc<Tex>> = Vec::new();
        for r in [&self.hit, &self.vectors, &self.water_rays, &self.glass_rays] {
            if let Some(r) = r {
                all.push(r.tex.clone());
            }
        }
        if let Some((a, b, c)) = &self.water {
            all.extend([a.tex.clone(), b.tex.clone(), c.tex.clone()]);
        }
        if let Some((a, b)) = &self.glass {
            all.extend([a.tex.clone(), b.tex.clone()]);
        }
        all
    }
}

/// What there is of a frame's reflections for a picture of `render` whose motion vectors are `motion`:
/// the fresh notes, each whole or not at all, as [`super::rrdecode`] takes them. Never a reason to
/// fall back: a missing piece is left unbound there.
pub(crate) fn find(render: [u32; 2], motion: &Arc<Tex>, now: u64) -> Found {
    DRAWN.store(render[0], Relaxed);
    let notes = notes_of();
    let (mut hit, mut hit_size, mut mirror, mut bias) = (None, [0; 2], false, 0.0);
    if let Some(h) = notes.hit.as_ref().filter(|h| fresh(h, now)) {
        hit = Read::of(&h.of.tex, Reads::Floats).filter(|_| h.of.size.iter().zip(render).all(|(&s, r)| s > 0 && s <= r + 16));
        (hit_size, mirror) = (h.of.size, h.of.mirror);
        if mirror {
            hit_size = [hit_size[0].min(render[0]), hit_size[1].min(render[1])];
        }
    }
    let mut water = None;
    if let Some(w) = notes.water.as_ref().filter(|w| fresh(w, now)) {
        let all = (Read::of(&w.of.surface, Reads::Bytes { srgb: false }), Read::of(&w.of.depth, Reads::Depth), Read::of(&w.of.distance, Reads::Pair));
        if let (Some(surface), Some(depth), Some(distance)) = all
            && surface.covers(render)
            && depth.covers(render)
            && distance.within(render)
        {
            let of = size(&distance.tex);
            let rays = notes.water_rays.as_ref().filter(|r| fresh(r, now)).and_then(|r| Read::of(&r.of, Reads::Word));
            water = Some(((surface, depth, distance), rays.filter(|r| size(&r.tex) == of)));
            bias = w.of.bias;
        }
    }
    let (mut w_surface, mut w_rays, mut glass, mut g_rays) = (None, None, None, None);
    if let Some(((surface, depth, distance), rays)) = water {
        (w_surface, w_rays) = (Some((surface, depth, distance)), rays);
    }
    if let Some(g) = notes.glass.as_ref().filter(|g| fresh(g, now))
        && let (Some(layer), Some(distance)) = (Read::of(&g.of.layer, Reads::Words), Read::of(&g.of.distance, Reads::Pair))
        && layer.covers(render)
        && distance.within(render)
    {
        let of = size(&distance.tex);
        g_rays = g.of.rays.as_ref().and_then(|r| Read::of(r, Reads::Word)).filter(|r| size(&r.tex) == of);
        glass = Some((layer, distance));
    }
    let vectors = Read::of(&Arc::downgrade(motion), Reads::Floats).filter(|r| r.covers(render));
    Found { hit, hit_size, mirror, vectors, water: w_surface, water_rays: w_rays, glass, glass_rays: g_rays, bias }
}

// ---- The specular motion vectors' camera -----------------------------------------------------------------------------------------------

/// `[WorldToView, ViewToClip]`, as [`super::dlss`] hands them to NGX.
pub(crate) type Camera = [[[f32; 4]; 4]; 2];

/// The near and the far plane, if they are two.
pub(crate) fn planes(said: [f32; 2]) -> Option<[f32; 2]> {
    let [near, far] = [said[0].min(said[1]), said[0].max(said[1])];
    (!said.iter().any(|v| v.is_nan()) && near > 0.0 && near < far).then_some([near, far])
}

/// Where the eye is in the world.
fn eye(m: &[[f32; 4]; 4]) -> [f64; 3] {
    [0, 1, 2].map(|k| -(0..3).map(|j| f64::from(m[3][j]) * f64::from(m[k][j])).sum::<f64>())
}

/// The camera before: its three axes, each with how far along it this one's eye is from its own; and how
/// it makes a picture.
fn camera_before(now: &Camera, before: &Camera) -> Option<[f32; 14]> {
    let (here, there) = (eye(&now[0]), eye(&before[0]));
    let mut words = [0.0f32; 14];
    for j in 0..3 {
        let axis = [0, 1, 2].map(|i| before[0][i][j]);
        words[4 * j..4 * j + 3].copy_from_slice(&axis);
        words[4 * j + 3] = (0..3).map(|k| f64::from(axis[k]) * (here[k] - there[k])).sum::<f64>() as f32;
    }
    (words[12], words[13]) = (before[1][0][0], before[1][1][1]);
    (words.iter().all(|v| v.is_finite()) && words[12] > 0.0 && words[13] > 0.0).then_some(words)
}

static PREVIOUS: Mutex<Option<Camera>> = Mutex::new(None);

/// The specular motion vectors' words for this dispatch: the last frame's camera against this one's
/// (`camera_before`), and the motion scale. `Some` only where the vectors are at the size that is drawn
/// (`motion_drawn`), there are vectors at the render size, the planes are two, and there is a frame
/// before this one. The camera of this dispatch is kept either way, reset or not.
pub(crate) fn spec_mv_words(camera: &Camera, reset: bool, motion_drawn: bool, has_vectors: bool, said_planes: [f32; 2], mv_scale: [f32; 2]) -> Option<[f32; 16]> {
    let before = {
        let mut previous = PREVIOUS.lock().unwrap_or_else(PoisonError::into_inner);
        previous.replace(*camera)
    }
    .filter(|_| !reset)
    .and_then(|b| camera_before(camera, &b));
    let scale = mv_scale.map(|s| if s == 0.0 { 1.0 } else { s });
    let moves = planes(said_planes).is_some() && motion_drawn && has_vectors && before.is_some() && scale.iter().all(|s| s.is_finite());
    let before = before.filter(|_| moves)?;
    let mut words = [0.0f32; 16];
    words[..14].copy_from_slice(&before);
    words[14..].copy_from_slice(&scale);
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_programs_with_a_rule_have_a_word() {
        assert!(PROGRAMS.windows(2).all(|p| p[0].0 < p[1].0));
        assert_eq!(word(RESOLVE), Some((6, 0)));
        assert_eq!(word(ULTRA_RESOLVE), Some((7, 0)));
        assert_eq!(word(1), None);
        assert!(notes(RESOLVE) && notes(WATER_RAYS[1]) && !notes(0x63381c3250b287fa));
        assert!(!own_rays());
        // The first word each rule reads is the one that is given.
        let rules = include_str!("../../../larp-shader/src/emit/by_hash/raw_reflections.rs");
        for number in [6, 7] {
            let read = format!("0xBEE1_03{number:02X}, //");
            assert_eq!(rules.matches(&read).count(), PROGRAMS.iter().filter(|p| p.1 == number).count(), "{number}");
        }
    }

    #[test]
    fn a_camera_that_goes_on_is_told_from_the_one_before() {
        // Looking along y; right is x, up is z.
        let at = |p: [f32; 3]| [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 1.0, 0.0, 0.0], [-p[0], -p[2], -p[1], 1.0]];
        let mut clip = [[0.0; 4]; 4];
        (clip[0][0], clip[1][1]) = (1.25, 2.5);
        let (before, now): (Camera, Camera) = ([at([10.0, 20.0, 3.0]), clip], [at([11.0, 22.0, 3.5]), clip]);
        assert_eq!(eye(&now[0]), [11.0, 22.0, 3.5]);
        assert_eq!(camera_before(&now, &before), Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.5, 0.0, 1.0, 0.0, 2.0, 1.25, 2.5]));
    }

    #[test]
    fn the_planes_come_either_way_round() {
        assert_eq!([planes([0.1, 500.0]), planes([500.0, 0.1]), planes([1.0, 1.0]), planes([f32::NAN, 1.0]), planes([0.0, 1.0])], [Some([0.1, 500.0]), Some([0.1, 500.0]), None, None, None]);
    }

    #[test]
    fn a_reads_format_is_the_view_the_card_can_show() {
        // A typeless byte texture may be read plain; a typed sRGB one only where a cast says so.
        assert_eq!(view_format(27, &[], Reads::Bytes { srgb: false }), None);
        assert_eq!(view_format(27, &[28], Reads::Bytes { srgb: false }), Some(28));
        assert_eq!(view_format(28, &[], Reads::Bytes { srgb: false }), Some(28));
        assert_eq!(view_format(29, &[], Reads::Bytes { srgb: true }), Some(29));
        assert_eq!(view_format(34, &[], Reads::Pair), Some(34));
        assert_eq!(view_format(33, &[34], Reads::Pair), Some(34));
        assert_eq!(view_format(42, &[], Reads::Word), Some(42));
        // (A 2-byte texture is never read as a 4-byte word.)
        assert_eq!(view_format(39, &[], Reads::Word), None);
        assert_eq!(view_format(17, &[], Reads::Words), Some(17));
    }
}
