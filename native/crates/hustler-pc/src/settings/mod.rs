//! What the player set (`docs/PC_SYSTEM.md`, "Settings"): `settings.ini` beside the saves, and what comes of it.
//!
//! An option is one of three kinds. Most are the engine's: fields of its own settings, for which the console's version has no menu. They go into
//! every block of settings the engine is about to make current ([`applying`]), so that already the first one has them. Some are ours, and who hears
//! of those stands in [`tell`]. The rest are options of the program that ran this game before: there is nothing for them here yet. They stay in the
//! file as they are, and the log names those that would change something.
//!
//! The file is the player's: a key is only ever replaced in its line, when the player changes it here. An environment variable that says the same
//! wins over it.
mod file;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use larp_core::patience::Patience;
use larp_game::hooks::SettingsManager;
use larp_game::settings::{BLOCK_SIZE, Kind, Page, SETTINGS, ScreenEffect, Setting, TITLE_SIZES, Target, When, size, size_of, title_lists};

use crate::engine;

/// An option, and what the player wants of it.
struct Opt {
    def: &'static Setting,
    /// Which of its choices stands in the file; none: as the engine has it, or we.
    pick: Option<usize>,
    /// What an environment variable says.
    env: Option<f64>,
    /// What it is where nobody says anything ([`usual`]): the engine's own value as its first settings have it, or a better one.
    own: Option<f64>,
}

impl Opt {
    fn value(&self) -> Option<f64> {
        self.env.or_else(|| self.pick.map(|i| self.def.choices[i].value))
    }

    /// A value as the file would have it.
    fn text(&self, v: f64) -> String {
        match (self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4), self.def.target) {
            (Some(c), _) => c.text.into(),
            (None, Target::OutputSize { .. }) => {
                let (w, h) = size_of(v);
                format!("{w}x{h}")
            }
            _ => format!("{}", (v * 1000.0).round() / 1000.0),
        }
    }
}

struct State {
    path: PathBuf,
    /// Why nothing of what stands in the file counts.
    unread: Option<String>,
    opts: Vec<Opt>,
    /// The size of the pictures the engine makes, once its first settings are current.
    output: Option<(u32, u32)>,
    /// What of the engine's own the player changed, and the engine has not heard of.
    changed: Vec<&'static str>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- The file and the environment ---------------------------------------------------------------------------------------------------------

/// The choice of `of` with this text, or with this number; `Some(None)`: `default`; none: it has no such choice.
fn choice(of: &Setting, text: &str) -> Option<Option<usize>> {
    if text.eq_ignore_ascii_case("default") {
        return Some(None);
    }
    let by_text = of.choices.iter().position(|c| c.text.eq_ignore_ascii_case(text));
    let by_number = || text.parse::<f64>().ok().and_then(|n| of.choices.iter().position(|c| (c.value - n).abs() < 1e-4));
    by_text.or_else(by_number).map(Some)
}

/// A part of the whole: "75%", "0.75".
fn part(text: &str, from: f64, to: f64) -> Option<f64> {
    let part = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f64>().ok()? / 100.0,
        None => text.parse().ok()?,
    };
    (from..=to).contains(&part).then_some(part)
}

/// What the text of an option's environment variable means.
fn meant(of: &Setting, text: &str) -> Option<f64> {
    let text = text.trim();
    let word = text.to_ascii_lowercase();
    match of.target {
        // (Any rate, not only those of the menus.)
        Target::Field { .. } => text.parse::<u32>().ok().filter(|n| (1..=1000).contains(n)).map(f64::from),
        Target::DrawScale => part(text, 0.2, 1.5),
        Target::CrowdDensity | Target::TrafficDensity => part(text, 0.0, 1.5),
        Target::DisplayMode => match word.as_str() {
            "windowed" | "window" | "0" => Some(0.0),
            "borderless" | "borderless-fullscreen" | "borderless_fullscreen" | "fullscreen" | "exclusive" | "1" => Some(1.0),
            _ => None,
        },
        _ => match (choice(of, text).flatten(), word.as_str()) {
            (Some(i), _) => Some(of.choices[i].value),
            (None, "off" | "false" | "no") => Some(0.0),
            (None, "on" | "true" | "yes") => Some(1.0),
            _ => None,
        },
    }
}

fn environment(of: &Setting) -> Option<f64> {
    let name = of.env?;
    let text = std::env::var(name).ok()?;
    let value = meant(of, &text);
    if value.is_none() {
        tracing::warn!("settings: {name}={text} is nothing {} can be; the file counts", of.key);
    }
    value
}

/// The options as `file` has them. Of a key that stands there twice the last value counts that is one.
fn options(path: &Path, file: &file::File) -> Vec<Opt> {
    let mut opts: Vec<_> = SETTINGS.iter().map(|def| Opt { def, pick: None, env: environment(def), own: None }).collect();
    for line in file.strays() {
        tracing::warn!("settings: {} line {line}: no `key = value`", path.display());
    }
    for e in file.entries() {
        let at = format!("{} line {}", path.display(), e.line);
        let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) else {
            tracing::warn!("settings: {at}: nobody knows `{}`", e.key);
            continue;
        };
        match choice(o.def, e.value) {
            // (The size of the picture is given at the start of the program.)
            Some(pick) if o.def.at_launch() => {
                if pick.is_some() {
                    tracing::warn!("settings: {at}: {} is given by {}, not here", e.key, o.def.env.unwrap_or_default());
                }
            }
            Some(pick) => o.pick = pick,
            None => tracing::warn!("settings: {at}: {} is one of {}, not `{}`", e.key, file::values(o.def), e.value),
        }
    }
    opts
}

/// How long somebody else may have the file for himself.
const PATIENCE: Duration = Duration::from_secs(3);

fn read(path: &Path) -> std::io::Result<Option<String>> {
    match Patience::of(PATIENCE).with(|| larp_core::text::read(path)) {
        Ok(text) if text.contains('\0') => Err(std::io::Error::other("it has bytes that are no text")),
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts `text` in the place of the file, which still has to say `before` (nothing: there is none). Either all of it is there afterwards or nothing
/// has changed.
fn write(path: &Path, before: Option<&str>, text: &str) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let new = path.with_extension(format!("ini.{}.{}.new", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let mut file = std::fs::File::create_new(&new)?;
    let done = (|| {
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        Patience::of(PATIENCE).with(|| {
            if read(path)?.as_deref() != before {
                return Err(std::io::Error::other("somebody else changed it meanwhile"));
            }
            std::fs::rename(&new, path)
        })
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    done
}

/// Writes what is chosen for one option into the file. One after the other, and each what is chosen by then: of two changes in quick succession the last
/// one stands there.
fn keep_chosen(path: &Path, of: &'static Setting) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let pick = state().as_ref().and_then(|s| s.opts.iter().find(|o| o.def.key == of.key)?.pick);
    let kept = keep(path, of, pick.map_or("default", |i| of.choices[i].text));
    kept.map_err(|e| format!("it counts until the game ends; it is not kept: {e}"))
}

/// Writes a value for one option into the file, as it is by now.
fn keep(path: &Path, of: &Setting, value: &str) -> std::io::Result<()> {
    let before = read(path)?;
    let mut file = file::File::parse(&before.clone().unwrap_or_else(file::default_text));
    file.set(of.key, value, of.page);
    write(path, before.as_deref(), &file.text())
}

/// Reads the player's settings (a file with every option at its default is written if there is none) and tells everybody of ours. Once, before the
/// engine is changed.
pub fn load(path: PathBuf) {
    let mut unread = None;
    let text = match read(&path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            let text = file::default_text();
            if let Err(e) = write(&path, None, &text) {
                tracing::warn!("settings: {} is not written: {e}", path.display());
            }
            text
        }
        Err(e) => {
            tracing::warn!("settings: {} is not read, everything is as if nothing were set: {e}", path.display());
            unread = Some(format!("settings.ini was not read, and nothing in it counts until the next start: {e}"));
            String::new()
        }
    };
    let opts = options(&path, &file::File::parse(&text));
    let set = opts.iter().filter(|o| o.value().is_some());
    let (later, now): (Vec<_>, Vec<_>) = set.partition(|o| idle(o.def));
    let [now, later] = [now, later].map(|some| some.into_iter().filter_map(|o| Some((o.def.key, o.text(o.value()?)))).collect::<Vec<_>>());
    crate::session::settings(&path, &now, &later, opts.len());
    opts.iter().for_each(tell);
    *state() = Some(State { path, unread, opts, output: None, changed: Vec::new() });
}

/// What the player should know of the file.
pub(crate) fn trouble() -> Option<String> {
    state().as_ref()?.unread.clone()
}

// ---- What is ours -------------------------------------------------------------------------------------------------------------------------

/// Tells who has to know of an option that is not only a field of the engine's settings.
fn tell(o: &Opt) {
    let value = o.value();
    match o.def.target {
        // (The engine counts its time by the field; how long a frame really takes is the renderer's.)
        Target::Field { .. } if o.def.key == "frame_rate" => crate::render::frames::limit(value.map(|v| v.round() as u32)),
        // (Given to the driver at once where the device is there, else when it is made: see `render::reflex`.)
        Target::Reflex => crate::render::reflex::set_value(value),
        // (The frame generator changing may let NVAPI Reflex rest or take its mode back.)
        Target::FrameGenerator | Target::FrameGeneration => crate::render::reflex::rest(),
        Target::DisplayMode => crate::system::window::covers(value != Some(0.0)),
        Target::Hdr => crate::render::hdr::ask(value),
        Target::HdrTonemap { field } => crate::render::hdr::ask_word(field, value),
        Target::Sharpening => crate::render::sharpen::ask(value),
        Target::Sharpener => crate::render::sharpen::ask_filter(value),
        Target::TextureDetail => engine::leave_out_levels(value.unwrap_or(0.0) as u32),
        Target::FirstPerson => engine::first_person::set(value == Some(1.0)),
        Target::FirstPersonFov => engine::view_angle::set(value.map(|v| v as f32).filter(|&v| v > 0.0)),
        Target::CrowdDensity => engine::crowds::set_people(value.map(|v| v as f32)),
        Target::TrafficDensity => engine::crowds::set_cars(value.map(|v| v as f32)),
        Target::ScreenEffect(effect) => engine::effects::keep(effect, value != Some(0.0)),
        Target::RainFix => engine::rain::set(value.map(|v| v != 0.0)),
        Target::ExitGameMenu => engine::exit_game::set(value != Some(0.0)),
        Target::ReflectionRays => engine::reflections::ask(value),
        // (Beer RR composes at read time in `effective`; nothing's file value is rewritten for it.)
        Target::BeerRr if value == Some(1.0) => tracing::info!(
            "settings: beer_rr = on: effective upscaler = dlss, ray_reconstruction = on, rr_raw = on, rr_rt_blend = off, \
             rt_ultra = on (kept if already on, crisp if off); reflections are traced at the size that is drawn \
             (every ray unless reflection_rays = game), and Super Resolution is unchanged where Ray \
             Reconstruction is unavailable"
        ),
        Target::GraphicsPreset => match value {
            Some(1.0) => apply_preset("ps5-pro"),
            Some(2.0) => apply_preset("series-x"),
            Some(3.0) => apply_preset("series-s"),
            _ => {}
        },
        _ => {}
    }
}

// ---- Console graphics presets -----------------------------------------------------------------------------------------------------------
//
// Ported from LarpSandwich_Native's built-in "PS5 Pro", "Series X" and "Series S" presets
// (launcher/LarpSandwich-Launcher.ps1, $GfxPresets). Their launcher fields map to the engine settings the
// launcher itself writes into settings.ini (Sync-TitleSettingsIni), which is the mapping used below:
//   GfxBvh -> bvh_quality, GfxDecals -> decal_quality, GfxDirShadows -> directional_shadow_quality,
//   GfxGi -> global_illumination_quality, GfxGrassLod -> grass_lod, GfxGrassShadows -> shadow_grass_shadows,
//   GfxImposters -> imposter_quality, GfxLighting -> lighting_quality, GfxLocalShadows -> local_shadow_quality,
//   GfxLodScale -> lod_scale, GfxMirrors -> mirror_quality, GfxParticles -> particle_quality,
//   GfxPartShadows -> shadow_particle_shadows, GfxPom -> pom_quality, GfxReflections -> reflection_quality,
//   GfxRtDirShadows -> rt_directional_shadows, GfxRtLocalShadows -> rt_local_shadows,
//   GfxRtLodLights -> rt_lod_light_shadows (their PlainRows), GfxSoftShadows -> shadow_soft_shadows,
//   GfxSss -> subsurface_scatter_quality, GfxTessellation -> tessellation, GfxTexStreaming -> texture_streaming_quality,
//   GfxTrees -> tree_quality, GfxTreeTess -> tree_tessellation_enabled, GfxVolumetrics -> volumetrics_quality,
//   GfxWaterQuality -> water_quality, GfxWaterTess -> water_tessellation_quality,
//   GfxWaterWaves -> water_surface_wave_sim_quality.
// UpscalerScale maps through their Convert-LauncherScaleToIni to upscaler_mode (quality -> quality,
// balanced -> balanced). DlssPreset has no equivalent here: there is no DLSS-model setting (render::dlss
// hints the split-default K/M/L models; LARP_DLSS_PRESET is read only by larp-gpu's dlss), and all three
// presets carry "default" (auto) anyway, so it is skipped and named in the applied line. Console maps to
// the engine's start-time model only: PS5 Pro rides on Console = "series-x" in Sandwich too, so it is a
// settings bundle on Series X, not a third model; a preset whose console differs from this run's
// LARP_CONSOLE (see start::game) logs that the model changes at the next start. Env is empty in all
// three presets, so no environment entries are applied. Their PresetIniOff / GfxPresetIniKeys sweep is
// kept (INI_SWEEP below: keys a preset does not name go back to default, vrs_enabled off), so a preset
// taken after another does not leave the other's ini tweaks standing; their PresetFreeKeys
// (rt_dynamic_shadows, motion_blur, manual_mip_bias, depth_of_field, vignette) are never touched.

/// One ported preset: its menu name, the console it was made for, and the settings it sets, ours first
/// (the Gfx rows and UpscalerScale), then its Ini keys.
struct PresetDef {
    name: &'static str,
    console: &'static str,
    sets: &'static [(&'static str, &'static str)],
}

/// Feroz's PS5 Pro V2 preset, on the Series X console.
const PS5_PRO: PresetDef = PresetDef {
    name: "ps5-pro",
    console: "series-x",
    sets: &[
        ("bvh_quality", "ultra"),
        ("decal_quality", "default"),
        ("directional_shadow_quality", "high"),
        ("global_illumination_quality", "high"),
        ("grass_lod", "default"),
        ("shadow_grass_shadows", "medium"),
        ("imposter_quality", "default"),
        ("lighting_quality", "medium"),
        ("local_shadow_quality", "high"),
        ("lod_scale", "default"),
        ("mirror_quality", "high"),
        ("particle_quality", "default"),
        ("shadow_particle_shadows", "default"),
        ("pom_quality", "default"),
        ("reflection_quality", "low"),
        ("rt_directional_shadows", "default"),
        ("rt_local_shadows", "default"),
        ("rt_lod_light_shadows", "on"),
        ("shadow_soft_shadows", "low"),
        ("subsurface_scatter_quality", "default"),
        ("tessellation", "high"),
        ("texture_streaming_quality", "medium"),
        ("tree_quality", "medium"),
        ("tree_tessellation_enabled", "off"),
        ("volumetrics_quality", "default"),
        ("water_quality", "default"),
        ("water_tessellation_quality", "default"),
        ("water_surface_wave_sim_quality", "high"),
        ("upscaler_mode", "quality"),
        ("decoration_resolution_shift", "0"),
        ("hair_gpu_memory_budget", "high"),
        ("hair_simulation_quality", "high"),
        ("lens_flares_screen_res_div_exponent", "2"),
        ("shadow_alpha_shadow_quality", "high"),
        ("shadow_alpha_tinted_shadows", "on"),
        ("texture_quality", "high"),
        ("timecycle_quality", "medium"),
        ("vehicle_hd_count", "2"),
        ("vehicle_max_texture_quality", "ultra"),
        ("volumetrics_lighting_quality", "medium"),
        ("water_lighting_quality", "high"),
        ("water_reflection_ssr", "on"),
        ("water_simulation_quality", "high"),
        ("weapon_max_texture_quality", "medium"),
    ],
};

/// The game's own Series X settings: every Gfx row at default, DLSS Quality.
const SERIES_X: PresetDef = PresetDef {
    name: "series-x",
    console: "series-x",
    sets: &[
        ("bvh_quality", "default"),
        ("decal_quality", "default"),
        ("directional_shadow_quality", "default"),
        ("global_illumination_quality", "default"),
        ("grass_lod", "default"),
        ("shadow_grass_shadows", "default"),
        ("imposter_quality", "default"),
        ("lighting_quality", "default"),
        ("local_shadow_quality", "default"),
        ("lod_scale", "default"),
        ("mirror_quality", "default"),
        ("particle_quality", "default"),
        ("shadow_particle_shadows", "default"),
        ("pom_quality", "default"),
        ("reflection_quality", "default"),
        ("rt_directional_shadows", "default"),
        ("rt_local_shadows", "default"),
        ("rt_lod_light_shadows", "default"),
        ("shadow_soft_shadows", "default"),
        ("subsurface_scatter_quality", "default"),
        ("tessellation", "default"),
        ("texture_streaming_quality", "default"),
        ("tree_quality", "default"),
        ("tree_tessellation_enabled", "off"),
        ("volumetrics_quality", "default"),
        ("water_quality", "default"),
        ("water_tessellation_quality", "default"),
        ("water_surface_wave_sim_quality", "default"),
        ("upscaler_mode", "quality"),
    ],
};

/// The game's own Series S settings: every Gfx row at default, DLSS Balanced.
const SERIES_S: PresetDef = PresetDef {
    name: "series-s",
    console: "series-s",
    sets: &[
        ("bvh_quality", "default"),
        ("decal_quality", "default"),
        ("directional_shadow_quality", "default"),
        ("global_illumination_quality", "default"),
        ("grass_lod", "default"),
        ("shadow_grass_shadows", "default"),
        ("imposter_quality", "default"),
        ("lighting_quality", "default"),
        ("local_shadow_quality", "default"),
        ("lod_scale", "default"),
        ("mirror_quality", "default"),
        ("particle_quality", "default"),
        ("shadow_particle_shadows", "default"),
        ("pom_quality", "default"),
        ("reflection_quality", "default"),
        ("rt_directional_shadows", "default"),
        ("rt_local_shadows", "default"),
        ("rt_lod_light_shadows", "default"),
        ("shadow_soft_shadows", "default"),
        ("subsurface_scatter_quality", "default"),
        ("tessellation", "default"),
        ("texture_streaming_quality", "default"),
        ("tree_quality", "default"),
        ("tree_tessellation_enabled", "off"),
        ("volumetrics_quality", "default"),
        ("water_quality", "default"),
        ("water_tessellation_quality", "default"),
        ("water_surface_wave_sim_quality", "default"),
        ("upscaler_mode", "balanced"),
    ],
};

const PRESETS: &[PresetDef] = &[PS5_PRO, SERIES_X, SERIES_S];

/// The ini keys a preset change rewrites even where the preset does not name them (their
/// $GfxPresetIniKeys): the preset's value where it has one, else default; vrs_enabled off ($PresetIniOff).
const INI_SWEEP: &[&str] = &[
    "texture_detail", "tex_lod_scale_global", "ped_max_texture_quality", "ped_prop_max_texture_quality",
    "vehicle_max_texture_quality", "vehicle_hd_count", "weapon_max_texture_quality", "volumetrics_lighting_quality",
    "volumetrics_raymarch_resolution_unclamped", "water_lighting_quality", "water_simulation_quality",
    "water_reflection_ssr", "shadow_alpha_shadow_quality", "shadow_alpha_tinted_shadows", "ssro_sample_count",
    "water_reflection_res_x", "water_reflection_res_y", "shadow_long_shadows", "directional_screen_space_shadow_quality",
    "world_height_shadow_quality", "fur_display_quality", "hair_gpu_memory_budget", "hair_simulation_quality",
    "deepsurface_quality", "alpha_transmission", "vrs_enabled", "map_msaa", "timecycle_quality", "texture_quality",
    "async_compute_enabled", "damage_models_enabled", "decoration_resolution_shift", "lens_flares_screen_res_div_exponent",
    "small_cull_threshold", "max_tex_upgrades_per_frame", "graphics_quality_preset",
];

/// Everything a preset sets, in order: its own settings, then the sweep keys it does not name reset.
fn preset_sets(name: &str) -> Option<Vec<(&'static str, &'static str)>> {
    let preset = PRESETS.iter().find(|p| p.name == name)?;
    let mut sets: Vec<(&'static str, &'static str)> = preset.sets.to_vec();
    for &key in INI_SWEEP {
        if !sets.iter().any(|&(k, _)| k == key) {
            sets.push((key, if key == "vrs_enabled" { "off" } else { "default" }));
        }
    }
    Some(sets)
}

/// Writes one ini-only key into the settings file, as a stray the title still reads. None of the three
/// presets needs it today (every ini key they name is a SETTINGS entry here); it is the path for one
/// that is not.
fn keep_stray(path: &Path, key: &str, value: &str) -> Result<(), String> {
    let before = read(path).map_err(|e| format!("it is not kept: {e}"))?;
    let mut file = file::File::parse(&before.clone().unwrap_or_else(file::default_text));
    file.set(key, value, Page::Untested);
    write(path, before.as_deref(), &file.text()).map_err(|e| format!("it is not kept: {e}"))
}

/// Applies a graphics preset as if each of its settings were chosen in the menu: the same path
/// ([`choose`], so the file, the live tell and the engine's changed list all agree), except that a
/// setting the environment fixes is skipped and named once below rather than failing the preset.
/// Called from [`tell`] when the preset is chosen; at load the settings the preset applied already
/// stand in the file, so there is nothing to apply again.
fn apply_preset(name: &str) {
    let Some(preset) = PRESETS.iter().find(|p| p.name == name) else { return };
    if state().as_ref().is_none() {
        tracing::info!("settings: graphics_preset = {name}: the settings it applied stand in the file");
        return;
    }
    // (The console model is settled at start, in start::game: only series-s is the small one.)
    let current = match std::env::var("LARP_CONSOLE") {
        Ok(which) if which.trim().eq_ignore_ascii_case("series-s") => "series-s",
        _ => "series-x",
    };
    if preset.console != current {
        if preset.console == "series-s" {
            tracing::info!(
                "settings: graphics_preset = {name}: the Series S settings apply now, but this run is Series X; \
                 the Series S console takes effect at the next start (LARP_CONSOLE=series-s: play.ps1 -Series s, or the environment)"
            );
        } else {
            tracing::info!(
                "settings: graphics_preset = {name}: the Series X settings apply now, but this run is Series S; \
                 the Series X console takes effect at the next start (no LARP_CONSOLE=series-s: play.ps1, or the environment)"
            );
        }
    }
    let path = state().as_ref().map(|s| s.path.clone()).unwrap_or_default();
    let (mut applied, mut strays, mut skipped) = (0usize, 0usize, Vec::new());
    for (key, text) in preset_sets(name).unwrap_or_default() {
        match SETTINGS.iter().find(|d| d.key == key) {
            Some(def) => match choice(def, text) {
                Some(pick) => match choose(key, pick) {
                    Ok(()) => applied += 1,
                    Err(why) if why.contains("in the environment") => skipped.push(key),
                    Err(why) => tracing::warn!("settings: graphics_preset = {name}: {key} = {text}: {why}"),
                },
                None => tracing::warn!("settings: graphics_preset = {name}: {key} = {text}: no such choice here"),
            },
            None => match keep_stray(&path, key, text) {
                Ok(()) => strays += 1,
                Err(why) => tracing::warn!("settings: graphics_preset = {name}: {key} = {text}: {why}"),
            },
        }
    }
    let skipped = if skipped.is_empty() {
        String::new()
    } else {
        format!("; skipped, set by the environment: {}", skipped.join(", "))
    };
    tracing::info!(
        "settings: graphics_preset = {name}: {applied} settings applied, {strays} ini-only keys written; \
         its DLSS model preset skipped (these presets carry the default, and there is no DLSS-model setting here){skipped}"
    );
}

/// What the player wants of one thing: what an environment variable says where there is one, else what stands in the file; none where nothing
/// is set, or the settings are not loaded yet. Beer RR (`beer_rr = on`) composes here, at read time only (see [`effective`]): the file's own
/// values for the keys it composes are left as the player set them.
pub(crate) fn wanted(target: Target) -> Option<f64> {
    let guard = state();
    effective(&guard.as_ref()?.opts, target)
}

/// One thing's effective value among `opts`. While Beer RR is on: upscaler DLSS, Ray Reconstruction on, raw reflections on, the RR/RT blend
/// off, and ray tracing quality on (kept where it already was on, crisp where it was off). While it is off, every key is as the player set it,
/// and what the player left alone is [`best`].
fn effective(opts: &[Opt], target: Target) -> Option<f64> {
    let raw = |t: Target| opts.iter().find(|o| o.def.target == t).and_then(Opt::value);
    // (The aim and speed vignette follows the plain vignette where the player has not said
    // either way about it: `vignette = off` alone leaves the darkening that comes on at
    // speed — the black band at the bottom of the picture while driving — where turning
    // Vignette off is expected to take every darkening of the edges with it. An explicit
    // `aim_vignette` stands either way. After larp-more-better's `aim_vignette_enabled`.)
    if target == Target::ScreenEffect(ScreenEffect::AimVignette)
        && let None = raw(target)
    {
        return raw(Target::ScreenEffect(ScreenEffect::Vignette));
    }
    if raw(Target::BeerRr) == Some(1.0) {
        match target {
            Target::Upscaler | Target::RayReconstruction | Target::RrRaw | Target::RtUltra => return Some(1.0),
            Target::RrRtBlend => return Some(0.0),
            _ => {}
        }
    }
    raw(target).or_else(|| best(opts, target))
}

/// What makes the best picture, where the player said nothing: DLSS (the title's own upscaler stays where the card has none), Ray Reconstruction
/// with it, and the reflections as they were traced, at the size that is drawn.
fn best(opts: &[Opt], target: Target) -> Option<f64> {
    match target {
        Target::Upscaler | Target::RrRaw => Some(1.0),
        Target::RayReconstruction => (effective(opts, Target::Upscaler) == Some(1.0)).then_some(1.0),
        _ => None,
    }
}

/// Whether one of the engine's effects of the screen stays.
pub fn screen_effect_kept(effect: ScreenEffect) -> bool {
    wanted(Target::ScreenEffect(effect)) != Some(0.0)
}

/// The size of the picture if it is given: the engine has a list of them, and of another size the largest of those in it is taken.
pub fn output() -> Option<(u32, u32)> {
    let guard = state();
    let given = guard.as_ref()?.opts.iter().find(|o| o.def.at_launch())?.value()?;
    let (w, h) = size_of(given);
    Some(listed(w, h))
}

fn listed(w: u32, h: u32) -> (u32, u32) {
    let fits = TITLE_SIZES.iter().copied().filter(|&(lw, lh)| lw <= w && lh <= h);
    fits.max_by_key(|&(lw, lh)| u64::from(lw) * u64::from(lh)).unwrap_or((1280, 720))
}

/// Whether the figures of how the game runs are on the left side, and how large they are.
pub(crate) fn panel_left() -> bool {
    wanted(Target::PanelSide) == Some(0.0)
}

pub(crate) fn panel_scale() -> f32 {
    wanted(Target::PanelScale).map_or(1.0, |v| v.clamp(0.25, 4.0) as f32)
}

/// An option as a menu shows it.
pub(crate) struct Shown {
    pub(crate) def: &'static Setting,
    /// What it is if nothing is chosen, if that is known.
    pub(crate) usual: String,
    pub(crate) pick: Option<usize>,
    /// An environment variable says it: the value, and which.
    pub(crate) fixed: Option<(String, &'static str)>,
}

/// All options that do something here and can be chosen while the game runs.
pub(crate) fn shown() -> Vec<Shown> {
    let guard = state();
    let there = |o: &&Opt| !(o.def.at_launch() || o.def.ini_only() || idle(o.def));
    let all = guard.iter().flat_map(|s| &s.opts).filter(there).map(|o| Shown {
        def: o.def,
        usual: o.def.target.layer_default().map(str::to_owned).or_else(|| o.own.map(|v| o.text(v))).unwrap_or_default(),
        pick: o.pick,
        fixed: o.env.map(|v| (o.text(v), o.def.env.unwrap_or_default())),
    });
    all.collect()
}

/// This program has nothing for it to change (yet).
fn idle(of: &Setting) -> bool {
    use Target::*;
    let later = [FrameWarp, NeuralRendering, NeuralRenderingScale];
    // (The engine makes all its pictures anew for `scaling_mode`, in the sizes they had: its own upscaler has the say, see `crate::scale`.)
    // (`ray_reconstruction` and Beer RR do something now: with DLSS wanted, the guide decode, the title's camera
    // and the masks are handed to NGX Ray Reconstruction at a dispatch, in `render::dlss`, falling back to Super
    // Resolution where anything is missing (its specular hit-distance snapshot is not ported; see `render::dlss`
    // there). With raw reflections effectively on, the title's reflections are traced at the size that is drawn
    // (`engine::reflections`, gated here by `reflection_rays`). Beer RR's composite counts at read time in
    // `effective`, which is what `render::dlss` asks for.)
    // (`frame_generation`/`frame_generator` do something now: with
    // `frame_generator = dlss` or `skodar` Streamline's frame generation runs over
    // DLSS's depth and motion vectors, at the count `frame_generation`
    // asks for, read at every present (`render::skodar`); with `xess`,
    // Intel's swap chain stands in for the window's and counts at once
    // (`render::xess`) unless Skodar started this run. Choosing Skodar
    // while the game runs is kept for the next start, as Streamline has
    // to be in before the device is made; see `choose`.)
    later.contains(&of.target) || ["sync_interval", "scaling_mode"].contains(&of.key)
}

/// The player chooses for an option: one of its choices, or none. It counts at once where that is possible; the file keeps it. An error says why it
/// does not, or that it only counts until the game ends.
pub(crate) fn choose(key: &str, pick: Option<usize>) -> Result<(), String> {
    let (path, def) = take(key, pick)?;
    keep_chosen(&path, def)
}

/// An option gets another value until the game ends, as the file would name it. (For scenes.)
pub(crate) fn try_out(key: &str, value: &str) -> Result<(), String> {
    take(key, named(key, value)?).map(|_| ())
}

/// The choice of an option that the file would name so (none: its default).
pub(crate) fn named(key: &str, value: &str) -> Result<Option<usize>, String> {
    let pick = SETTINGS.iter().find(|def| def.key == key).and_then(|def| choice(def, value));
    pick.ok_or_else(|| format!("no setting is {key} = {value}"))
}

/// The choice counts, as far as that is possible at once. The file, and the option it is.
fn take(key: &str, pick: Option<usize>) -> Result<(PathBuf, &'static Setting), String> {
    let mut guard = state();
    let s = guard.as_mut().ok_or("there are no settings")?;
    let o = s.opts.iter_mut().find(|o| o.def.key == key).ok_or("nobody knows it")?;
    if let Some(by) = o.def.env.filter(|_| o.env.is_some()) {
        return Err(format!("{by} in the environment says it"));
    }
    if pick.is_some_and(|i| i >= o.def.choices.len()) {
        return Err("it has no such choice".into());
    }
    // (XeSS FG is not there where its library is not: refused here, before the choice is taken. The
    // asking loads the library once, as `render::xess` says.)
    if o.def.target == Target::FrameGenerator && pick.is_some_and(|i| o.def.choices[i].value == crate::render::xess::GENERATOR_XESS) {
        if let Some(why) = crate::render::xess::why_not() {
            return Err(format!("it cannot make them here: {why}"));
        }
    }
    o.pick = pick;
    let def = o.def;
    tracing::info!("settings: {key} = {}", pick.map_or("default", |i| def.choices[i].text));
    if def.target == Target::FrameGenerator
        && pick.is_some_and(|i| def.choices[i].value == crate::render::xess::GENERATOR_XESS)
        && crate::render::skodar::capturing()
    {
        tracing::info!(
            "settings: frame_generator = xess: Skodar's Streamline is in before the graphics device in this run, so this takes effect at the next start"
        );
    }
    if def.target.in_block() && !matches!(def.when, When::Start(_)) {
        s.changed.push(def.key);
        CHANGED.store(true, Release);
    }
    // (Told with the lock let go: a preset's tell chooses its bundle's settings, which take it again.)
    let told = Opt { def, pick: o.pick, env: o.env, own: o.own };
    let path = s.path.clone();
    drop(guard);
    if matches!(def.target, Target::FrameGenerator | Target::FrameGeneration) && crate::render::skodar::asked() && !crate::render::skodar::ready() {
        tracing::info!(
            "settings: DLSS frame generation: Streamline must go in before the graphics device is made, so this takes effect at the next start"
        );
    }
    tell(&told);
    Ok((path, def))
}

/// The player looks through the eyes of the person played, or does not any more; the file keeps it.
pub fn change_first_person() {
    let on = !engine::first_person::on();
    engine::first_person::set(on);
    let path = state().as_mut().and_then(|s| {
        let o = s.opts.iter_mut().find(|o| o.def.target == Target::FirstPerson)?;
        o.pick = choice(o.def, if on { "on" } else { "off" }).flatten();
        Some((s.path.clone(), o.def))
    });
    let Some((path, def)) = path else { return };
    // (Whoever presses the key is the thread the game runs on, and a disk may take its time.)
    let written = move || match keep_chosen(&path, def) {
        Ok(()) => tracing::info!("settings: {} = {}", def.key, if on { "on" } else { "off" }),
        Err(why) => tracing::warn!("settings: {} = {}: {why}", def.key, if on { "on" } else { "off" }),
    };
    if let Err(e) = std::thread::Builder::new().name("pc-settings".into()).spawn(written) {
        tracing::warn!("settings: what was changed is not kept: {e}");
    }
}

// ---- The engine's own ---------------------------------------------------------------------------------------------------------------------

/// A block of the engine's settings.
#[derive(Clone, Copy)]
struct Block(*mut u8);

impl Block {
    /// # Safety
    /// It is a block of the engine's, which nobody else is at, and has a field of `kind` at `at`.
    unsafe fn get(self, at: usize, kind: Kind) -> f64 {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => f64::from(at.read()),
                Kind::U32 => f64::from(at.cast::<u32>().read_unaligned()),
                Kind::I32 => f64::from(at.cast::<i32>().read_unaligned()),
                Kind::F32 => f64::from(at.cast::<f32>().read_unaligned()),
            }
        }
    }

    /// # Safety
    /// As for [`Self::get`].
    unsafe fn put(self, at: usize, kind: Kind, v: f64) {
        // SAFETY: by contract.
        unsafe {
            let at = self.0.add(at);
            match kind {
                Kind::Bool => at.write((v != 0.0).into()),
                Kind::U32 => at.cast::<u32>().write_unaligned(v as u32),
                Kind::I32 => at.cast::<i32>().write_unaligned(v as i32),
                Kind::F32 => at.cast::<f32>().write_unaligned(v as f32),
            }
        }
    }

    /// The value of an option; none: it is not one of the engine's.
    ///
    /// # Safety
    /// As for [`Self::get`]: the fields are those of the table.
    unsafe fn has(self, target: Target) -> Option<f64> {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => Some(self.get(at, kind)),
                Target::OutputSize { width_at, height_at } => Some(size(self.get(width_at, Kind::U32) as u32, self.get(height_at, Kind::U32) as u32)),
                _ => None,
            }
        }
    }

    /// # Safety
    /// As for [`Self::has`].
    unsafe fn takes(self, target: Target, v: f64) {
        // SAFETY: by contract.
        unsafe {
            match target {
                Target::Field { at, kind } => self.put(at, kind, v),
                Target::OutputSize { width_at, height_at } => {
                    let (w, h) = size_of(v);
                    self.put(width_at, Kind::U32, w.into());
                    self.put(height_at, Kind::U32, h.into());
                }
                _ => {}
            }
        }
    }
}

/// What the option for how far things are drawn makes of the engine's own value of a field; none: it does not concern this one.
fn at_distance(key: &str, own: f64, scale: f64) -> Option<f64> {
    Some(match key {
        "lod_scale" if own > 0.0 => (own * scale).clamp(0.15, 4.0),
        "grass_lod" if own > 0.0 => (own * scale).clamp(0.1, 4.0),
        // (From which size on something is left out: it goes the other way, and only things closer than usual are.)
        "small_cull_threshold" if scale < 1.0 && own > 0.0 => (own / scale).min(4.0),
        "small_cull_threshold" if scale < 1.0 => ((1.0 - scale) * 2.5).clamp(0.0, 4.0),
        _ => return None,
    })
}

/// What an option of the engine's is where nobody says anything: its own value, or a better one if a card with so many bytes has the room.
fn usual(key: &str, own: f64, card: u64) -> f64 {
    // (What is sold as 16 GB.)
    const LARGE: u64 = 15 << 30;
    match key {
        // Trees far off are pictures of trees. With `ultra` their leaves and twigs are finer: 465 MB on the card, and no time that could be measured.
        "imposter_quality" if card >= LARGE => own.max(3.0),
        _ => own,
    }
}

/// The engine is about to make these settings current: the player's go in. What there is to say, the first time.
///
/// # Safety
/// `block` is a block of the engine's settings, and nobody else is at it.
unsafe fn applying(s: &mut State, block: Block) -> Option<String> {
    let first = s.output.is_none();
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let card = crate::render::card_memory();
    let mut ours = Vec::new();
    // SAFETY: by contract; the places of the fields are the table's.
    unsafe {
        for o in &mut s.opts {
            let Some(was) = block.has(o.def.target) else { continue };
            let usual = usual(o.def.key, was, card);
            let own = *o.own.get_or_insert(usual);
            let now = o.value().or_else(|| at_distance(o.def.key, own, scale?)).or_else(|| (usual != was).then_some(usual));
            if let Some(v) = now {
                block.takes(o.def.target, v);
                ours.push(format!("{} = {} (it had {})", o.def.key, o.text(v), o.text(was)));
            }
        }
        // The size of the picture is settled once: the engine makes its pictures once.
        if let Some(o) = s.opts.iter().find(|o| o.def.at_launch()) {
            let (w, h) = size_of(block.has(o.def.target).unwrap_or_default());
            let (w, h) = *s.output.get_or_insert(if title_lists(w, h) { (w, h) } else { listed(w, h) });
            block.takes(o.def.target, size(w, h));
            interface(block, (w, h));
            ours.push(format!("the picture is {w}x{h}"));
        }
    }
    first.then(|| ours.join(", "))
}

/// The engine can draw its interface into a picture of its own over the other one. It is to have one of 3840x2160 unless the picture is as large
/// itself: the memory for both is measured for that ([`engine::budget`]).
///
/// # Safety
/// As for [`applying`].
unsafe fn interface(block: Block, output: (u32, u32)) {
    const OWN: usize = 0x638;
    const WIDTH: usize = 0x63C;
    const HEIGHT: usize = 0x640;
    // SAFETY: by contract; read in the engine's code.
    unsafe {
        if output == (3840, 2160) {
            block.put(OWN, Kind::Bool, 0.0);
        } else {
            block.put(OWN, Kind::Bool, 1.0);
            block.put(WIDTH, Kind::U32, 3840.0);
            block.put(HEIGHT, Kind::U32, 2160.0);
        }
    }
}

static BASE: OnceLock<usize> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

extern "system" fn apply(manager: usize, block: *mut u8, flag: u32) -> u64 {
    let told = state().as_mut().map(|s| {
        let given = s.opts.iter().any(|o| o.def.at_launch() && o.value().is_some());
        // SAFETY: the engine's settings, which it is about to copy.
        let said = unsafe { applying(s, Block(block)) };
        (said, s.output.filter(|_| !given))
    });
    if let Some((Some(said), output)) = told {
        tracing::info!("settings: the engine's first ones: {said}");
        // (A size it kept itself is not known before.)
        if let (Some((w, h)), Some(&base)) = (output, BASE.get()) {
            // SAFETY: the program of this build, which makes its pictures after this.
            if let Err(why) = unsafe { engine::budget::fit(base, w, h) } {
                tracing::error!("{why}");
            }
        }
    }
    // SAFETY: the engine's function, with its own arguments.
    unsafe {
        let original: extern "system" fn(usize, *mut u8, u32) -> u64 = std::mem::transmute(ORIGINAL.load(Relaxed));
        original(manager, block, flag)
    }
}

/// Something waits for the engine to hear of it.
static CHANGED: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicUsize = AtomicUsize::new(0);
/// So much memory of the card's may be in pictures the engine gave up for the change before when it hears of the next: a change may have it make
/// all of them anew, and there is not room for many sets of them.
pub(crate) const GIVEN_UP: u64 = 512 << 20;
/// What the option for how far things are drawn changes ([`at_distance`]).
const BY_DISTANCE: [&str; 3] = ["lod_scale", "grass_lod", "small_cull_threshold"];

/// Puts what the player changed into a copy of the engine's settings. What it was, for the log.
///
/// # Safety
/// As for [`applying`].
unsafe fn changing(s: &mut State, block: Block) -> String {
    let changed = std::mem::take(&mut s.changed);
    let farther = changed.contains(&"draw_scale");
    let scale = s.opts.iter().find(|o| o.def.target == Target::DrawScale).and_then(Opt::value);
    let mut given = Vec::new();
    for o in &s.opts {
        let key = o.def.key;
        let Some(own) = o.own.filter(|_| changed.contains(&key) || (farther && BY_DISTANCE.contains(&key))) else { continue };
        let v = o.value().or_else(|| at_distance(key, own, scale?)).unwrap_or(own);
        // SAFETY: by contract.
        unsafe { block.takes(o.def.target, v) };
        given.push(format!("{key} = {}", o.text(v)));
    }
    given.join(", ")
}

/// The engine asks once a frame whether its settings want something done. What the player changed meanwhile goes to it then, the way its own menus
/// would change it: a copy of what is current with the new values in it, given to its function for that. It makes them current when it is time.
extern "system" fn asked(manager: usize) -> u64 {
    if CHANGED.load(Acquire)
        && crate::render::pictures_given_up() < GIVEN_UP
        && let Some(m) = engine::places().ok().and_then(|places| places.settings.as_ref())
    {
        // SAFETY: the engine's keeper of its settings, on the thread that looks after them.
        unsafe { hand_over(manager, m) };
    }
    // SAFETY: the engine's function, with its own argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(ASKED.load(Relaxed)) };
    original(manager)
}

/// # Safety
/// `manager` is the engine's keeper of its settings, as `m` has it, and nobody else is at it.
unsafe fn hand_over(manager: usize, m: &SettingsManager) {
    // SAFETY: by contract.
    let waits = [m.pending_flag_at, m.restart_flag_at].iter().any(|at| unsafe { ((manager + at) as *const u8).read() } != 0);
    if waits {
        // (It is still at the change before: with the next frame, then.)
        return;
    }
    let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
    let block = copy.as_mut_ptr().cast::<u8>();
    let given = {
        let mut guard = state();
        let Some(s) = guard.as_mut() else { return };
        CHANGED.store(false, Relaxed);
        // SAFETY: as many bytes on both sides; the copy is ours alone.
        unsafe {
            std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block, BLOCK_SIZE);
            changing(s, Block(block))
        }
    };
    if given.is_empty() {
        return;
    }
    // SAFETY: the function in the keeper's own table; it copies the block.
    let took = unsafe {
        let table = (manager as *const usize).read();
        let take: extern "system" fn(usize, *const u8) -> u8 = std::mem::transmute(((table + m.set_slot) as *const usize).read());
        take(manager, block) & 1 != 0
    };
    tracing::info!("settings: the engine {}: {given}", if took { "changes" } else { "has already" });
}

/// Puts [`applying`] before the engine's own function that makes settings current, and [`asked`] before the one that says whether there are new ones.
///
/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet; [`load`] was called.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let _ = BASE.set(base);
    let manager = engine::places()?.settings.as_ref().ok_or("the engine: its settings are not in the table for this build")?;
    let f = &manager.apply;
    // SAFETY: by contract; the bytes are compared.
    unsafe {
        if let Some((w, h)) = output() {
            engine::budget::fit(base, w, h)?;
        }
        let ours = [(f, apply as *const () as usize, &ORIGINAL), (&manager.needs_update, asked as *const () as usize, &ASKED)];
        for (f, ours, original) in ours {
            larp_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, original).map_err(|e| format!("settings: the engine's at +{:#x}: {e}", f.rva))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use larp_game::settings::BLOCK_SIZE;

    use super::*;
    use std::os::windows::fs::OpenOptionsExt as _;

    fn opts(text: &str) -> Vec<Opt> {
        let mut all = options(Path::new("settings.ini"), &file::File::parse(text));
        // (Whoever runs the tests may have some of the variables.)
        all.iter_mut().for_each(|o| o.env = None);
        all
    }

    fn opt<'a>(all: &'a mut [Opt], key: &str) -> &'a mut Opt {
        all.iter_mut().find(|o| o.def.key == key).unwrap()
    }

    fn setting(key: &str) -> &'static Setting {
        SETTINGS.iter().find(|s| s.key == key).unwrap()
    }

    #[test]
    fn the_last_good_value_counts_and_the_environment_before_it() {
        let mut all = opts("[picture]\nframe_rate = 30\nframe_rate = 40\nframe_rate = 45\nvignette = OFF\nvignette = typo\nheat_haze = off\nheat_haze = default\nwho = 1\nstray\n");
        assert_eq!(opt(&mut all, "frame_rate").value(), Some(40.0));
        assert_eq!((opt(&mut all, "vignette").value(), opt(&mut all, "heat_haze").value()), (Some(0.0), None));
        let rate = opt(&mut all, "frame_rate");
        rate.env = Some(144.0);
        assert_eq!((rate.value(), rate.text(144.0), rate.text(40.0)), (Some(144.0), "144".into(), "40".into()));
    }

    #[test]
    fn a_variable_may_say_it_in_its_own_words() {
        let all = [
            ("frame_rate", "144", Some(144.0)),
            ("frame_rate", "0", None),
            ("frame_rate", "fast", None),
            ("traffic_density", "75%", Some(0.75)),
            ("traffic_density", "0.5", Some(0.5)),
            ("traffic_density", "9", None),
            ("display_mode", " Windowed ", Some(0.0)),
            ("display_mode", "fullscreen", Some(1.0)),
            ("resolution", "2560x1440", Some(size(2560, 1440))),
            ("resolution", "2560x1441", None),
            ("hdr", "true", Some(1.0)),
            ("beer_rr", "on", Some(1.0)),
            ("rr_raw", "1", Some(1.0)),
            ("rr_rt_blend", "off", Some(0.0)),
            ("rt_ultra", "true", Some(1.0)),
            ("upscaler", "off", Some(0.0)),
            ("first_person", "1", Some(1.0)),
        ];
        for (key, text, want) in all {
            assert_eq!(meant(setting(key), text), want, "{key}={text}");
        }
    }

    #[test]
    fn the_log_names_what_cannot_be_done_yet() {
        let text = "reflex = on\nhdr = off\nupscaler_sharpening = 0.2\nframe_warp = on\ndepth_of_field = off\nvignette = on\naim_vignette = off\nframe_generation = 2x\nframe_generator = dlss\nray_reconstruction = off\nframe_rate = 60\npanel_scale = 100%\n";
        let missing: Vec<_> = opts(text).iter().filter(|o| o.value().is_some() && idle(o.def)).map(|o| o.def.key).collect();
        // (`frame_generation`/`frame_generator` are not missing any more:
        // Skodar's Streamline frame generation takes them, see `idle`.)
        // (`hdr` does something now: it gates `render::hdr`, see `tell`/`idle`.)
        // (`ray_reconstruction` does something now too: it evaluates in `render::dlss`, see `idle`.)
        assert_eq!(missing, ["frame_warp"]);
    }

    #[test]
    fn a_choice_changes_one_line_of_the_players_file() {
        let folder = std::env::temp_dir().join(format!("hustler-settings-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        // None yet: all of it is written, and reads as nothing set.
        keep(&path, setting("first_person"), "on").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let set: Vec<_> = opts(&text).iter().filter(|o| o.value().is_some()).map(|o| o.def.key).collect();
        assert_eq!(set, ["first_person"]);
        // The player's own, with notes, other line ends and keys nobody here knows.
        let theirs = "; mine\r\n[picture]\r\nhdr = on ; for the TV\r\nsync_interval_of_mine = 1\r\nfirst_person = on\r\n";
        std::fs::write(&path, theirs).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody else wrote it meanwhile: theirs stays.
        assert!(write(&path, Some("what it was"), "ours").is_err());
        assert!(write(&path, None, "ours").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Written with an editor that takes two bytes for a letter: read all the same, and written the usual way.
        let wide = |text: &str| [vec![0xFF, 0xFE], text.encode_utf16().flat_map(u16::to_le_bytes).collect()].concat();
        std::fs::write(&path, wide(theirs)).unwrap();
        keep(&path, setting("first_person"), "off").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs.replace("first_person = on", "first_person = off"));
        // Somebody has it for himself for a moment.
        let held = std::fs::File::options().read(true).share_mode(0).open(&path).unwrap();
        assert!(std::fs::read(&path).is_err());
        std::thread::scope(|s| {
            s.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            keep(&path, setting("first_person"), "on").unwrap();
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing is left over");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_engines_settings_get_the_players_and_keep_the_rest() {
        let mut block = vec![0u8; BLOCK_SIZE];
        let b = Block(block.as_mut_ptr());
        let field = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => panic!("{key} is no field"),
        };
        let (rate, lod, grass, small) = (field("frame_rate"), field("lod_scale"), field("grass_lod"), field("small_cull_threshold"));
        let Target::OutputSize { width_at, height_at } = setting("resolution").target else { panic!() };
        // SAFETY: a block of this test's.
        unsafe {
            let fill = || {
                b.put(rate.0, rate.1, 30.0);
                b.put(lod.0, lod.1, 1.0);
                b.put(grass.0, grass.1, 0.5);
                b.put(small.0, small.1, 0.0);
                b.put(width_at, Kind::U32, 1920.0);
                b.put(height_at, Kind::U32, 1200.0);
                b.put(0x638, Kind::Bool, 0.0);
            };
            fill();
            let mut s = State { path: PathBuf::new(), unread: None, opts: opts("frame_rate = 60\ngrass_lod = default\n"), output: None, changed: Vec::new() };
            opt(&mut s.opts, "draw_scale").env = Some(0.5);
            let said = applying(&mut s, b).unwrap();
            assert!(said.contains("frame_rate = 60 (it had 30)") && said.contains("the picture is 1920x1080"), "{said}");
            let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} {b}");
            near(b.get(rate.0, rate.1), 60.0);
            near(b.get(lod.0, lod.1), 0.5);
            near(b.get(grass.0, grass.1), 0.25);
            near(b.get(small.0, small.1), 1.25);
            // The size the engine does not have became one it has, and the interface has its own picture.
            assert_eq!((b.get(width_at, Kind::U32), b.get(height_at, Kind::U32)), (1920.0, 1080.0));
            assert_eq!([0x638, 0x63C, 0x640].map(|at| b.get(at, if at == 0x638 { Kind::Bool } else { Kind::U32 })), [1.0, 3840.0, 2160.0]);
            // Again: the same comes out of it, and nothing is said.
            fill();
            assert_eq!(applying(&mut s, b), None);
            near(b.get(lod.0, lod.1), 0.5);
            assert_eq!(b.get(height_at, Kind::U32), 1080.0);
            // As large as the interface's picture: it needs none.
            let mut s = State { path: PathBuf::new(), unread: None, opts: opts(""), output: None, changed: Vec::new() };
            b.put(width_at, Kind::U32, 3840.0);
            b.put(height_at, Kind::U32, 2160.0);
            assert!(applying(&mut s, b).unwrap().ends_with("the picture is 3840x2160"));
            assert_eq!(b.get(0x638, Kind::Bool), 0.0);
        }
        assert_eq!([(2560, 1600), (3440, 1440), (1680, 1050), (800, 600)].map(|(w, h)| listed(w, h)), [(2560, 1440), (2560, 1440), (1664, 936), (1280, 720)]);
    }

    #[test]
    fn a_large_card_has_finer_trees_far_off() {
        let ultra = choice(setting("imposter_quality"), "ultra").unwrap().map(|i| setting("imposter_quality").choices[i].value);
        // (As Windows says it of cards with 16 and with 12 GB.)
        let [large, small] = [16303u64, 12282].map(|mib| mib << 20);
        assert_eq!(Some(usual("imposter_quality", 1.0, large)), ultra);
        assert_eq!([usual("imposter_quality", 1.0, small), usual("imposter_quality", 1.0, 0), usual("tree_quality", 1.0, large)], [1.0; 3]);
    }

    #[test]
    fn a_change_goes_into_a_copy_of_what_the_engine_has() {
        let at = |key: &str| match setting(key).target {
            Target::Field { at, kind } => (at, kind),
            _ => unreachable!(),
        };
        let mut bytes = vec![0u8; BLOCK_SIZE];
        let block = Block(bytes.as_mut_ptr());
        // SAFETY: this test's own.
        let get = |key: &str| unsafe { block.get(at(key).0, at(key).1) };
        let put = |key: &str, v| unsafe { block.put(at(key).0, at(key).1, v) };
        put("frame_rate", 30.0);
        put("lod_scale", 1.0);
        put("small_cull_threshold", 1.0);
        let mut s = State { path: PathBuf::new(), unread: None, opts: opts("frame_rate = 60\n"), output: Some((2560, 1440)), changed: Vec::new() };
        // SAFETY: as above.
        let turn = |s: &mut State| unsafe { changing(s, block) };
        // (What the engine had by itself is known from its first settings.)
        for o in &mut s.opts {
            // SAFETY: as above.
            o.own = unsafe { block.has(o.def.target) };
        }
        assert_eq!(turn(&mut s), "");
        let pick = |s: &mut State, key: &'static str, text: &str| {
            let o = s.opts.iter_mut().find(|o| o.def.key == key).unwrap();
            o.pick = choice(o.def, text).unwrap();
            s.changed.push(key);
        };
        pick(&mut s, "frame_rate", "default");
        assert_eq!((turn(&mut s).as_str(), get("frame_rate")), ("frame_rate = 30", 30.0));
        // How far things are drawn is three fields, except what the player has set by itself.
        pick(&mut s, "draw_scale", "50%");
        pick(&mut s, "small_cull_threshold", "4");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold"), get("grass_lod")), (0.5, 4.0, 0.0));
        pick(&mut s, "draw_scale", "default");
        pick(&mut s, "small_cull_threshold", "default");
        turn(&mut s);
        assert_eq!((get("lod_scale"), get("small_cull_threshold")), (1.0, 1.0));
        assert!(s.changed.is_empty());
    }

    #[test]
    fn beer_rr_composites_at_read_time_and_leaves_the_players_values() {
        let mut all = opts("beer_rr = on\nupscaler = fsr\nray_reconstruction = off\nrr_raw = off\nrr_rt_blend = on\nrt_ultra = off\n");
        let eff = |all: &[Opt], target: Target| effective(all, target);
        assert_eq!(eff(&all, Target::Upscaler), Some(1.0), "dlss");
        assert_eq!(eff(&all, Target::RayReconstruction), Some(1.0));
        assert_eq!(eff(&all, Target::RrRaw), Some(1.0));
        assert_eq!(eff(&all, Target::RrRtBlend), Some(0.0));
        assert_eq!(eff(&all, Target::RtUltra), Some(1.0), "crisp where it was off");
        // (Beer RR does not compose Reflection rays: the player's pick, or its default of full, stands.)
        assert_eq!(eff(&all, Target::ReflectionRays), None);
        assert_eq!(eff(&opts("beer_rr = on\nreflection_rays = game\n"), Target::ReflectionRays), Some(0.0));
        // (The player's own values underneath are untouched.)
        assert_eq!(opt(&mut all, "upscaler").value(), Some(2.0));
        assert_eq!(opt(&mut all, "ray_reconstruction").value(), Some(0.0));
        assert_eq!(opt(&mut all, "rr_raw").value(), Some(0.0));
        assert_eq!(opt(&mut all, "rr_rt_blend").value(), Some(1.0));
        assert_eq!(opt(&mut all, "rt_ultra").value(), Some(0.0));
        assert_eq!(eff(&all, Target::BeerRr), Some(1.0));
        // (Kept where it already was on: still on, not a different value.)
        let kept = opts("beer_rr = on\nrt_ultra = on\n");
        assert_eq!(eff(&kept, Target::RtUltra), Some(1.0));
        // (Nothing set but Beer RR: the composite still says DLSS + RR + raw, blend explicitly off.)
        let bare = opts("beer_rr = on\n");
        assert_eq!(eff(&bare, Target::Upscaler), Some(1.0));
        assert_eq!(eff(&bare, Target::RrRtBlend), Some(0.0));
        // (Beer RR off: everything is as the player set it.)
        let off = opts("beer_rr = off\nupscaler = fsr\nray_reconstruction = off\nrr_rt_blend = on\n");
        assert_eq!(eff(&off, Target::Upscaler), Some(2.0));
        assert_eq!(eff(&off, Target::RayReconstruction), Some(0.0));
        assert_eq!(eff(&off, Target::RrRaw), Some(1.0), "said nothing of: raw");
        assert_eq!(eff(&off, Target::RrRtBlend), Some(1.0));
        assert_eq!(eff(&off, Target::RtUltra), None);
    }

    #[test]
    fn what_the_player_left_alone_makes_the_best_picture() {
        let eff = |text: &str, target: Target| effective(&opts(text), target);
        // (Nothing said: DLSS, Ray Reconstruction, reflections as they were traced.)
        for text in ["", "upscaler = default\nray_reconstruction = default\nrr_raw = default\n", "upscaler = dlss\nray_reconstruction = on\n"] {
            for target in [Target::Upscaler, Target::RayReconstruction, Target::RrRaw] {
                assert_eq!(eff(text, target), Some(1.0), "{text:?}");
            }
            assert_eq!(eff(text, Target::BeerRr), None);
        }
        // (What is said stands, each by itself.)
        assert_eq!(eff("rr_raw = off\n", Target::RrRaw), Some(0.0));
        assert_eq!(eff("rr_raw = off\n", Target::RayReconstruction), Some(1.0));
        assert_eq!(eff("ray_reconstruction = off\n", Target::RayReconstruction), Some(0.0));
        // (Ray Reconstruction needs DLSS: with another upscaler it is not asked for by itself.)
        for upscaler in ["off", "fsr", "xess"] {
            assert_eq!(eff(&format!("upscaler = {upscaler}\n"), Target::RayReconstruction), None, "{upscaler}");
        }
    }

    #[test]
    fn the_aim_vignette_follows_the_vignette_unless_it_is_set() {
        let aim = Target::ScreenEffect(ScreenEffect::AimVignette);
        let eff = |text: &str| effective(&opts(text), aim);
        // (Neither set: the game's own, kept. The plain vignette off takes the speed
        // darkening with it; on leaves it.)
        assert_eq!(eff(""), None);
        assert_eq!(eff("vignette = off\n"), Some(0.0));
        assert_eq!(eff("vignette = on\n"), Some(1.0));
        // (An explicit aim vignette stands either way.)
        assert_eq!(eff("vignette = off\naim_vignette = on\n"), Some(1.0));
        assert_eq!(eff("vignette = on\naim_vignette = off\n"), Some(0.0));
        assert_eq!(eff("aim_vignette = off\n"), Some(0.0));
        // (The player's own values underneath are untouched.)
        let mut only_vignette = opts("vignette = off\n");
        assert_eq!(opt(&mut only_vignette, "aim_vignette").value(), None);
        assert_eq!(opt(&mut only_vignette, "vignette").value(), Some(0.0));
    }

    #[test]
    fn graphics_preset_bundles_name_only_known_choices() {
        for name in ["ps5-pro", "series-x", "series-s"] {
            let sets = preset_sets(name).unwrap();
            for (key, text) in &sets {
                let def = SETTINGS.iter().find(|d| d.key == *key).unwrap_or_else(|| panic!("{name}: {key}"));
                assert!(choice(def, text).is_some(), "{name}: {key} = {text}");
            }
            // (Their PresetFreeKeys: personal taste, a preset leaves them.)
            for free in ["rt_dynamic_shadows", "motion_blur", "manual_mip_bias", "depth_of_field", "vignette"] {
                assert!(!sets.iter().any(|(k, _)| *k == free), "{name} touches {free}");
            }
        }
        let get = |name: &str, key: &str| preset_sets(name).unwrap().into_iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_owned());
        assert_eq!(get("ps5-pro", "bvh_quality").as_deref(), Some("ultra"));
        assert_eq!(get("ps5-pro", "global_illumination_quality").as_deref(), Some("high"));
        assert_eq!(get("ps5-pro", "reflection_quality").as_deref(), Some("low"));
        assert_eq!(get("ps5-pro", "rt_lod_light_shadows").as_deref(), Some("on"));
        assert_eq!(get("ps5-pro", "upscaler_mode").as_deref(), Some("quality"));
        assert_eq!(get("ps5-pro", "hair_simulation_quality").as_deref(), Some("high"));
        assert_eq!(get("ps5-pro", "vrs_enabled").as_deref(), Some("off"), "the sweep turns it off");
        assert_eq!(get("series-x", "global_illumination_quality").as_deref(), Some("default"));
        assert_eq!(get("series-x", "upscaler_mode").as_deref(), Some("quality"));
        assert_eq!(get("series-s", "upscaler_mode").as_deref(), Some("balanced"));
        assert_eq!(get("series-s", "tree_tessellation_enabled").as_deref(), Some("off"));
        // (A normal menu choice: not idle, so `shown` lists it.)
        assert!(!idle(setting("graphics_preset")));
    }

    #[test]
    fn graphics_preset_applies_its_bundle_and_skips_what_the_environment_says() {
        let folder = std::env::temp_dir().join(format!("hustler-preset-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        let _ = std::fs::remove_file(&path);
        let pick = |text: &str| setting("graphics_preset").choices.iter().position(|c| c.text == text).unwrap();
        let value = |key: &str| {
            let guard = state();
            guard.as_ref().unwrap().opts.iter().find(|o| o.def.key == key).unwrap().value()
        };
        // (PS5 Pro over a performance upscaler mode: the bundle's choices stand, in the options and the file.)
        *state() = Some(State { path: path.clone(), unread: None, opts: opts("upscaler_mode = performance\n"), output: Some((1920, 1080)), changed: Vec::new() });
        choose("graphics_preset", Some(pick("ps5-pro"))).unwrap();
        assert_eq!(value("bvh_quality"), Some(3.0), "ultra");
        assert_eq!(value("global_illumination_quality"), Some(2.0), "high");
        assert_eq!(value("reflection_quality"), Some(0.0), "low");
        assert_eq!(value("upscaler_mode"), Some(2.0 / 3.0), "quality, over performance");
        assert_eq!(value("hair_simulation_quality"), Some(2.0), "high, an ini key of the preset");
        assert_eq!(value("vrs_enabled"), Some(0.0), "off, by the sweep");
        assert_eq!(value("texture_detail"), None, "back to default, by the sweep");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("bvh_quality = ultra") && text.contains("hair_simulation_quality = high") && text.contains("graphics_preset = ps5-pro"), "{text}");
        // (The same choice with the environment saying the upscaler mode: that one is skipped, the rest applied.)
        let _ = std::fs::remove_file(&path);
        let mut all = opts("");
        all.iter_mut().find(|o| o.def.key == "upscaler_mode").unwrap().env = Some(0.5);
        *state() = Some(State { path: path.clone(), unread: None, opts: all, output: Some((1920, 1080)), changed: Vec::new() });
        choose("graphics_preset", Some(pick("ps5-pro"))).unwrap();
        assert_eq!(value("upscaler_mode"), Some(0.5), "the environment's word stands");
        assert_eq!(value("bvh_quality"), Some(3.0), "the rest of the bundle applied");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("upscaler_mode = quality"), "the skipped setting is not written: {text}");
        *state() = None;
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_ini_only_preset_key_goes_in_the_file_as_found() {
        let folder = std::env::temp_dir().join(format!("hustler-stray-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("settings.ini");
        let _ = std::fs::remove_file(&path);
        keep_stray(&path, "some_ini_only_key", "high").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("some_ini_only_key = high"), "{text}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_menu_has_only_what_does_something() {
        let hidden: Vec<_> = SETTINGS.iter().filter(|d| idle(d)).map(|d| d.key).collect();
        let nothing = ["neural_rendering", "sync_interval"];
        assert!(nothing.iter().all(|key| hidden.contains(key)) && !hidden.contains(&"dark_edges") && !hidden.contains(&"hdr") && !hidden.contains(&"hdr_tonemap") && !hidden.contains(&"hdr_paper_white"), "{hidden:?}");
        // (Ray Reconstruction and the Beer RR keys do something now, with RR.
        // No RR parameter at creation is theirs: see `render::dlss`.)
        assert!(!hidden.contains(&"ray_reconstruction") && !hidden.contains(&"reflection_rays") && !hidden.contains(&"beer_rr") && !hidden.contains(&"rr_raw") && !hidden.contains(&"rr_rt_blend") && !hidden.contains(&"rt_ultra"), "{hidden:?}");
        // (Reflex does something now, live: see `render::reflex`.)
        assert!(!hidden.contains(&"reflex"), "{hidden:?}");
        // (Frame generation does something now, with Skodar: see `idle`.)
        assert!(!hidden.contains(&"frame_generation") && !hidden.contains(&"frame_generator"), "{hidden:?}");
        assert_eq!(setting("frame_generator").choices.last().map(|c| (c.text, c.value)), Some(("skodar", crate::render::skodar::GENERATOR_SKODAR)));
        // (The upscaler and its mode do something now.)
        assert!(!hidden.contains(&"upscaler") && !hidden.contains(&"upscaler_mode"), "{hidden:?}");
        assert!(choose("no such thing", None).is_err());
    }
}
