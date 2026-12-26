use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;

#[allow(dead_code)]
#[path = "../../../native/crates/larp-game/src/settings.rs"]
mod title;
pub use title::{Page, SETTINGS};

pub type Values = BTreeMap<String, String>;
pub const DEFAULT: &str = "default";

/// Default `settings.ini` values seeded on first launch when no file exists yet
/// and restored by per-setting / per-tab Reset actions in the launcher.
pub const DEFAULT_SETTINGS: &[(&str, &str)] = &[
    // [picture]
    ("ray_reconstruction", "on"),
    ("upscaler", "dlss"),
    ("upscaler_mode", "performance"),
    ("frame_generator", "xess"),
    ("reflex", "on"),
    ("frame_rate", "60"),
    ("frame_generation", "2x"),
    ("motion_blur", "off"),
    ("depth_of_field", "off"),
    ("vignette", "off"),
    ("aim_vignette", "off"),
    ("dark_edges", "off"),
    ("heat_haze", "off"),
    ("first_person", "off"),
    ("neural_rendering", "off"),
    // [untested]
    ("desired_fps", "60"),
    ("global_illumination_quality", "high"),
    ("lighting_quality", "high"),
    ("reflection_quality", "medium"),
    ("texture_streaming_quality", "ultra"),
    ("rt_directional_shadows", "high"),
    ("rt_local_shadows", "high"),
    ("rt_lod_light_shadows", "on"),
    ("shadow_long_shadows", "on"),
    ("tree_tessellation_enabled", "on"),
    ("map_msaa", "on"),
    ("vrs_enabled", "on"),
    ("rt_dynamic_shadows", "on"),
    ("shadow_alpha_tinted_shadows", "on"),
    ("shadow_particle_shadows", "on"),
    ("water_reflection_ssr", "on"),
    ("async_compute_enabled", "on"),
    ("damage_models_enabled", "on"),
    ("transfer_queues_enabled", "on"),
    ("water_tessellation_quality", "medium"),
    ("volumetrics_raymarch_resolution_unclamped", "off"),
    ("volumetrics_lighting_quality", "high"),
    ("pom_quality", "high"),
    ("shadow_alpha_shadow_quality", "high"),
    ("timecycle_quality", "ultra"),
    ("texture_quality", "ultra"),
    ("bvh_quality", "high"),
    ("directional_shadow_quality", "high"),
    ("local_shadow_quality", "high"),
    ("shadow_soft_shadows", "high"),
    ("mirror_quality", "high"),
];

pub fn default_values() -> Values {
    default_values_for(&crate::hardware::detect().gpu.unwrap_or_default())
}

fn default_values_for(gpu: &str) -> Values {
    let mut values: Values = DEFAULT_SETTINGS
        .iter()
        .map(|&(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    if dlss_frame_generation(gpu) {
        values.insert("frame_generator".into(), "dlss".into());
    }
    values
}

/// RTX 40 and 50 cards make frames with DLSS; the others get them from XeSS.
fn dlss_frame_generation(gpu: &str) -> bool {
    let name = gpu.to_ascii_lowercase();
    // (A Quadro RTX 4000 is a card of the RTX 20 time.)
    !name.contains("quadro") && name.split_once("rtx").is_some_and(|(_, model)| {
        let model: Vec<u8> = model.trim_start().bytes().take(4).collect();
        matches!(model[..], [b'4' | b'5', b'0', b'0'..=b'9', b'0'])
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    key: &'static str,
    label: &'static str,
    description: &'static str,
    choices: Vec<&'static str>,
    default_detail: Option<&'static str>,
    advanced: bool,
    launch_only: bool,
}

fn launcher_settings() -> impl Iterator<Item = &'static title::Setting> {
    SETTINGS.iter().filter(|def| !def.ini_only())
}

pub fn definitions() -> Vec<Definition> {
    launcher_settings()
        .map(|def| Definition {
            key: def.key,
            label: def.label,
            description: def.about,
            choices: def.choices.iter().map(|choice| choice.text).collect(),
            default_detail: def.target.layer_default(),
            advanced: def.page == Page::Untested,
            launch_only: def.at_launch(),
        })
        .collect()
}

fn entry(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with([';', '#', '[']) {
        return None;
    }
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.split([';', '#']).next()?.trim()))
}

/// The launcher calls the profile-dependent upscaler default Auto.
fn is_default_value(def: &title::Setting, value: &str) -> bool {
    value.eq_ignore_ascii_case(DEFAULT)
        || (def.target == title::Target::UpscalerScale && value.eq_ignore_ascii_case("auto"))
}

fn parse_value(def: &title::Setting, value: &str) -> Option<&'static str> {
    if is_default_value(def, value) {
        return Some(DEFAULT);
    }
    def.choices
        .iter()
        .find(|choice| choice.text.eq_ignore_ascii_case(value))
        .or_else(|| {
            let number = value.parse::<f64>().ok()?;
            def.choices
                .iter()
                .find(|choice| (choice.value - number).abs() < 1e-4)
        })
        .map(|choice| choice.text)
}

fn parse(text: &str) -> Values {
    let mut values = Values::new();
    for (key, value) in text
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(entry)
    {
        if let Some(def) = launcher_settings()
            .find(|def| !def.at_launch() && def.key == key)
            && let Some(value) = parse_value(def, value)
        {
            if value == DEFAULT {
                values.remove(key);
            } else {
                values.insert(key.into(), value.into());
            }
        }
    }
    values
}

pub fn read_optional(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).with_context(|| format!("Reading {}", path.display())),
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    persist_staged(stage_write(path, data)?, path, || Ok(()))
}

// Adapted from readmet3xt-lab/Beer-by-Foxhound 7cfbd14 (GPL-3.0-or-later).
// A scanner can briefly hold the destination open after a read. Keep the
// synced file and recheck any concurrent edits before each replacement.
pub(crate) fn persist_staged(
    file: tempfile::NamedTempFile,
    path: &Path,
    check: impl FnMut() -> Result<()>,
) -> Result<()> {
    retry_persist(file, path, check, |file| file.persist(path), std::thread::sleep)
}

fn retry_persist(
    mut file: tempfile::NamedTempFile,
    path: &Path,
    mut check: impl FnMut() -> Result<()>,
    mut persist: impl FnMut(tempfile::NamedTempFile) -> Result<fs::File, tempfile::PersistError>,
    mut sleep: impl FnMut(std::time::Duration),
) -> Result<()> {
    let mut retries = 20;
    loop {
        check()?;
        match persist(file) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == std::io::ErrorKind::PermissionDenied && retries > 0 => {
                file = e.file;
                retries -= 1;
                sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(e.error).with_context(|| format!("Replacing {}", path.display())),
        }
    }
}

pub fn stage_write(path: &Path, data: &[u8]) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let parent = path
        .parent()
        .context("Destination has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("Creating {}", parent.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    Ok(file)
}

pub fn path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("7952987A").join("settings.ini")
}

pub fn load(data_dir: &Path) -> Result<Values> {
    Ok(parse(&read_optional(&path(data_dir))?))
}

/// Loads `settings.ini`, or seeds it with [`default_values`] when missing.
/// Existing `settings.ini` files are never overwritten.
pub fn load_or_seed(data_dir: &Path) -> Result<Values> {
    let file = path(data_dir);
    if file.exists() {
        load(data_dir)
    } else {
        save(data_dir, &default_values())
    }
}

/// Maps `<tag value="..."/>` names from the title's `storage/settings/settings.xml`
/// to `SETTINGS` keys.
const XML_TAG_TO_KEY: &[(&str, &str)] = &[
    ("desiredFPS", "desired_fps"),
    ("graphicsQualityPreset", "graphics_quality_preset"),
    ("gamma", "gamma"),
    ("asyncComputeEnabled", "async_compute_enabled"),
    ("damageModelsEnabled", "damage_models_enabled"),
    ("decorationResolutionShift", "decoration_resolution_shift"),
    ("directionalScreenSpaceShadowQuality", "directional_screen_space_shadow_quality"),
    ("grassLod", "grass_lod"),
    ("lodScale", "lod_scale"),
    ("texLodScale_Global", "tex_lod_scale_global"),
    ("texLodScale_Mat_High", "tex_lod_scale_mat_high"),
    ("texLodScale_Mat_Med", "tex_lod_scale_mat_med"),
    ("texLodScale_Mat_Low", "tex_lod_scale_mat_low"),
    ("texLodScale_Buildings", "tex_lod_scale_buildings"),
    ("texLodScale_Objects", "tex_lod_scale_objects"),
    ("texLodScale_HD", "tex_lod_scale_hd"),
    ("texLodScale_OrphanHD", "tex_lod_scale_orphan_hd"),
    ("texLodScale_LOD", "tex_lod_scale_lod"),
    ("texLodScale_SLOD1", "tex_lod_scale_slod1"),
    ("texLodScale_SLOD2", "tex_lod_scale_slod2"),
    ("texLodScale_SLOD3", "tex_lod_scale_slod3"),
    ("texLodScale_SLOD4", "tex_lod_scale_slod4"),
    ("smallCullThreshold", "small_cull_threshold"),
    ("maxTexUpgradesPerFrame", "max_tex_upgrades_per_frame"),
    ("lensFlaresScreenResDivExponent", "lens_flares_screen_res_div_exponent"),
    ("motionBlur", "motion_blur"),
    ("motionBlurLimit", "motion_blur_limit"),
    ("motionBlurScale", "motion_blur_scale"),
    ("rtLODLightShadows", "rt_lod_light_shadows"),
    ("rtDynamicShadows", "rt_dynamic_shadows"),
    ("shadowAlphaTintedShadows", "shadow_alpha_tinted_shadows"),
    ("shadowLongShadows", "shadow_long_shadows"),
    ("shadowParticleShadows", "shadow_particle_shadows"),
    ("sharpenIntensity", "sharpen_intensity"),
    ("ssroSampleCount", "ssro_sample_count"),
    ("transferQueuesEnabled", "transfer_queues_enabled"),
    ("treeTessellationEnabled", "tree_tessellation_enabled"),
    ("vehicleLodBias", "vehicle_lod_bias"),
    ("vehicleHDCount", "vehicle_hd_count"),
    ("volumetricsRaymarchResolutionUnclamped", "volumetrics_raymarch_resolution_unclamped"),
    ("waterReflectionResX", "water_reflection_res_x"),
    ("waterReflectionResY", "water_reflection_res_y"),
    ("waterReflectionSSR", "water_reflection_ssr"),
    ("worldHeightShadowQuality", "world_height_shadow_quality"),
    ("mapMSAA", "map_msaa"),
    ("vrsEnabled", "vrs_enabled"),
    ("manualMipBias", "manual_mip_bias"),
    ("vSync", "sync_interval"),
    ("frameRateLimit", "frame_rate"),
];

fn format_raw_default(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(n) = trimmed.parse::<f64>()
        && n.is_finite()
    {
        let n = if n == 0.0 { 0.0 } else { n };
        let formatted = format!("{n:.3}");
        return formatted.trim_end_matches('0').trim_end_matches('.').to_owned();
    }
    trimmed.to_owned()
}

fn parse_xml_defaults(xml: &str) -> Values {
    let mut values = Values::new();
    for raw_line in xml.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix('<') else {
            continue;
        };
        let Some((tag, after)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(&(_, key)) = XML_TAG_TO_KEY.iter().find(|&&(t, _)| t == tag) else {
            continue;
        };
        let Some(val_start) = after.find("value=\"") else {
            continue;
        };
        let after_quote = &after[val_start + 7..];
        let Some(val_end) = after_quote.find('"') else {
            continue;
        };
        let raw_val = match after_quote[..val_end].trim() {
            "true" => "on",
            "false" => "off",
            other => other,
        };
        if let Some(def) = SETTINGS.iter().find(|d| !d.at_launch() && d.key == key) {
            if let Some(parsed) = parse_value(def, raw_val) {
                if parsed != DEFAULT {
                    values.insert(key.to_owned(), parsed.to_owned());
                }
            } else if !raw_val.is_empty() {
                values.insert(key.to_owned(), format_raw_default(raw_val));
            }
        }
    }
    values
}

fn parse_console_defaults_ini(text: &str) -> Values {
    let mut values = Values::new();
    for (key, raw_val) in text.trim_start_matches('\u{feff}').lines().filter_map(entry) {
        if let Some(def) = SETTINGS.iter().find(|d| !d.at_launch() && d.key == key) {
            if let Some(parsed) = parse_value(def, raw_val) {
                if parsed != DEFAULT {
                    values.insert(key.to_owned(), parsed.to_owned());
                }
            } else if !raw_val.is_empty() {
                values.insert(key.to_owned(), format_raw_default(raw_val));
            }
        }
    }
    values
}

/// Loads the title's observed console default values for `data_dir` from
/// `7952987A/storage/settings/settings.xml` and (when written by `whiskey.exe`)
/// `7952987A/console-defaults.ini`, so un-overridden settings display their
/// real console value instead of an opaque "Console default" label.
pub fn load_console_defaults(data_dir: &Path) -> Values {
    let title_dir = data_dir.join("7952987A");
    let mut out = fs::read_to_string(title_dir.join("storage").join("settings").join("settings.xml"))
        .map(|xml| parse_xml_defaults(&xml))
        .unwrap_or_default();
    if let Ok(ini) = fs::read_to_string(title_dir.join("console-defaults.ini")) {
        for (k, v) in parse_console_defaults_ini(&ini) {
            out.insert(k, v);
        }
    }
    out
}

fn comment_only(line: &str) -> Option<String> {
    let (_, value) = line.split_once('=')?;
    let i = value.find([';', '#'])?;
    let leading = &line[..line.len() - line.trim_start().len()];
    Some(format!("{leading}{}", &value[i..]))
}

fn rewrite(text: &str, changes: &Values) -> Result<String> {
    let defs: HashMap<_, _> = launcher_settings().map(|def| (def.key, def)).collect();
    for (key, value) in changes {
        let def = defs
            .get(key.as_str())
            .with_context(|| format!("Unknown setting {key}"))?;
        ensure!(!def.at_launch(), "{key} is a launch setting");
        ensure!(
            value == DEFAULT || def.choices.iter().any(|choice| choice.text == value),
            "Invalid value for {}",
            def.label
        );
    }

    let (bom, source) = text
        .strip_prefix('\u{feff}')
        .map_or(("", text), |source| ("\u{feff}", source));
    let newline = if source.contains("\r\n") || source.is_empty() {
        "\r\n"
    } else {
        "\n"
    };
    let lines: Vec<_> = source.lines().collect();
    let last: HashMap<_, _> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| entry(line).map(|(key, _)| (key, i)))
        .collect();
    let mut explicit_defaults = HashSet::new();
    for (key, value) in lines.iter().filter_map(|line| entry(line)) {
        if let Some(def) = defs.get(key)
            && let Some(value) = parse_value(def, value)
        {
            if value == DEFAULT {
                explicit_defaults.insert(key);
            } else {
                explicit_defaults.remove(key);
            }
        }
    }
    let mut written = HashSet::new();
    let mut out = Vec::with_capacity(lines.len() + changes.len());
    for (i, line) in lines.into_iter().enumerate() {
        let Some((key, value)) = entry(line) else {
            out.push(line.to_owned());
            continue;
        };
        let Some(def) = defs.get(key) else {
            out.push(line.to_owned());
            continue;
        };

        if let Some(new) = changes.get(key) {
            if new != DEFAULT && last.get(key) == Some(&i) {
                let (prefix, value) = line.split_once('=').unwrap();
                let after_indent = value.trim_start();
                let whitespace = &value[..value.len() - after_indent.len()];
                let suffix = after_indent.find([';', '#']).map_or("", |pos| {
                    let start = after_indent[..pos].trim_end().len();
                    &after_indent[start..]
                });
                let suffix = if suffix.starts_with([';', '#']) {
                    format!(" {suffix}")
                } else {
                    suffix.to_owned()
                };
                out.push(format!("{prefix}={whitespace}{new}{suffix}"));
                written.insert(key);
            } else if let Some(comment) = comment_only(line) {
                out.push(comment);
            }
        } else if def.at_launch()
            || explicit_defaults.contains(key)
            || is_default_value(def, value)
        {
            if let Some(comment) = comment_only(line) {
                out.push(comment);
            }
        } else {
            out.push(line.to_owned());
        }
    }

    for (page, section) in [(Page::Picture, "picture"), (Page::Untested, "untested")] {
        let additions: Vec<_> = launcher_settings()
            .filter_map(|def| {
                let value = changes.get(def.key)?;
                (def.page == page && value != DEFAULT && !written.contains(def.key))
                    .then(|| format!("{} = {value}", def.key))
            })
            .collect();
        if additions.is_empty() {
            continue;
        }
        let header = format!("[{section}]");
        if let Some(start) = out
            .iter()
            .rposition(|line| line.trim().eq_ignore_ascii_case(&header))
        {
            let end = out[start + 1..]
                .iter()
                .position(|line| line.trim_start().starts_with('['))
                .map_or(out.len(), |next| start + 1 + next);
            let after = (start + 1..end)
                .rev()
                .find(|i| entry(&out[*i]).is_some())
                .unwrap_or(start);
            out.splice(after + 1..after + 1, additions);
        } else {
            if out.last().is_some_and(|line| !line.is_empty()) {
                out.push(String::new());
            }
            out.push(header);
            out.extend(additions);
        }
    }

    if out.is_empty() {
        return Ok(bom.to_owned());
    }
    Ok(format!("{bom}{}{newline}", out.join(newline)))
}

pub fn save(data_dir: &Path, changes: &Values) -> Result<Values> {
    let path = path(data_dir);
    let before = read_optional(&path)?;
    let after = rewrite(&before, changes)?;
    if before != after || !path.exists() {
        atomic_write(&path, after.as_bytes())?;
    }
    Ok(parse(&after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upscaler_mode_native_loads_by_text_and_number() {
        for line in ["upscaler_mode = native\r\n", "upscaler_mode = 1.0\r\n"] {
            let temp = tempfile::tempdir().unwrap();
            let text = format!("[picture]\r\n{line}");
            atomic_write(&path(temp.path()), text.as_bytes()).unwrap();
            assert_eq!(load(temp.path()).unwrap()["upscaler_mode"], "native", "{line}");
        }
    }

    #[test]
    fn round_trip_preserves_comments_sections_and_f10_edits() {
        let temp = tempfile::tempdir().unwrap();
        let original = concat!(
            "\u{feff}; header\r\n[picture]\r\n",
            "frame_rate = 40 ; cap\r\n",
            "frame_rate = 60 # active\r\n",
            "resolution = 1280x720 ; launch only\r\n",
            "taa = default ; existing note\r\n",
            "upscaler_mode = 0.5\r\n",
            "newer_key = setting\r\n",
            "[untested]\r\n",
            "water_quality = high\r\n",
        );
        atomic_write(&path(temp.path()), original.as_bytes()).unwrap();
        assert_eq!(load(temp.path()).unwrap()["upscaler_mode"], "performance");
        let edits = Values::from([
            ("frame_rate".into(), "30".into()),
            ("motion_blur".into(), "off".into()),
            ("vehicle_hd_count".into(), "4".into()),
        ]);
        let loaded = save(temp.path(), &edits).unwrap();
        let updated = fs::read_to_string(path(temp.path())).unwrap();
        assert!(updated.starts_with("\u{feff}; header\r\n[picture]"));
        for comment in ["; cap", "# active", "; launch only", "; existing note"] {
            assert!(updated.contains(comment));
        }
        assert!(updated.contains("newer_key = setting"));
        assert_eq!(loaded["water_quality"], "high");
        assert_eq!(loaded["frame_rate"], "30");
        assert_eq!(loaded, load(temp.path()).unwrap());
        assert!(!updated.contains("resolution ="));
        assert!(!updated.contains(" = default"));
        assert_eq!(rewrite(&updated, &edits).unwrap(), updated);
    }

    #[test]
    fn removing_a_default_override_does_not_reactivate_a_duplicate() {
        let text = "taa = 1\ntaa = default\n";
        let cleaned = rewrite(text, &Values::new()).unwrap();
        assert!(parse(&cleaned).is_empty());
    }

    #[test]
    fn screen_effect_toggles_round_trip_through_settings_ini() {
        let temp = tempfile::tempdir().unwrap();
        let edits = Values::from([
            ("depth_of_field".into(), "off".into()),
            ("vignette".into(), "off".into()),
            ("aim_vignette".into(), "off".into()),
            ("dark_edges".into(), "off".into()),
            ("heat_haze".into(), "off".into()),
        ]);
        let loaded = save(temp.path(), &edits).unwrap();
        for key in ["depth_of_field", "vignette", "aim_vignette", "dark_edges", "heat_haze"] {
            assert_eq!(loaded.get(key).map(String::as_str), Some("off"), "{key}");
        }
        assert!(rewrite("", &Values::from([("resolution".into(), "1920x1080".into())])).is_err());
    }

    #[test]
    fn persist_retries_only_permission_denied_and_keeps_the_staged_file() {
        use std::io::ErrorKind;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.ini");
        for (kind, failures, retries) in [
            (ErrorKind::PermissionDenied, 20, 20),
            (ErrorKind::PermissionDenied, 21, 20),
            (ErrorKind::InvalidInput, 1, 0),
        ] {
            let (mut checks, mut attempts, mut waits) = (0, 0, 0);
            let result = retry_persist(
                stage_write(&path, b"saved").unwrap(),
                &path,
                || {
                    checks += 1;
                    Ok(())
                },
                |file| {
                    attempts += 1;
                    if attempts <= failures {
                        Err(tempfile::PersistError { file, error: kind.into() })
                    } else {
                        file.persist(&path)
                    }
                },
                |delay| {
                    assert_eq!(delay, std::time::Duration::from_millis(25));
                    waits += 1;
                },
            );
            assert_eq!((checks, attempts, waits), (retries + 1, retries + 1, retries));
            if failures == retries {
                result.unwrap();
                assert_eq!(fs::read(&path).unwrap(), b"saved");
            } else {
                assert_eq!(result.unwrap_err().downcast::<std::io::Error>().unwrap().kind(), kind);
            }
        }
    }

    #[test]
    fn new_players_get_the_frame_generator_of_their_card() {
        for (gpu, want) in [
            ("NVIDIA GeForce RTX 5080 Laptop GPU", "dlss"),
            ("NVIDIA GeForce RTX 4060 Ti", "dlss"),
            ("NVIDIA GeForce RTX 3080", "xess"),
            ("NVIDIA RTX 4000 SFF Ada Generation", "dlss"),
            ("NVIDIA RTX A4000", "xess"),
            ("Quadro RTX 4000", "xess"),
            ("", "xess"),
        ] {
            assert_eq!(default_values_for(gpu)["frame_generator"], want, "{gpu}");
        }
    }

    #[test]
    fn what_the_native_program_offers_round_trips_in_picture_settings() {
        let raw = "rr_raw";
        let scale = "neural_rendering_scale";
        let def = definitions().into_iter().find(|d| d.key == raw).unwrap();
        assert_eq!(def.default_detail, Some("on"));
        assert_eq!(def.choices, ["off", "on"]);
        let factors = definitions().into_iter().find(|d| d.key == "frame_generation").unwrap().choices;
        assert_eq!(factors, ["off", "2x", "3x", "4x", "5x", "6x", "auto"]);
        assert_eq!(parse("neural_rendering_scale = 0.75")[scale], "75%");
        let changes = Values::from([(raw.into(), "off".into()), (scale.into(), "75%".into())]);
        let text = rewrite("", &changes).unwrap();
        assert!(text.starts_with("[picture]"));
        assert_eq!(parse(&text), changes);
        for (key, invalid) in [(raw, "boost"), (scale, "20%")] {
            assert!(rewrite("", &Values::from([(key.into(), invalid.into())])).is_err());
        }
    }

    #[test]
    fn default_settings_validate_round_trip_and_seed_only_when_missing() {
        let temp = tempfile::tempdir().unwrap();
        let expected = default_values();
        assert_eq!(expected.len(), 46);

        let seeded = load_or_seed(temp.path()).unwrap();
        assert_eq!(seeded, expected);
        assert!(path(temp.path()).is_file());

        // Existing user settings.ini must not be overwritten.
        let custom = tempfile::tempdir().unwrap();
        atomic_write(&path(custom.path()), b"[picture]\r\nframe_rate = 30\r\n").unwrap();
        let loaded = load_or_seed(custom.path()).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("frame_rate").map(String::as_str), Some("30"));
    }

    #[test]
    fn console_defaults_read_settings_xml_and_live_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let xml_path = temp.path().join("7952987A").join("storage").join("settings").join("settings.xml");
        atomic_write(
            &xml_path,
            br#"<advancedGraphics>
  <grassLod value="1.000000" />
  <texLodScale_Mat_High value="0.250000" />
  <waterReflectionResX value="512" />
  <mapMSAA value="true" />
</advancedGraphics>"#,
        )
        .unwrap();
        let defaults = load_console_defaults(temp.path());
        assert_eq!(defaults.get("grass_lod").map(String::as_str), Some("1"));
        assert_eq!(defaults.get("tex_lod_scale_mat_high").map(String::as_str), Some("0.25"));
        assert_eq!(defaults.get("water_reflection_res_x").map(String::as_str), Some("512"));
        assert_eq!(defaults.get("map_msaa").map(String::as_str), Some("on"));

        let snap = temp.path().join("7952987A").join("console-defaults.ini");
        atomic_write(&snap, b"[untested]\r\nparticle_quality = high\r\ngrass_lod = 1.350000\r\n").unwrap();
        let merged = load_console_defaults(temp.path());
        assert_eq!(merged.get("particle_quality").map(String::as_str), Some("high"));
        assert_eq!(merged.get("grass_lod").map(String::as_str), Some("1.35"));
    }
}
