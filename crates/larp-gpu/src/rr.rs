//! DLSS Ray Reconstruction (`NVSDK_NGX_Feature_SuperSamplingDenoising = 13`) in place of
//! DLSS Super Resolution when `LARP_RR=1` or `settings.ini` enables `ray_reconstruction`.
//!
//! Converts the title's G-buffer targets into linear diffuse albedo (`RGBA16F`),
//! integrated specular albedo (`RGBA16F`, `EnvBRDFApprox2`), and world-space normals + linear
//! roughness (`RGBA16F`, decoded from 24-bit octahedral normals and `1 - gloss`). Falls back to
//! DLSS Super Resolution transparently on any frame whose G-buffer or HDR input is absent.

mod convert;
pub(crate) mod gbuffer;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::*};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::HostList;

pub const BUILT_IN: &str = "pass:29/28/28/28/34/28,albedo:0,specular:2f0sq,normals:1oct24,roughness:1gloss";

const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const GIVE_UP_AFTER: u64 = 30;

// Tequila 94e3ef8 lets fades reuse guides for up to 600 frames. These
// caches hold title addresses, not resource identities. Allow a tighter
// window but never extend the existing four-frame lifetime.
const MAX_FRESH_FRAMES: u64 = 4;

fn guide_age_limit(value: &str) -> u64 {
    value.trim().parse::<u64>().unwrap_or(MAX_FRESH_FRAMES).clamp(1, MAX_FRESH_FRAMES)
}

fn fresh_frames() -> u64 {
    static LIMIT: OnceLock<u64> = OnceLock::new();
    *LIMIT.get_or_init(|| guide_age_limit(&std::env::var("LARP_RR_FRESH_FRAMES").unwrap_or_default()))
}

/// Override from `settings.rs`: 0 = unset (use env), 1 = off, 2 = on.
static ASKED_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static GIVEN_UP: AtomicBool = AtomicBool::new(false);
static FAILED_IN_A_ROW: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static FELL_BACK: AtomicU64 = AtomicU64::new(0);
static LAST_TAKEN: AtomicU8 = AtomicU8::new(0);
/// The frame Ray Reconstruction last upscaled, counted as in [`note_view`]; 0 since DLSS SR did.
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static SWITCHES: AtomicU64 = AtomicU64::new(0);
static HIT: Mutex<Option<(usize, u64)>> = Mutex::new(None);
static VIEW: Mutex<Option<(View, u64)>> = Mutex::new(None);
static PREV_CAMERA: Mutex<Option<PrevCamera>> = Mutex::new(None);

#[derive(Clone, Copy, Debug)]
struct PrevCamera {
    dispatch: u64,
    view: View,
    view_to_clip: [[f64; 4]; 4],
    jitter: [f32; 2],
}

fn env_flag(name: &str) -> Option<bool> {
    let v = std::env::var(name).ok()?;
    let t = v.trim();
    if t.eq_ignore_ascii_case("1") || t.eq_ignore_ascii_case("on") || t.eq_ignore_ascii_case("true") {
        Some(true)
    } else if t.eq_ignore_ascii_case("0") || t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub fn ask(on: Option<bool>) {
    let code = match on {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    ASKED_OVERRIDE.store(code, Relaxed);
    if !asked() {
        release_guides();
    }
}

pub fn asked() -> bool {
    match ASKED_OVERRIDE.load(Relaxed) {
        1 => false,
        2 => true,
        _ => {
            static ENV: OnceLock<bool> = OnceLock::new();
            *ENV.get_or_init(|| env_flag("LARP_RR").or_else(|| env_flag("DARNER_RR")).unwrap_or(false))
        }
    }
}

pub(crate) fn ready() -> bool {
    asked() && crate::dlss::rr_available() && !GIVEN_UP.load(Relaxed)
}

pub fn status() -> String {
    if !crate::dlss::rr_available() {
        return "Unavailable (NGX SuperSamplingDenoising missing; check bin/dlss/nvngx_dlssd.dll).".to_owned();
    }
    if GIVEN_UP.load(Relaxed) {
        return "Fell back to DLSS SR after driver refusals.".to_owned();
    }
    if !asked() {
        return "Off (DLSS Super Resolution active).".to_owned();
    }
    let used = USED.load(Relaxed);
    let fell = FELL_BACK.load(Relaxed);
    if used > 0 {
        format!("Active ({used} upscalings, {fell} SR fallbacks).")
    } else {
        "On (waiting for G-buffer pass).".to_owned()
    }
}

pub(crate) fn preset() -> u32 {
    static PRESET: OnceLock<u32> = OnceLock::new();
    *PRESET.get_or_init(|| {
        let raw = std::env::var("LARP_RR_PRESET").unwrap_or_default();
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" => 0,
            "a" => 1,
            "b" => 2,
            "c" => 3,
            "d" => 4,
            "e" => 5,
            "f" => 6,
            "g" => 7,
            "j" => 10,
            "k" => 11,
            "l" => 12,
            "m" => 13,
            _ => 6,
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Roughness {
    Packed,
    Slot(usize),
    Gloss(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Normals {
    Plain,
    Oct24,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Specular {
    Albedo,
    F0,
    F0Squared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Map {
    pub pass: Vec<u32>,
    pub albedo: usize,
    pub specular: usize,
    pub specular_kind: Specular,
    pub normals: usize,
    pub normals_kind: Normals,
    pub roughness: Roughness,
    pub specular_motion: Option<usize>,
}

fn slot_and_suffix(key: &str, value: &str) -> Result<(usize, String), String> {
    let digits = value.chars().take_while(char::is_ascii_digit).count();
    let slot = value[..digits].parse::<usize>().map_err(|_| format!("{key}: `{value}` is not a slot number"))?;
    Ok((slot, value[digits..].trim().to_ascii_lowercase()))
}

impl Map {
    pub(crate) fn parse(spec: &str) -> Result<Map, String> {
        let mut pass = None;
        let (mut albedo, mut specular, mut normals, mut roughness, mut specular_motion) = (None, None, None, None, None);
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (key, value) = part.split_once(':').ok_or_else(|| format!("`{part}` is not key:value"))?;
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            let plain = |v: &str| match slot_and_suffix(&key, v)? {
                (n, s) if s.is_empty() => Ok(n),
                (_, s) => Err(format!("{key}: `{s}` after the slot means nothing here")),
            };
            match key.as_str() {
                "pass" => {
                    let formats = value
                        .split('/')
                        .map(|f| match f.trim() {
                            "_" => Ok(0),
                            f => f.parse::<u32>().map_err(|_| format!("pass: `{f}` is not a format number")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    pass = Some(formats);
                }
                "albedo" => albedo = Some(plain(value)?),
                "specular" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    let kind = match s.as_str() {
                        "" => Specular::Albedo,
                        "f0" => Specular::F0,
                        "f0sq" => Specular::F0Squared,
                        _ => return Err(format!("specular: `{s}` is not f0 or f0sq")),
                    };
                    specular = Some((n, kind));
                }
                "normals" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    let kind = match s.as_str() {
                        "" => Normals::Plain,
                        "oct24" => Normals::Oct24,
                        _ => return Err(format!("normals: `{s}` is not oct24")),
                    };
                    normals = Some((n, kind));
                }
                "roughness" => {
                    let (n, s) = slot_and_suffix(&key, value)?;
                    if !matches!(s.as_str(), "" | "a" | "gloss") {
                        return Err(format!("roughness: `{s}` is not a or gloss"));
                    }
                    roughness = Some((n, s));
                }
                "specmv" => specular_motion = Some(plain(value)?),
                _ => return Err(format!("unknown key `{key}`")),
            }
        }
        let missing = |name: &str| format!("no {name}");
        let pass = pass.ok_or_else(|| missing("pass"))?;
        let albedo = albedo.ok_or_else(|| missing("albedo"))?;
        let (specular, specular_kind) = specular.ok_or_else(|| missing("specular"))?;
        let (normals, normals_kind) = normals.ok_or_else(|| missing("normals"))?;
        let (rough_slot, how) = roughness.ok_or_else(|| missing("roughness"))?;
        let red_free = normals_kind == Normals::Oct24;
        let roughness = match (how.as_str(), rough_slot == normals) {
            ("a", true) if red_free => return Err(format!("roughness:{rough_slot}a conflicts with oct24 normals")),
            ("a", true) => Roughness::Packed,
            ("a", false) => return Err(format!("roughness:{rough_slot}a must match normals slot ({normals})")),
            (_, true) if !red_free => return Err(format!("roughness:{rough_slot} collides with plain normals")),
            ("gloss", _) => Roughness::Gloss(rough_slot),
            _ => Roughness::Slot(rough_slot),
        };
        let map = Map { pass, albedo, specular, specular_kind, normals, normals_kind, roughness, specular_motion };
        for (name, slot) in map.slots() {
            match map.pass.get(slot) {
                None => return Err(format!("{name}:{slot}: slot past pass length {}", map.pass.len())),
                Some(0) => return Err(format!("{name}:{slot}: null slot")),
                Some(_) => {}
            }
        }
        Ok(map)
    }

    fn slots(&self) -> impl Iterator<Item = (&'static str, usize)> {
        let roughness = match self.roughness {
            Roughness::Packed => None,
            Roughness::Slot(s) | Roughness::Gloss(s) => Some(("roughness", s)),
        };
        [("albedo", self.albedo), ("specular", self.specular), ("normals", self.normals)]
            .into_iter()
            .chain(roughness)
            .chain(self.specular_motion.map(|s| ("specmv", s)))
    }

    fn roughness_slot(&self) -> usize {
        match self.roughness {
            Roughness::Packed => self.normals,
            Roughness::Slot(s) | Roughness::Gloss(s) => s,
        }
    }

    pub(crate) fn converts(&self) -> bool {
        self.normals_kind != Normals::Plain
            || self.specular_kind != Specular::Albedo
            || matches!(self.roughness, Roughness::Gloss(_))
            || self.roughness_slot() == self.normals && self.roughness != Roughness::Packed
            || self.pass.get(self.albedo).is_some_and(|&f| srgb(f))
    }

    fn plain_normals_refused(&self, format: u32) -> Option<String> {
        (self.normals_kind == Normals::Plain && !matches!(format, 2 | 6 | 10))
            .then(|| format!("format {format} is not RGB16F, RGBA16F or RGBA32F"))
    }
}

fn map() -> Option<Result<&'static Map, &'static str>> {
    static MAP: OnceLock<Option<Result<Map, String>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let raw = std::env::var("LARP_RR_GBUFFER")
            .or_else(|_| std::env::var("DARNER_RR_GBUFFER"))
            .ok();
        let spec = raw.as_deref().unwrap_or(BUILT_IN).trim();
        if spec.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(Map::parse(spec))
        }
    })
    .as_ref()
    .map(|r| r.as_ref().map_err(String::as_str))
}

fn srgb(format: u32) -> bool {
    matches!(format, 29 | 72 | 75 | 78 | 91 | 93 | 99)
}

pub(crate) fn typeless(format: u32) -> bool {
    matches!(format, 1 | 5 | 9 | 15 | 19 | 23 | 27 | 33 | 39 | 48 | 53 | 60 | 70 | 73 | 76 | 79 | 82 | 83 | 90 | 92 | 94 | 97)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct View {
    pub world_to_view: [[f32; 4]; 4],
    pub view_to_world: [[f32; 4]; 4],
    pub position: [f32; 3],
    pub scale: [f32; 2],
}

impl View {
    pub(crate) fn of_constants(words: &[u32]) -> Option<View> {
        if words.len() < 51 {
            return None;
        }
        let w = |i: usize| f32::from_bits(words[i]);
        let block = |at: usize| -> [[f32; 4]; 4] { std::array::from_fn(|r| std::array::from_fn(|c| w(at + r * 4 + c))) };
        let (rotation, inverse) = (block(0), block(32));
        let dot = |a: &[f32; 4], b: &[f32; 4]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let rotation_rows = (0..3).all(|i| {
            (0..3).all(|j| (dot(&rotation[i], &rotation[j]) - f32::from(u8::from(i == j))).abs() < 1e-3) && rotation[i][3] == 0.0
        });
        let no_translation = rotation[3] == [0.0, 0.0, 0.0, 1.0] && inverse[3] == [0.0, 0.0, 0.0, 1.0];
        let transposed = (0..3).all(|i| (0..3).all(|j| (rotation[i][j] - inverse[j][i]).abs() < 1e-4));
        let scale = [w(16), w(21)].map(|s| if s.is_finite() && s > 0.0 { s } else { 0.0 });
        if !(rotation_rows && no_translation && transposed) {
            return None;
        }
        let position = [w(48), w(49), w(50)];
        if !position.iter().all(|p| p.is_finite()) {
            return None;
        }
        let mut world_to_view = rotation;
        // Row-vector convention (`v_row * M`): row 3 holds `-pos * R` so `[pos, 1] * WTV == [0, 0, 0, 1]`.
        for j in 0..3 {
            world_to_view[3][j] = -(position[0] * rotation[0][j] + position[1] * rotation[1][j] + position[2] * rotation[2][j]);
        }
        world_to_view[3][3] = 1.0;
        Some(View { world_to_view, view_to_world: inverse, position, scale })
    }

    pub(crate) fn of_camera(camera: &crate::dlssfg::Camera, planes: [f32; 2], dispatch_fov: f32) -> Option<View> {
        let m = camera.matrix;
        let axis = |i: usize| [f64::from(m[i][0]), f64::from(m[i][1]), f64::from(m[i][2])];
        let (right, up, back, at) = (axis(0), axis(1), axis(2), axis(3));
        if ![right, up, back, at].iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let unit = |a: [f64; 3]| (dot(a, a) - 1.0).abs() < 0.02;
        let square = |a: [f64; 3], b: [f64; 3]| dot(a, b).abs() < 0.02;
        if !(unit(right) && unit(up) && unit(back) && square(right, up) && square(up, back) && square(back, right)) {
            return None;
        }
        let (near, far) = (f64::from(camera.near.min(camera.far)), f64::from(camera.near.max(camera.far)));
        let fov = f64::from(camera.fov_degrees).to_radians();
        let aspect = f64::from(camera.aspect);
        if !(near > 0.0 && far > near && far.is_finite() && fov > 0.01 && fov < 3.1 && aspect > 0.1 && aspect < 10.0) {
            return None;
        }
        let (least, most) = (f64::from(planes[0].min(planes[1])), f64::from(planes[0].max(planes[1])));
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-3 * a.abs().max(b.abs());
        if !(close(near, least) && close(far, most) && close(fov, f64::from(dispatch_fov))) {
            return None;
        }
        let view_to_world = [
            [right[0] as f32, right[1] as f32, right[2] as f32, 0.0],
            [up[0] as f32, up[1] as f32, up[2] as f32, 0.0],
            [back[0] as f32, back[1] as f32, back[2] as f32, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let world_to_view = [
            [right[0] as f32, up[0] as f32, back[0] as f32, 0.0],
            [right[1] as f32, up[1] as f32, back[1] as f32, 0.0],
            [right[2] as f32, up[2] as f32, back[2] as f32, 0.0],
            [-dot(at, right) as f32, -dot(at, up) as f32, -dot(at, back) as f32, 1.0],
        ];
        let sx = (1.0 / ((fov / 2.0).tan() * aspect)) as f32;
        let sy = (1.0 / (fov / 2.0).tan()) as f32;
        if !(sx.is_finite() && sx > 0.0 && sy.is_finite() && sy > 0.0) {
            return None;
        }
        Some(View {
            world_to_view,
            view_to_world,
            position: [at[0] as f32, at[1] as f32, at[2] as f32],
            scale: [sx, sy],
        })
    }
}

/// Depth projection coefficients `(a, b)` matching `dlss::view_to_clip` so linear
/// eye-space depth `D = -z_view` satisfies `D = b / (depth + a)` for both
/// standard and inverted depth buffers.
pub(crate) fn projection_ab(planes: [f32; 2], depth_inverted: bool) -> Option<[f64; 2]> {
    let near = f64::from(planes[0].min(planes[1]));
    let far = f64::from(planes[0].max(planes[1]));
    if !(near > 0.0 && far > near && far.is_finite()) {
        return None;
    }
    let (a, b) = if depth_inverted {
        (near / (far - near), near * far / (far - near))
    } else {
        (far / (near - far), near * far / (near - far))
    };
    Some([a, b])
}

fn view_to_clip_f64(scale: [f32; 2], ab: [f64; 2]) -> Option<[[f64; 4]; 4]> {
    let (sx, sy) = (f64::from(scale[0]), f64::from(scale[1]));
    if !(sx > 0.0 && sy > 0.0 && sx.is_finite() && sy.is_finite()) {
        return None;
    }
    Some([
        [sx, 0.0, 0.0, 0.0],
        [0.0, sy, 0.0, 0.0],
        [0.0, 0.0, ab[0], -1.0],
        [0.0, 0.0, ab[1], 0.0],
    ])
}

/// Row-major transform mapping a point relative to `curr.position` (`p_world - curr.position`)
/// into `prev`'s unjittered clip space, computed in `f64` so large world coordinates do not
/// suffer float32 cancellation.
pub(crate) fn curr_rel_to_prev_clip(curr: &View, prev: &View, prev_to_clip: &[[f64; 4]; 4]) -> Option<[f32; 16]> {
    let dp = [
        f64::from(curr.position[0]) - f64::from(prev.position[0]),
        f64::from(curr.position[1]) - f64::from(prev.position[1]),
        f64::from(curr.position[2]) - f64::from(prev.position[2]),
    ];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let axis = |row: usize| [
        f64::from(prev.view_to_world[row][0]),
        f64::from(prev.view_to_world[row][1]),
        f64::from(prev.view_to_world[row][2]),
    ];
    let (prev_right, prev_up, prev_back) = (axis(0), axis(1), axis(2));
    let rel_to_prev_view = [
        [prev_right[0], prev_up[0], prev_back[0], 0.0],
        [prev_right[1], prev_up[1], prev_back[1], 0.0],
        [prev_right[2], prev_up[2], prev_back[2], 0.0],
        [dot(dp, prev_right), dot(dp, prev_up), dot(dp, prev_back), 1.0],
    ];
    let mut out = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            let v: f64 = (0..4).map(|k| rel_to_prev_view[r][k] * prev_to_clip[k][c]).sum();
            if !v.is_finite() {
                return None;
            }
            out[r * 4 + c] = v as f32;
        }
    }
    Some(out)
}

pub(crate) fn note_view(words: &[u32]) {
    if let Some(view) = View::of_constants(words) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(forward = ?view.view_to_world[2], position = ?view.position, "Ray Reconstruction: captured camera view");
        }
        *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some((view, crate::queue::presented() + 1));
    }
}

pub(crate) fn note_hit_distance(resource: usize) {
    *HIT.lock().unwrap_or_else(|e| e.into_inner()) = Some((resource, crate::queue::presented() + 1));
}

/// Whether `LARP_RR_<name>` (or `DARNER_RR_<name>`) turns a part of the
/// guides off: read once, as the environment is the launch's.
fn turned_off(cell: &OnceLock<bool>, larp: &str, darner: Option<&str>) -> bool {
    *cell.get_or_init(|| env_flag(larp).or_else(|| darner.and_then(env_flag)) == Some(false))
}

fn camera_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_CAMERA", None)
}

fn translation_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_TRANSLATION", None)
}

fn hit_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    turned_off(&OFF, "LARP_RR_HIT", Some("DARNER_RR_HIT"))
}

fn parse_specular_mv_enabled(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false")
    )
}

fn specular_mv_off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| !parse_specular_mv_enabled(std::env::var("LARP_RR_SPECULAR_MV").ok().as_deref()))
}

/// Jitter term added to raw specular/camera motion vectors when `FFX_MV_JITTERED` / `DLSS_MV_JITTERED`
/// is set, so DLSS's unjitter step `raw_mv * mv_scale - (prev.jitter - curr.jitter)` recovers the
/// exact unjittered pixel motion `(prev_uv - curr_uv) * render`.
fn specular_mv_jitter_delta(
    prev_jitter: [f32; 2],
    curr_jitter: [f32; 2],
    mv_scale: [f32; 2],
    mv_jittered: bool,
) -> [f32; 2] {
    if mv_jittered {
        [
            (prev_jitter[0] - curr_jitter[0]) / mv_scale[0],
            (prev_jitter[1] - curr_jitter[1]) / mv_scale[1],
        ]
    } else {
        [0.0, 0.0]
    }
}

fn view(fresh: &std::ops::RangeInclusive<u64>, planes: [f32; 2], fov: f32) -> Option<View> {
    if camera_off() {
        return None;
    }
    let from_shader = (*VIEW.lock().unwrap_or_else(|e| e.into_inner()))
        .and_then(|(v, frame)| fresh.contains(&frame).then_some(v));
    let mut v = from_shader.or_else(|| {
        let cam = crate::dlssfg::current_camera()?;
        let v = View::of_camera(&cam, planes, fov)?;
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::info!(
                forward = ?v.view_to_world[2],
                position = ?v.position,
                "Ray Reconstruction: captured camera view via viewport fallback"
            );
        }
        Some(v)
    })?;
    if translation_off() {
        v.world_to_view[3] = [0.0, 0.0, 0.0, 1.0];
    }
    Some(v)
}

// Both SR and RR call took() on success. This survives the periodic reset
// of the DLSS diagnostics counters, including during a G-buffer probe.
fn has_evaluated() -> bool {
    LAST_TAKEN.load(Relaxed) != 0
}

pub(crate) fn switching(by_rr: bool) -> bool {
    let want = if by_rr { 2 } else { 1 };
    let last = LAST_TAKEN.load(Relaxed);
    last != 0 && last != want
}

/// Whether Ray Reconstruction is going to upscale the frame now recorded, as far as that can be
/// known before the upscaling is: for what is drawn ahead of it and leaves its noise to it
/// (`crate::raw_shadows`). In doubt it is not: raw shadows through DLSS SR are grain, and filtered ones
/// through Ray Reconstruction only a little softer.
pub(crate) fn cleans() -> bool {
    ready() && {
        let bound = gbuffer::latest().map(|bound| bound.frame);
        goes_on(crate::queue::presented() + 1, LAST_FRAME.load(Relaxed), bound, fresh_frames())
    }
}

/// [`cleans`] in frame `now`: Ray Reconstruction upscaled the frame before (`last`), and a G-buffer
/// was `bound` that [`gather`] will still take. The lists of a frame can be recorded before the one
/// ahead of it is presented, so one frame more is let pass. FSR and XeSS do not say that they took
/// over: after that `last` no longer moves.
fn goes_on(now: u64, last: u64, bound: Option<u64>, limit: u64) -> bool {
    let within = |frame: u64, limit: u64| now.saturating_sub(frame) <= limit;
    last != 0 && within(last, 2) && bound.is_some_and(|frame| within(frame, limit))
}

pub(crate) fn took(by_rr: bool) {
    LAST_FRAME.store(if by_rr { crate::queue::presented() + 1 } else { 0 }, Relaxed);
    if !by_rr {
        *PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    let want = if by_rr { 2 } else { 1 };
    let before = LAST_TAKEN.swap(want, Relaxed);
    if before != 0 && before != want {
        let switches = SWITCHES.fetch_add(1, Relaxed) + 1;
        if switches <= 10 || switches.is_multiple_of(100) {
            tracing::info!(switches, to = if by_rr { "Ray Reconstruction" } else { "DLSS SR" }, "DLSS: switched denoiser");
        }
    }
}

pub(crate) fn eval_succeeded() {
    FAILED_IN_A_ROW.store(0, Relaxed);
    USED.fetch_add(1, Relaxed);
}

pub(crate) fn creation_failed() {
    let _ = fallback("NGX could not create the Ray Reconstruction feature");
}

// The dispatch reset arrives after this frame's bindings. Keep them on
// a camera cut, but discard every address before a target rebuild.
pub(crate) fn reset_guides(keep_frame: Option<u64>) {
    gbuffer::reset(keep_frame);
    let _ = HIT.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(_, frame)| Some(*frame) != keep_frame);
    let _ = VIEW.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(_, frame)| Some(*frame) != keep_frame);
    *PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) fn release_guides() {
    LAST_FRAME.store(0, Relaxed);
    reset_guides(None);
    convert::release_targets();
}

pub(crate) fn eval_failed(code: u32) {
    let _ = fallback(&format!("NGX EvaluateFeature refused Ray Reconstruction ({code:#x})"));
    if FAILED_IN_A_ROW.fetch_add(1, Relaxed) + 1 >= GIVE_UP_AFTER && !GIVEN_UP.swap(true, Relaxed) {
        tracing::warn!("Ray Reconstruction: {GIVE_UP_AFTER} consecutive NGX refusals; falling back to DLSS SR for this run");
    }
}

pub(crate) struct Guides {
    pub albedo: ID3D12Resource,
    pub specular: ID3D12Resource,
    pub normals: ID3D12Resource,
    pub roughness: Option<ID3D12Resource>,
    pub hit: Option<ID3D12Resource>,
    pub reactive: Option<ID3D12Resource>,
    pub specular_mv: Option<ID3D12Resource>,
    pub packed: bool,
    pub converted: bool,
    pub view: Option<View>,
    _held: Vec<crate::resource::Held>,
}

fn fallback(why: &str) -> Option<Guides> {
    LAST_FRAME.store(0, Relaxed);
    *PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = None;
    FELL_BACK.fetch_add(1, Relaxed);
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != why {
        tracing::warn!(
            used = USED.load(Relaxed),
            fell_back = FELL_BACK.load(Relaxed),
            "Ray Reconstruction: {why}; DLSS SR upscales this frame"
        );
        why.clone_into(&mut last);
    }
    None
}

fn prepared_texture(
    list: &HostList,
    resource: usize,
    name: &str,
    held: &mut Vec<crate::resource::Held>,
    least: [u32; 2],
) -> Result<ID3D12Resource, String> {
    let Some(pinned) = crate::resource::held_texture(resource) else {
        return Err(format!("{name}: texture released"));
    };
    let this = pinned.get();
    held.push(pinned);
    let Some(tex) = crate::dlss::input_resource(list, this) else {
        return Err(format!("{name}: no host copy"));
    };
    // SAFETY: live D3D12 resource.
    let desc = unsafe { tex.GetDesc() };
    if desc.Width < u64::from(least[0]) || desc.Height < least[1] {
        return Err(format!("{name} is {}x{}, smaller than render {}x{}", desc.Width, desc.Height, least[0], least[1]));
    }
    list.keep(tex);
    Ok(tex.clone())
}

pub(crate) struct FrameInputs<'a> {
    pub render: [u32; 2],
    pub flags: u32,
    pub dispatch: u64,
    pub reset: bool,
    pub planes: [f32; 2],
    pub fov: f32,
    pub jitter: [f32; 2],
    pub mv_scale: [f32; 2],
    pub color: Option<&'a ID3D12Resource>,
    pub depth: Option<&'a ID3D12Resource>,
    pub mvec: Option<&'a ID3D12Resource>,
}

pub(crate) fn gather(list: &HostList, inputs: &FrameInputs<'_>) -> Option<Guides> {
    if !ready() {
        return None;
    }
    let render = inputs.render;
    let flags = inputs.flags;
    let map = match map() {
        None => return fallback("LARP_RR_GBUFFER=none disables G-buffer detection"),
        Some(Err(why)) => return fallback(&format!("LARP_RR_GBUFFER invalid: {why}")),
        Some(Ok(map)) => map,
    };
    if flags & FFX_HDR == 0 {
        return fallback("colour input is not HDR");
    }
    let now = crate::queue::presented() + 1;
    let bound = if let Some(bound) = gbuffer::latest_for(render) {
        bound
    } else if let Some(other) = gbuffer::latest() {
        return fallback(&format!(
            "G-buffer size {}x{} != render {}x{}",
            other.size[0], other.size[1], render[0], render[1]
        ));
    } else {
        return fallback(&format!("G-buffer {} not yet seen", gbuffer::pass_key(&map.pass)));
    };
    let limit = fresh_frames();
    let fresh = now.saturating_sub(limit)..=now;
    if !fresh.contains(&bound.frame) {
        return fallback(&format!("G-buffer {} not bound in the last {limit} frames", gbuffer::pass_key(&map.pass)));
    }
    let mut held = Vec::new();
    let mut hit_tex = None;
    if !hit_off() {
        let noted = *HIT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((res, frame)) = noted
            && fresh.contains(&frame)
            && let Ok(tex) = prepared_texture(list, res, "specular hit distance", &mut held, [1, 1])
            && matches!(unsafe { tex.GetDesc() }.Format.0 as u32, 41 | 54)
        {
            hit_tex = Some(tex);
        }
    }
    let mut slot_tex = |slot: usize, name: &str| -> Result<ID3D12Resource, String> {
        let &addr = bound.slots.get(slot).ok_or_else(|| format!("{name}: slot {slot} missing"))?;
        prepared_texture(list, addr, name, &mut held, render)
    };
    let view = view(&fresh, inputs.planes, inputs.fov);
    let depth_inverted = flags & FFX_DEPTH_INVERTED != 0;
    let mv_jittered = flags & FFX_MV_JITTERED != 0;
    let mv_display_res = flags & FFX_DISPLAY_RESOLUTION_MV != 0;
    let ab = projection_ab(inputs.planes, depth_inverted);
    let curr_to_clip = view.and_then(|v| ab.and_then(|ab| view_to_clip_f64(v.scale, ab)));
    let prev_camera = if inputs.reset || switching(true) {
        None
    } else {
        (*PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()))
            .filter(|p| p.dispatch.checked_add(1) == Some(inputs.dispatch))
    };
    let next_camera = match (view, curr_to_clip) {
        (Some(v), Some(vtc)) => Some(PrevCamera {
            dispatch: inputs.dispatch,
            view: v,
            view_to_clip: vtc,
            jitter: inputs.jitter,
        }),
        _ => None,
    };
    if map.converts() {
        let mut cache: Vec<(usize, ID3D12Resource)> = Vec::new();
        let mut get_slot = |slot: usize, name: &str| -> Result<ID3D12Resource, String> {
            if let Some((_, t)) = cache.iter().find(|(s, _)| *s == slot) {
                return Ok(t.clone());
            }
            let t = slot_tex(slot, name)?;
            cache.push((slot, t.clone()));
            Ok(t)
        };
        let albedo_in = match get_slot(map.albedo, "albedo") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let normals_in = match get_slot(map.normals, "normals") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let rough_in = match get_slot(map.roughness_slot(), "roughness") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let specular_in = match get_slot(map.specular, "specular") {
            Ok(t) => t,
            Err(why) => return fallback(&why),
        };
        let conv_inputs = [
            convert::Input { texture: &albedo_in, view_format: map.pass[map.albedo] },
            convert::Input { texture: &normals_in, view_format: map.pass[map.normals] },
            convert::Input { texture: &rough_in, view_format: map.pass[map.roughness_slot()] },
            convert::Input { texture: &specular_in, view_format: map.pass[map.specular] },
        ];
        if let Some(why) = map.plain_normals_refused(convert::view_format(&conv_inputs[1]).0 as u32) {
            return fallback(&format!("normals: {why}"));
        }
        let manual_spec_mv = map
            .specular_motion
            .and_then(|slot| slot_tex(slot, "specular motion vectors").ok())
            .filter(|t| matches!(unsafe { t.GetDesc() }.Format.0, 16 | 34));
        let spec_mv = if manual_spec_mv.is_none() && !specular_mv_off() && !mv_display_res {
            if let (Some(depth), Some(mvec)) = (inputs.depth, inputs.mvec) {
                // SAFETY: live D3D12 resources from `dlss::dispatch`.
                let (depth_desc, mvec_desc) = unsafe { (depth.GetDesc(), mvec.GetDesc()) };
                let fits = |d: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC| {
                    d.Width >= u64::from(render[0]) && d.Height >= render[1]
                };
                if fits(&depth_desc)
                    && fits(&mvec_desc)
                    && let (Some(depth_format), Some(mvec_format)) =
                        (convert::depth_srv_format(&depth_desc), convert::mvec_srv_format(&mvec_desc))
                {
                    let mv_scale = [
                        if inputs.mv_scale[0] == 0.0 { 1.0 } else { inputs.mv_scale[0] },
                        if inputs.mv_scale[1] == 0.0 { 1.0 } else { inputs.mv_scale[1] },
                    ];
                    let valid_scale = mv_scale.iter().all(|s| s.is_finite() && s.abs() > 1e-12);
                    let reproj = if valid_scale
                        && let (Some(curr), Some(prev), Some(ab)) = (view, prev_camera, ab)
                        && let Some(mat) = curr_rel_to_prev_clip(&curr, &prev.view, &prev.view_to_clip)
                    {
                        let mv_factor = [render[0] as f32 / mv_scale[0], render[1] as f32 / mv_scale[1]];
                        let jitter_delta = specular_mv_jitter_delta(prev.jitter, inputs.jitter, mv_scale, mv_jittered);
                        (mv_factor.iter().all(|v| v.is_finite()) && jitter_delta.iter().all(|v| v.is_finite())).then_some(
                            convert::SpecMvReproj {
                                curr_rel_to_prev_clip: mat,
                                proj_a: ab[0] as f32,
                                proj_b: ab[1] as f32,
                                mv_factor,
                                mv_scale,
                                jitter_delta,
                            },
                        )
                    } else {
                        None
                    };
                    Some(convert::SpecMv { depth, depth_format, mvec, mvec_format, reproj })
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let made = match convert::record(
            list,
            render,
            convert::Kinds::of(map),
            &conv_inputs,
            hit_tex.as_ref(),
            inputs.color,
            spec_mv.as_ref(),
            view,
        ) {
            Ok(m) => m,
            Err(why) => return fallback(&why),
        };
        *PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = next_camera;
        // Optional guides are made only where their inputs are present.
        let convert::Outputs { albedo, specular, normals, hit, reactive, specmv } = made;
        return Some(Guides {
            albedo,
            specular,
            normals,
            roughness: None,
            hit,
            reactive,
            specular_mv: manual_spec_mv.or(specmv),
            packed: true,
            converted: true,
            view,
            _held: held,
        });
    }
    let albedo = match slot_tex(map.albedo, "albedo") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let specular = match slot_tex(map.specular, "specular") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let normals = match slot_tex(map.normals, "normals") {
        Ok(t) => t,
        Err(why) => return fallback(&why),
    };
    let roughness = match map.roughness {
        Roughness::Packed => None,
        Roughness::Slot(s) | Roughness::Gloss(s) => match slot_tex(s, "roughness") {
            Ok(t) => Some(t),
            Err(why) => return fallback(&why),
        },
    };
    let specular_mv = map.specular_motion.and_then(|s| slot_tex(s, "specular motion vectors").ok());
    let hit = hit_tex.filter(|t| {
        // SAFETY: live texture.
        let desc = unsafe { t.GetDesc() };
        desc.Width >= u64::from(render[0]) && desc.Height >= render[1]
    });
    *PREV_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = next_camera;
    Some(Guides {
        albedo,
        specular,
        normals,
        roughness,
        hit,
        reactive: None,
        specular_mv,
        packed: map.roughness == Roughness::Packed,
        converted: false,
        view,
        _held: held,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_override_can_only_shorten_the_guide_lifetime() {
        for value in ["", "invalid", "-1", "4", "30", "600"] {
            assert_eq!(guide_age_limit(value), 4);
        }
        assert_eq!(guide_age_limit(" 2 "), 2);
        assert_eq!(guide_age_limit("0"), 1);
    }

    #[test]
    fn built_in_map_matches_default_gbuffer() {
        let map = Map::parse(BUILT_IN).unwrap();
        assert_eq!(map.pass, vec![29, 28, 28, 28, 34, 28]);
        assert_eq!((map.albedo, map.specular, map.normals), (0, 2, 1));
        assert_eq!((map.normals_kind, map.specular_kind, map.roughness), (Normals::Oct24, Specular::F0Squared, Roughness::Gloss(1)));
        assert!(map.converts());
        assert_eq!(map.roughness_slot(), 1);
    }

    #[test]
    fn invalid_mapped_slots_are_rejected_including_optional_inputs() {
        for (suffix, expected) in [
            ("roughness:1", "roughness:1: null slot"),
            ("roughness:3gloss", "roughness:3: slot past pass length 3"),
            ("roughness:0a,specmv:1", "specmv:1: null slot"),
            ("roughness:0a,specmv:3", "specmv:3: slot past pass length 3"),
        ] {
            let spec = format!("pass:10/_/28,albedo:2,specular:2,normals:0,{suffix}");
            assert_eq!(Map::parse(&spec).unwrap_err(), expected);
        }
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn switching_triggers_reset_only_when_changing_mode() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        LAST_TAKEN.store(0, Relaxed);
        assert!(!has_evaluated());
        assert!(!switching(true) && !switching(false));
        took(false);
        assert!(has_evaluated());
        assert!(!switching(false));
        assert!(switching(true));
        took(true);
        assert!(has_evaluated());
        assert!(!switching(true));
        assert!(switching(false));
        LAST_TAKEN.store(0, Relaxed);
        LAST_FRAME.store(0, Relaxed);
    }

    #[test]
    fn last_frame_clears_on_disable_and_fallback() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        LAST_FRAME.store(42, Relaxed);
        ask(Some(false));
        assert_eq!(LAST_FRAME.load(Relaxed), 0);

        LAST_FRAME.store(42, Relaxed);
        assert!(fallback("test fallback").is_none());
        assert_eq!(LAST_FRAME.load(Relaxed), 0);

        LAST_FRAME.store(42, Relaxed);
        release_guides();
        assert_eq!(LAST_FRAME.load(Relaxed), 0);

        ASKED_OVERRIDE.store(0, Relaxed);
        LAST_FRAME.store(0, Relaxed);
    }

    #[test]
    fn raw_input_waits_for_a_frame_by_ray_reconstruction_and_a_fresh_gbuffer() {
        // It took the frame before, and the G-buffer is this frame's.
        assert!(goes_on(100, 99, Some(100), 4));
        // Nothing yet, or DLSS SR took the last frame.
        assert!(!goes_on(100, 0, Some(100), 4));
        // Another upscaler took over without a word.
        assert!(goes_on(100, 98, Some(100), 4) && !goes_on(100, 97, Some(100), 4));
        // The limit `gather` falls back by, and no G-buffer at all.
        assert!(goes_on(100, 99, Some(96), 4) && !goes_on(100, 99, Some(95), 4));
        assert!(!goes_on(100, 99, None, 4));
        // Noted by another thread after `now` was read.
        assert!(goes_on(100, 101, Some(101), 4));
    }

    #[test]
    fn default_rr_preset_is_f() {
        assert_eq!(preset(), 6);
    }

    #[test]
    fn view_world_to_view_maps_camera_position_to_origin() {
        // 90-deg yaw rotation around Z: view_to_world rows, world_to_view = transpose.
        let r = [
            [0.0f32, -1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let inv = [
            [0.0f32, 1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let pos = [12.5f32, -34.25, 7.75];
        let mut words = vec![0u32; 51];
        for row in 0..4 {
            for col in 0..4 {
                words[row * 4 + col] = r[row][col].to_bits();
                words[32 + row * 4 + col] = inv[row][col].to_bits();
            }
        }
        words[16] = 1.0f32.to_bits();
        words[21] = 1.0f32.to_bits();
        words[48] = pos[0].to_bits();
        words[49] = pos[1].to_bits();
        words[50] = pos[2].to_bits();

        let view = View::of_constants(&words).expect("valid camera constants");
        let p = [pos[0], pos[1], pos[2], 1.0f32];
        let mut transformed = [0.0f32; 4];
        for j in 0..4 {
            transformed[j] = (0..4).map(|i| p[i] * view.world_to_view[i][j]).sum();
        }
        for (actual, expected) in transformed.iter().zip([0.0f32, 0.0, 0.0, 1.0]) {
            assert!((actual - expected).abs() < 1e-5, "got {transformed:?}");
        }
    }

    #[test]
    fn specular_mv_toggle_defaults_on_and_disables_on_zero_or_off() {
        assert!(parse_specular_mv_enabled(None));
        assert!(parse_specular_mv_enabled(Some("")));
        assert!(parse_specular_mv_enabled(Some("1")));
        assert!(parse_specular_mv_enabled(Some("on")));
        assert!(parse_specular_mv_enabled(Some("true")));
        assert!(!parse_specular_mv_enabled(Some("0")));
        assert!(!parse_specular_mv_enabled(Some("off")));
        assert!(!parse_specular_mv_enabled(Some("OFF")));
        assert!(!parse_specular_mv_enabled(Some(" false ")));
    }

    #[test]
    fn projection_ab_inverts_linear_depth_for_standard_and_inverted_z() {
        let near = 0.1_f64;
        let far = 2000.0_f64;
        for depth_inverted in [false, true] {
            let [a, b] = projection_ab([near as f32, far as f32], depth_inverted).expect("valid planes");
            // Also verify reversed argument order (title swaps near/far when inverted).
            let swapped = projection_ab([far as f32, near as f32], depth_inverted).expect("valid swapped planes");
            assert_eq!([a, b], swapped);
            for d in [near, 0.5, 5.0, 50.0, 500.0, far] {
                let raw_depth = -a + b / d;
                if depth_inverted {
                    assert!((-1e-6..=1.0 + 1e-6).contains(&raw_depth));
                } else {
                    assert!((-1e-6..=1.0 + 1e-6).contains(&raw_depth));
                }
                let recovered = b / (raw_depth + a);
                assert!(
                    (recovered - d).abs() <= 1e-4 * d.max(1.0),
                    "depth_inverted={depth_inverted} d={d} raw={raw_depth} recovered={recovered}"
                );
            }
        }
    }

    #[test]
    fn curr_rel_to_prev_clip_stationary_translation_parallax_and_large_coords() {
        let make_view = |pos: [f32; 3]| View {
            world_to_view: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [-pos[0], -pos[1], -pos[2], 1.0],
            ],
            view_to_world: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            position: pos,
            scale: [1.0, 1.0],
        };
        let ab = projection_ab([0.1, 1000.0], true).unwrap();
        let vtc = view_to_clip_f64([1.0, 1.0], ab).unwrap();

        let project = |p_rel: [f32; 3], m: &[f32; 16]| -> [f32; 2] {
            let v = [p_rel[0], p_rel[1], p_rel[2], 1.0];
            let clip: [f32; 4] = std::array::from_fn(|c| (0..4).map(|r| v[r] * m[r * 4 + c]).sum());
            [clip[0] / clip[3] * 0.5 + 0.5, clip[1] / clip[3] * -0.5 + 0.5]
        };

        // 1. Stationary camera at large world coordinates (1e6): zero MV for surface and virtual point.
        let big = [1_000_000.0_f32, -2_000_000.0, 500_000.0];
        let v_big = make_view(big);
        let m_stat = curr_rel_to_prev_clip(&v_big, &v_big, &vtc).unwrap();
        let curr_uv = [0.75_f32, 0.25];
        let ndc = [curr_uv[0] * 2.0 - 1.0, 1.0 - curr_uv[1] * 2.0];
        let v_dir = [ndc[0], ndc[1], -1.0];
        let v_len = (v_dir[0] * v_dir[0] + v_dir[1] * v_dir[1] + v_dir[2] * v_dir[2]).sqrt();
        let ray = v_dir.map(|c| c / v_len);
        let d_surf = 10.0_f32;
        let p_rel = v_dir.map(|c| c * d_surf);
        let p_virt = std::array::from_fn(|i| p_rel[i] + ray[i] * 20.0);
        let uv_surf = project(p_rel, &m_stat);
        let uv_virt = project(p_virt, &m_stat);
        assert!((uv_surf[0] - curr_uv[0]).abs() < 1e-6 && (uv_surf[1] - curr_uv[1]).abs() < 1e-6);
        assert!((uv_virt[0] - curr_uv[0]).abs() < 1e-6 && (uv_virt[1] - curr_uv[1]).abs() < 1e-6);

        // 2. Pure sideways translation (+1m X) at both origin and 1e6: exact parallax difference, zero drift!
        let m_origin = curr_rel_to_prev_clip(&make_view([1.0, 0.0, 0.0]), &make_view([0.0, 0.0, 0.0]), &vtc).unwrap();
        let m_far = curr_rel_to_prev_clip(
            &make_view([big[0] + 1.0, big[1], big[2]]),
            &make_view(big),
            &vtc,
        )
        .unwrap();
        for (a, b) in m_origin.iter().zip(m_far.iter()) {
            assert!((a - b).abs() < 1e-6, "large-coord matrix drift: {a} vs {b}");
        }
        // Center pixel looking straight down -Z: surface at D=10, virtual reflection at D=30 (hit_dist=20).
        let surf_uv = project([0.0, 0.0, -10.0], &m_far);
        let virt_uv = project([0.0, 0.0, -30.0], &m_far);
        // Expected prev_ndc.x = +1 / D -> prev_uv.x - 0.5 = 0.5 / D.
        let surf_du = surf_uv[0] - 0.5;
        let virt_du = virt_uv[0] - 0.5;
        assert!((surf_du - 0.05).abs() < 1e-6, "surf_du={surf_du}");
        assert!((virt_du - (0.5 / 30.0)).abs() < 1e-6, "virt_du={virt_du}");
        assert!((surf_du / virt_du - 3.0).abs() < 1e-5, "parallax ratio should be 30/10 = 3");
    }

    #[test]
    fn view_of_camera_fallback_matches_world_to_view_convention() {
        let fov_deg = 60.0_f32;
        let aspect = 16.0 / 9.0;
        let cam = crate::dlssfg::Camera {
            matrix: [
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
                [10.0, -20.0, 5.0, 1.0],
            ],
            near: 0.1,
            far: 1000.0,
            fov_degrees: fov_deg,
            aspect,
        };
        let view = View::of_camera(&cam, [1000.0, 0.1], fov_deg.to_radians()).expect("valid camera");
        let p = [10.0_f32, -20.0, 5.0, 1.0];
        let mut transformed = [0.0f32; 4];
        for j in 0..4 {
            transformed[j] = (0..4).map(|i| p[i] * view.world_to_view[i][j]).sum();
        }
        for (actual, expected) in transformed.iter().zip([0.0f32, 0.0, 0.0, 1.0]) {
            assert!((actual - expected).abs() < 1e-5, "got {transformed:?}");
        }
        let expected_sy = 1.0 / (fov_deg.to_radians() / 2.0).tan();
        assert!((view.scale[1] - expected_sy).abs() < 1e-5);
        assert!((view.scale[0] - expected_sy / aspect).abs() < 1e-5);
    }

    #[test]
    fn specular_mv_jitter_delta_round_trips_ffx_mv_jittered_cancellation() {
        let render = [1920.0_f32, 1080.0];
        let prev_uv = [0.62_f32, 0.31];
        let curr_uv = [0.60_f32, 0.33];
        let prev_jitter = [0.375_f32, -0.25];
        let curr_jitter = [-0.125_f32, 0.4375];

        for mv_scale in [[1.0_f32, 1.0], [-1920.0, -1080.0], [1920.0, -1080.0]] {
            let mv_factor = [render[0] / mv_scale[0], render[1] / mv_scale[1]];
            let jitter_delta = specular_mv_jitter_delta(prev_jitter, curr_jitter, mv_scale, true);
            for i in 0..2 {
                let raw_mv = (prev_uv[i] - curr_uv[i]) * mv_factor[i] + jitter_delta[i];
                let unjittered_px = raw_mv * mv_scale[i] - (prev_jitter[i] - curr_jitter[i]);
                let expected_px = (prev_uv[i] - curr_uv[i]) * render[i];
                assert!(
                    (unjittered_px - expected_px).abs() < 1e-4,
                    "axis={i} mv_scale={mv_scale:?} unjittered_px={unjittered_px} expected_px={expected_px}"
                );
            }
            assert_eq!(specular_mv_jitter_delta(prev_jitter, curr_jitter, mv_scale, false), [0.0, 0.0]);
        }
    }
}
