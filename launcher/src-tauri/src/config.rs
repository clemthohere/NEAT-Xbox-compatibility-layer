use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::settings::{self, DEFAULT, SETTINGS};

pub const GAME_EXE: &str = "game_scarlett_master.exe";
pub const THEME_TOKENS: &[&str] = &[
    "bg",
    "bg-elevated",
    "surface",
    "surface-hover",
    "border",
    "border-strong",
    "fg",
    "fg-muted",
    "fg-subtle",
    "accent",
    "accent-fg",
    "ok",
    "warn",
    "danger",
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Paths {
    pub game_dir: PathBuf,
    pub larp_exe: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub bindings: PathBuf,
    pub shader_replace: PathBuf,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
// Serde's remote derive combines the legacy numeric `mipBias` field and the
// named mip-bias modes into a single wire key (`mipBias`).
#[serde(remote = "Self", default, rename_all = "camelCase")]
pub struct LaunchOptions {
    pub console: String,
    pub resolution: String,
    pub skip_intro: bool,
    pub close_on_launch: bool,
    pub stream_budget: Option<u64>,
    pub card_budget: Option<u64>,
    pub ultimate_edition: bool,
    pub vice_city_pack: bool,
    pub dlss_preset: String,
    pub dlss_int8: String,
    pub rt: String,
    pub gi_ultra_range: String,
    #[serde(skip)]
    pub mip_bias: Option<f32>,
    #[serde(
        rename = "mipBias",
        deserialize_with = "deserialize_mip_bias",
        getter = "LaunchOptions::mip_bias_value"
    )]
    pub mip_bias_mode: String,
    pub prepare_mode: String,
    pub texture_policy: String,
    pub quad_prewarm: String,
    pub subrender_workers: u8,
    pub lazy_pipelines: bool,
    pub perf_overlay: bool,
    pub ultrawide: bool,
    pub allow_tearing: bool,
    pub vsync: bool,
    pub async_compute: bool,
    pub weather_fix: bool,
    pub rain_fix: bool,
    pub district_logos: bool,
    pub ds_triggers: bool,
    pub ds_trigger_strength: String,
    pub ds_lightbar: String,
    pub ds_haptics: bool,
    pub dstorage_cache_gb: Option<u64>,
    pub cache_max_gb: Option<u64>,
    pub disable_d3d_implicit_cache: bool,
    pub use_mfg_unlocker: bool,
    pub mfg_unlocker: PathBuf,
}

fn deserialize_mip_bias<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Bias {
        Text(String),
        Number(f32),
    }
    Ok(match Option::<Bias>::deserialize(input)? {
        Some(Bias::Text(value)) => value.trim().to_owned(),
        Some(Bias::Number(value)) => value.to_string(),
        None => "stable".into(),
    })
}

impl<'de> Deserialize<'de> for LaunchOptions {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let mut options = LaunchOptions::deserialize(input)?;
        if let Ok(offset) = options.mip_bias_mode.parse::<f32>() {
            options.mip_bias = Some(offset);
            options.mip_bias_mode = "stable".into();
        }
        Ok(options)
    }
}

impl Serialize for LaunchOptions {
    fn serialize<S: serde::Serializer>(&self, output: S) -> Result<S::Ok, S::Error> {
        LaunchOptions::serialize(self, output)
    }
}

impl LaunchOptions {
    pub fn mip_bias_value(&self) -> String {
        self.mip_bias
            .map_or_else(|| self.mip_bias_mode.clone(), |v| v.to_string())
    }
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            console: "series-x".into(),
            resolution: DEFAULT.into(),
            skip_intro: true,
            close_on_launch: true,
            stream_budget: None,
            card_budget: None,
            // (What the player bought: theirs to tick.)
            ultimate_edition: false,
            vice_city_pack: false,
            dlss_preset: DEFAULT.into(),
            dlss_int8: "off".into(),
            rt: "hardware".into(),
            gi_ultra_range: "medium".into(),
            mip_bias: None,
            mip_bias_mode: "stable".into(),
            prepare_mode: "fast".into(),
            texture_policy: "off".into(),
            quad_prewarm: "masked".into(),
            subrender_workers: 0,
            lazy_pipelines: false,
            perf_overlay: false,
            ultrawide: false,
            allow_tearing: true,
            vsync: false,
            async_compute: true,
            weather_fix: true,
            rain_fix: true,
            district_logos: true,
            ds_triggers: true,
            ds_trigger_strength: "strong".into(),
            ds_lightbar: "dynamic".into(),
            ds_haptics: true,
            dstorage_cache_gb: None,
            cache_max_gb: None,
            disable_d3d_implicit_cache: true,
            use_mfg_unlocker: false,
            mfg_unlocker: PathBuf::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Theme {
    pub preset: String,
    pub colors: settings::Values,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            preset: "ember".into(),
            colors: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Config {
    pub paths: Paths,
    pub launch: LaunchOptions,
    pub theme: Theme,
}

impl Config {
    pub fn initial(base: &Path) -> Self {
        let from_env = |key| {
            env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let cwd = env::current_dir().ok();
        let launcher = env::current_exe().ok();
        let beside = launcher.as_deref().and_then(Path::parent);
        let game_dir = from_env("LARP_GAME_DIR")
            .or_else(|| {
                [cwd.as_deref(), beside, beside.and_then(Path::parent)]
                    .into_iter()
                    .flatten()
                    .find(|dir| dir.join(GAME_EXE).is_file())
                    .map(Path::to_owned)
            })
            .unwrap_or_default();
        let larp_exe = [beside, cwd.as_deref(), Some(game_dir.as_path())]
            .into_iter()
            .flatten()
            .filter(|dir| !dir.as_os_str().is_empty())
            .flat_map(|dir| {
                [
                    dir.join("neat.exe"),
                    dir.join("bin").join("neat.exe"),
                    dir.join("whiskey.exe"),
                    dir.join("bin").join("whiskey.exe"),
                    dir.join("larp.exe"),
                    dir.join("bin").join("larp.exe"),
                ]
            })
            .find(|file| file.is_file())
            .unwrap_or_default();
        let bindings = from_env("LARP_MNK_BINDINGS").unwrap_or_else(|| {
            let file = game_dir.join("bindings.ini");
            if file.is_absolute() && file.is_file() {
                file
            } else {
                PathBuf::new()
            }
        });
        let data_dir = from_env("LARP_DATA_DIR").unwrap_or_else(|| {
            let packaged = game_dir.join("data");
            if packaged.is_absolute() && packaged.is_dir() {
                packaged
            } else {
                base.join("data")
            }
        });
        Self {
            paths: Paths {
                game_dir,
                larp_exe,
                data_dir,
                bindings,
                cache_dir: from_env("LARP_CACHE_DIR").unwrap_or_else(|| base.join("cache")),
                shader_replace: from_env("LARP_SHADER_REPLACE").unwrap_or_default(),
            },
            ..Self::default()
        }
    }

    pub fn load(base: &Path) -> Result<Self> {
        let path = base.join("launcher-config.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let mut config: Self = serde_json::from_slice(&bytes)
                    .with_context(|| format!("Reading {}", path.display()))?;
                let beside = env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(Path::to_owned));
                let mut dirty = migrate_core_exe(&mut config.paths, beside.as_deref());
                let clamped = match config.launch.subrender_workers {
                    0 => 0,
                    n => n.clamp(5, 8),
                };
                if clamped != config.launch.subrender_workers {
                    config.launch.subrender_workers = clamped;
                    dirty = true;
                }
                if config.launch.rt != "hardware" {
                    config.launch.rt = "hardware".into();
                    dirty = true;
                }
                if dirty {
                    let _ = config.save(base);
                }
                Ok(config)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::initial(base)),
            Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
        }
    }

    pub fn save(&self, base: &Path) -> Result<()> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        settings::atomic_write(&base.join("launcher-config.json"), &bytes)
    }

    pub fn validate(&self) -> Result<()> {
        let options = &self.launch;
        ensure!(
            matches!(options.console.as_str(), "series-x" | "series-s"),
            "Choose a console"
        );
        ensure!(
            options.resolution == DEFAULT
                || SETTINGS.iter().any(|def| {
                    def.key == "resolution"
                        && def
                            .choices
                            .iter()
                            .any(|choice| choice.text == options.resolution)
                }),
            "Choose a supported resolution"
        );
        ensure!(
            matches!(
                options.dlss_preset.as_str(),
                "default" | "M" | "L" | "K" | "J" | "E" | "D" | "C" | "B" | "A"
            ),
            "Choose a supported DLSS preset"
        );
        ensure!(
            matches!(
                options.dlss_int8.as_str(),
                "off"
                    | "auto-precision"
                    | "auto-performance"
                    | "m-int8"
                    | "m-perf"
                    | "l-int8"
                    | "l-perf"
            ),
            "Choose a supported DLSS INT8 mode"
        );
        ensure!(
            matches!(options.rt.as_str(), "hardware" | "off"),
            "Choose a ray tracing mode"
        );
        ensure!(
            matches!(options.gi_ultra_range.as_str(), "medium" | "wide" | "max"),
            "Choose a supported Ultra GI reflection range"
        );
        ensure!(
            options.mip_bias.is_none_or(f32::is_finite),
            "Mip bias must be a finite number"
        );
        ensure!(
            matches!(
                options.mip_bias_mode.as_str(),
                "stable" | "auto" | "auto-soft" | "off"
            ),
            "Choose a supported texture mip bias mode"
        );
        ensure!(
            matches!(options.prepare_mode.as_str(), "fast" | "balanced" | "full"),
            "Choose a supported shader preparation mode"
        );
        ensure!(
            matches!(options.texture_policy.as_str(), "off" | "vram" | "full"),
            "Choose a supported texture memory policy"
        );
        ensure!(
            matches!(options.quad_prewarm.as_str(), "masked" | "mesh" | "off"),
            "Choose a supported quad mask prewarm mode"
        );
        ensure!(
            matches!(options.subrender_workers, 0 | 5..=8),
            "Choose Auto or 5 to 8 subrender workers"
        );
        for (label, value) in [
            ("Stream budget", options.stream_budget),
            ("Card budget", options.card_budget),
        ] {
            ensure!(
                value.is_none_or(|amount| (1..=(u64::MAX >> 20)).contains(&amount)),
                "{label} must be a positive number of MB"
            );
        }
        ensure!(
            options
                .dstorage_cache_gb
                .is_none_or(|amount| amount <= (u64::MAX >> 30)),
            "DirectStorage cache cap is too large"
        );
        ensure!(
            options
                .cache_max_gb
                .is_none_or(|amount| amount <= (u64::MAX >> 30)),
            "Shader & pipeline cache cap is too large"
        );
        ensure!(
            matches!(
                self.theme.preset.as_str(),
                "ember" | "obsidian" | "paper" | "zinc" | "chalk"
            ),
            "Unknown theme"
        );
        for (key, value) in &self.theme.colors {
            let digits = value.strip_prefix('#').unwrap_or("");
            ensure!(
                THEME_TOKENS.contains(&key.as_str())
                    && digits.len() == 6
                    && digits.bytes().all(|digit| digit.is_ascii_hexdigit()),
                "Invalid theme color {key}"
            );
        }
        Ok(())
    }
}

pub fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "Choose an absolute path");
    // Keep the user-facing Windows path syntax for arguments and environment variables.
    Ok(path.to_owned())
}

fn is_in_source_tree(path: &Path) -> bool {
    path.ancestors().any(|dir| dir.join(".larp-root").is_file())
}

pub fn writable_dir(path: &Path) -> Result<PathBuf> {
    let path = absolute(path)?;
    let parent = path
        .ancestors()
        .find(|dir| dir.exists())
        .context("This drive does not exist")?;
    let resolved = parent.canonicalize()?;
    ensure!(resolved.is_dir(), "{} is a file", parent.display());
    ensure!(
        !is_in_source_tree(&resolved),
        "Choose a folder outside the LARP source tree"
    );
    Ok(path)
}

pub fn data_dir(path: &Path) -> Result<PathBuf> {
    let dir = writable_dir(path)?;
    writable_dir(&dir.join("7952987A"))?;
    Ok(dir)
}

pub fn is_launcher_exe(path: &Path) -> bool {
    let by_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            n.eq_ignore_ascii_case("neat-launcher.exe")
                || n.eq_ignore_ascii_case("whiskey-launcher.exe")
                || n.eq_ignore_ascii_case("larp-launcher.exe")
                || n.eq_ignore_ascii_case("vodka-launcher.exe")
        });
    if by_name {
        return true;
    }
    if let (Ok(given), Ok(current)) = (path.canonicalize(), std::env::current_exe().and_then(|p| p.canonicalize())) {
        return given == current;
    }
    false
}

pub fn validate_path(key: &str, path: &Path) -> Result<()> {
    match key {
        "gameDir" => {
            ensure!(
                absolute(path)?.join(GAME_EXE).is_file(),
                "Select the folder containing {GAME_EXE}"
            );
        }
        "larpExe" => {
            ensure!(
                absolute(path)?.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
                "Select the NEAT executable (neat.exe)"
            );
            ensure!(
                !is_launcher_exe(path),
                "That is the launcher itself (neat-launcher.exe). Select neat.exe instead."
            );
        }
        "dataDir" => {
            data_dir(path)?;
        }
        "cacheDir" => {
            writable_dir(path)?;
        }
        "shaderReplace" => {
            ensure!(
                path.as_os_str().is_empty() || absolute(path)?.is_dir(),
                "Select a shader replacement folder"
            );
        }
        "bindings" | "mfgUnlocker" => {
            let ext = if key == "bindings" { "ini" } else { "dll" };
            ensure!(
                path.as_os_str().is_empty()
                    || (absolute(path)?.is_file()
                        && path
                            .extension()
                            .is_some_and(|given| given.eq_ignore_ascii_case(ext))),
                "Select an existing .{ext} file"
            );
        }
        _ => anyhow::bail!("Unknown path field"),
    }
    Ok(())
}

pub fn migrate_core_exe(paths: &mut Paths, beside: Option<&Path>) -> bool {
    let is_legacy_name = paths
        .larp_exe
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("larp.exe") || n.eq_ignore_ascii_case("whiskey.exe"));
    if is_legacy_name
        && let Some(parent) = paths.larp_exe.parent()
    {
        let sibling = parent.join("neat.exe");
        if sibling.is_file() {
            paths.larp_exe = sibling;
            return true;
        }
    }
    if is_legacy_name
        && let Some(dir) = beside
    {
        let beside_neat = dir.join("neat.exe");
        if beside_neat.is_file() {
            paths.larp_exe = beside_neat;
            return true;
        }
    }
    if (paths.larp_exe.as_os_str().is_empty() || !paths.larp_exe.is_file())
        && let Some(dir) = beside
    {
        for name in ["neat.exe", "whiskey.exe"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                paths.larp_exe = candidate;
                return true;
            }
        }
    }
    false
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| {
            p.to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase()
        };
        if !a.as_os_str().is_empty() && norm(a) == norm(b) {
            return true;
        }
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(ca), Ok(cb)) if ca == cb)
}

fn copy_tree_missing(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst).with_context(|| format!("Creating {}", dst.display()))?;
    for entry in fs::read_dir(src).with_context(|| format!("Reading {}", src.display()))? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            copy_tree_missing(&from, &to)?;
        } else if ty.is_file() && !to.exists() {
            fs::copy(&from, &to)
                .with_context(|| format!("Copying {} to {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

/// First-run read-only copy migration from a legacy `app.whiskey.launcher` (or
/// `whiskey-launcher`) config directory into `new_base` (`app.neat.launcher`).
/// Never modifies or deletes anything in `legacy_base`, and keeps existing
/// multi-GB shader/pipeline cache folders in place to avoid slow duplication.
pub fn migrate_legacy_base(new_base: &Path, legacy_base: Option<&Path>) -> Result<bool> {
    if new_base.join("launcher-config.json").is_file() {
        return Ok(false);
    }
    let Some(old_base) = legacy_base.filter(|p| !same_path(p, new_base) && p.join("launcher-config.json").is_file()) else {
        return Ok(false);
    };
    fs::create_dir_all(new_base).with_context(|| format!("Creating {}", new_base.display()))?;
    let raw = fs::read(old_base.join("launcher-config.json"))
        .with_context(|| format!("Reading legacy {}", old_base.display()))?;
    let Ok(mut config) = serde_json::from_slice::<Config>(&raw) else {
        settings::atomic_write(&new_base.join("launcher-config.json"), &raw)?;
        return Ok(true);
    };

    let old_data = old_base.join("data");
    if same_path(&config.paths.data_dir, old_base) {
        let _ = copy_tree_missing(&old_base.join("7952987A"), &new_base.join("7952987A"));
        config.paths.data_dir = new_base.to_path_buf();
    } else if same_path(&config.paths.data_dir, &old_data) {
        let _ = copy_tree_missing(&old_data.join("7952987A"), &new_base.join("data").join("7952987A"));
        config.paths.data_dir = new_base.join("data");
    }

    let old_cache = old_base.join("cache");
    if same_path(&config.paths.cache_dir, &old_cache) && !old_cache.is_dir() {
        config.paths.cache_dir = new_base.join("cache");
    }

    let mut bytes = serde_json::to_vec_pretty(&config)?;
    bytes.push(b'\n');
    settings::atomic_write(&new_base.join("launcher-config.json"), &bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_launch_options_match_get27_defaults_and_preserve_existing_profiles() {
        let mut config: Config = serde_json::from_str(r#"{"launch":{}}"#).unwrap();
        assert_eq!(config.launch.console, "series-x");
        assert!(config.launch.close_on_launch);
        assert!(!config.launch.ultimate_edition && !config.launch.vice_city_pack, "an add-on is owned only when the player ticks it");
        assert_eq!(config.launch.subrender_workers, 0);
        assert!(config.launch.async_compute);
        assert!(config.launch.weather_fix);
        assert!(config.launch.rain_fix);
        assert!(config.launch.district_logos);
        assert!(config.launch.disable_d3d_implicit_cache);
        assert!(!config.launch.use_mfg_unlocker);
        for n in 0..=9 {
            config.launch.subrender_workers = n;
            assert_eq!(config.validate().is_ok(), matches!(n, 0 | 5..=8));
        }
        let existing: Config = serde_json::from_str(r#"{"launch":{"subrenderWorkers":8,"console":"series-s"}}"#).unwrap();
        assert_eq!(existing.launch.subrender_workers, 8);
        assert_eq!(existing.launch.console, "series-s");
    }

    #[test]
    fn dlss_int8_defaults_to_off_and_validates_modes() {
        let mut config: Config =
            serde_json::from_str(r#"{"launch": {"dlssPreset": "K"}}"#).unwrap();
        assert_eq!(config.launch.dlss_int8, "off");
        for mode in [
            "off",
            "auto-precision",
            "auto-performance",
            "m-int8",
            "m-perf",
            "l-int8",
            "l-perf",
        ] {
            config.launch.dlss_int8 = mode.into();
            config.validate().unwrap();
        }
        config.launch.dlss_int8 = "unsupported".into();
        assert_eq!(
            config.validate().unwrap_err().to_string(),
            "Choose a supported DLSS INT8 mode"
        );
    }

    #[test]
    fn gi_ultra_range_defaults_to_medium_and_validates_modes() {
        let mut config: Config =
            serde_json::from_str(r#"{"launch": {"dlssPreset": "K"}}"#).unwrap();
        assert_eq!(config.launch.gi_ultra_range, "medium");
        for mode in ["medium", "wide", "max"] {
            config.launch.gi_ultra_range = mode.into();
            config.validate().unwrap();
        }
        config.launch.gi_ultra_range = "unsupported".into();
        assert_eq!(
            config.validate().unwrap_err().to_string(),
            "Choose a supported Ultra GI reflection range"
        );
    }

    #[test]
    fn migrates_legacy_rt_off_to_hardware() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("launcher-config.json"),
            r#"{"launch": {"rt": "off"}}"#,
        )
        .unwrap();
        let loaded = Config::load(dir.path()).unwrap();
        assert_eq!(loaded.launch.rt, "hardware");
    }

    #[test]
    fn migrates_legacy_larp_and_whiskey_exe_to_neat_exe() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_larp = dir.path().join("larp.exe");
        let legacy_whiskey = dir.path().join("whiskey.exe");
        let neat = dir.path().join("neat.exe");
        fs::write(&legacy_larp, b"old").unwrap();
        fs::write(&legacy_whiskey, b"old2").unwrap();
        fs::write(&neat, b"new").unwrap();
        for old in [legacy_larp, legacy_whiskey] {
            let mut paths = Paths {
                larp_exe: old,
                ..Paths::default()
            };
            assert!(migrate_core_exe(&mut paths, None));
            assert_eq!(paths.larp_exe, neat);
        }
    }

    #[test]
    fn migrates_legacy_whiskey_base_without_modifying_source() {
        let root = tempfile::tempdir().unwrap();
        let old_base = root.path().join("app.whiskey.launcher");
        let new_base = root.path().join("app.neat.launcher");
        let old_title = old_base.join("7952987A");
        let old_cache = old_base.join("cache");
        fs::create_dir_all(old_title.join("saves")).unwrap();
        fs::create_dir_all(&old_cache).unwrap();
        fs::write(old_title.join("settings.ini"), "frame_rate = 60\n").unwrap();
        fs::write(old_title.join("saves").join("slot1.bin"), b"save-data").unwrap();
        fs::write(old_cache.join("big.blob"), b"cached").unwrap();

        let mut old_cfg = Config::default();
        old_cfg.paths.data_dir = old_base.clone();
        old_cfg.paths.cache_dir = old_cache.clone();
        old_cfg.launch.console = "series-s".into();
        old_cfg.save(&old_base).unwrap();

        assert!(migrate_legacy_base(&new_base, Some(&old_base)).unwrap());
        // Running a second time is a no-op.
        assert!(!migrate_legacy_base(&new_base, Some(&old_base)).unwrap());

        let migrated = Config::load(&new_base).unwrap();
        assert_eq!(migrated.launch.console, "series-s");
        assert_eq!(migrated.paths.data_dir, new_base);
        // Existing cache dir stays in place instead of duplicating GBs of blobs.
        assert_eq!(migrated.paths.cache_dir, old_cache);
        assert_eq!(
            fs::read_to_string(new_base.join("7952987A").join("settings.ini")).unwrap(),
            "frame_rate = 60\n"
        );
        assert_eq!(
            fs::read(new_base.join("7952987A").join("saves").join("slot1.bin")).unwrap(),
            b"save-data"
        );
        // Legacy source remains completely untouched (read-only).
        assert!(old_base.join("launcher-config.json").is_file());
        assert_eq!(
            fs::read(old_title.join("saves").join("slot1.bin")).unwrap(),
            b"save-data"
        );
    }

    #[test]
    fn config_round_trips_paths_launch_and_palette() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::initial(dir.path());
        config.launch.resolution = "2560x1440".into();
        config.launch.card_budget = Some(6144);
        config.theme.preset = "paper".into();
        config
            .theme
            .colors
            .insert("accent".into(), "#333333".into());
        config.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap(), config);
        config
            .theme
            .colors
            .insert("accent".into(), "#xyzxyz".into());
        assert!(config.save(dir.path()).is_err());
        assert_eq!(
            Config::load(dir.path()).unwrap().theme.colors["accent"],
            "#333333"
        );
    }
}
