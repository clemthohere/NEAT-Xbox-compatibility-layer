use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::{
    config::{self, Config, GAME_EXE},
    native::{self, Native},
    settings::{self, DEFAULT, SETTINGS, Values},
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Play,
    Shaders,
    Pipelines,
    Profile,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Shaders => "Prepare Shaders",
            Self::Pipelines => "Compile Pipelines",
            Self::Profile => "NVIDIA Shader Profile",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    kind: Kind,
    active: bool,
    message: String,
    done: Option<u64>,
    total: Option<u64>,
    workers: Option<u32>,
    workers_max: Option<u32>,
    workers_note: Option<String>,
    failed: bool,
}

#[derive(Serialize, Clone)]
pub struct Line {
    pub source: &'static str,
    pub text: String,
}

#[derive(Default)]
struct Active {
    kind: Option<Kind>,
    child: Option<Child>,
    cancelled: bool,
}

#[derive(Clone, Default)]
pub struct Runner {
    active: Arc<Mutex<Active>>,
}

pub fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn ps_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What has NVIDIA's driver keep enough room for the game's shaders: exits with 0 if that is so, 2 if only an administrator may say it, 3 where there is
/// nothing to say. (The driver knows programs by their files, so it is asked about the one that plays.)
pub(crate) struct Profile {
    exe: PathBuf,
    args: Vec<String>,
}

impl Profile {
    pub(crate) fn new(exe: &Path, root: &Path) -> Profile {
        match native::driver_room(root) {
            Some((tool, args)) => Profile { exe: tool, args },
            None => Profile { exe: exe.to_owned(), args: vec!["nvprofile".into()] },
        }
    }

    pub(crate) fn command(&self, root: &Path) -> Command {
        let mut child = command(&self.exe);
        child.current_dir(root).args(&self.args);
        child
    }

    /// To be read along by the launcher.
    fn shown(&self, root: &Path) -> Command {
        let mut child = self.command(root);
        child.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        child
    }

    /// For `Start-Process`, which puts the arguments together as they are.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn script(&self, root: &Path) -> String {
        let args: Vec<_> = self.args.iter().map(|arg| ps_single_quote(&if arg.contains(' ') { format!("\"{arg}\"") } else { arg.clone() })).collect();
        format!(
            "$p = Start-Process -FilePath {} -ArgumentList {} -WorkingDirectory {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            ps_single_quote(&self.exe.to_string_lossy()),
            args.join(","),
            ps_single_quote(&root.to_string_lossy()),
        )
    }
}

#[cfg(windows)]
pub(crate) fn run_nvprofile_elevated(exe: &Path, root: &Path) -> bool {
    let script = Profile::new(exe, root).script(root);
    command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .status()
        .is_ok_and(|s| s.success() || s.code() == Some(3))
}

#[cfg(not(windows))]
pub(crate) fn run_nvprofile_elevated(_exe: &Path, _root: &Path) -> bool {
    false
}

/// Warns in the launcher console before Play / Prepare Shaders when foreign
/// files (such as Victory/ReVictory or LarpCity shader packs) are mixed into
/// Whiskey's `shader-replace/` folder.
fn warn_foreign_shaders(config: &Config, root: &Path, output: &mut Output) {
    let Some(dir) = crate::pcsetup::resolve_shader_replace_dir(config, root) else {
        return;
    };
    let audit = crate::pcsetup::audit_shader_replace(&dir);
    if audit.foreign_files.is_empty() {
        return;
    }
    let marker = if audit.has_victory_marker {
        " (Victory / ReVictory shader pack detected)"
    } else {
        ""
    };
    output.note(&format!(
        "Warning: found {} foreign file(s) in shader-replace{marker} — foreign shader packs can cause missing pipelines or a black 3D world. Open PC Setup -> Remove foreign shaders to clean it.",
        audit.foreign_files.len(),
    ));
}

/// Silently ensures the NVIDIA driver shader-heap profile is registered for
/// the game's program before launching Play; prompts UAC once only when exit code 2
/// indicates the profile needs administrator privileges to be created/updated.
fn ensure_nvprofile(exe: &Path, root: &Path, output: &mut Output) {
    let is_nvidia = crate::hardware::detect()
        .gpu
        .is_some_and(|gpu| gpu.to_ascii_lowercase().contains("nvidia"));
    if !is_nvidia || !exe.is_file() {
        return;
    }
    let Ok(status) = Profile::new(exe, root).command(root).status() else {
        return;
    };
    if status.code() == Some(2) {
        output.message("Applying NVIDIA driver shader profile (UAC prompt)…");
        output.note("NVIDIA driver shader heap profile needs one-time administrator approval.");
        if run_nvprofile_elevated(exe, root) {
            output.note("NVIDIA driver shader heap profile applied.");
        } else {
            output.note("Skipped NVIDIA driver shader heap profile (elevation canceled or failed); continuing launch.");
        }
    }
}

pub fn runtime_dir(exe: &Path) -> Result<PathBuf> {
    config::validate_path("larpExe", exe)?;
    Ok(exe
        .parent()
        .context("The LARP executable needs a parent directory")?
        .to_owned())
}

fn resolve_runtime_dir(root: &Path, game_dir: &Path, subdir: &str, marker: &str) -> Option<PathBuf> {
    [root.join(subdir), game_dir.join("bin").join(subdir)]
        .into_iter()
        .find(|dir| dir.join(marker).is_file())
}

fn resolve_mfg_unlocker(
    root: &Path,
    game_dir: &Path,
    launch: &config::LaunchOptions,
    streamline_present: bool,
) -> Result<Option<PathBuf>> {
    if !launch.use_mfg_unlocker || !streamline_present {
        return Ok(None);
    }
    if !launch.mfg_unlocker.as_os_str().is_empty() {
        config::validate_path("mfgUnlocker", &launch.mfg_unlocker)?;
        return Ok(Some(launch.mfg_unlocker.clone()));
    }
    Ok([
        root.join("mfg").join("MFGUnlocker.dll"),
        game_dir.join("bin").join("mfg").join("MFGUnlocker.dll"),
    ]
    .into_iter()
    .find(|file| file.is_file()))
}

/// The MFG Unlocker's overlay settings, beside the working directory.
const MFG_UI_INI: &str = "RTX40MFG-UI.ini";

/// `text` (an `RTX40MFG-UI.ini`) with `[Overlay] FirstLaunchMenuShown=1`, so
/// the unlocker does not open its menu over the game on the first start, or
/// `None` when it already says so. Users still open it with its hotkey.
fn mfg_menu_marked_seen(text: &str) -> Option<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut section = String::new();
    let mut overlay_end = None;
    for (i, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_ascii_lowercase();
            continue;
        }
        if section == "[overlay]" {
            overlay_end = Some(i + 1);
            if let Some((key, value)) = trimmed.split_once('=') {
                if key.trim().eq_ignore_ascii_case("FirstLaunchMenuShown") {
                    if value.trim() == "1" {
                        return None;
                    }
                    *line = "FirstLaunchMenuShown=1".to_owned();
                    return Some(lines.join("\r\n") + "\r\n");
                }
            }
        }
    }
    match overlay_end.or_else(|| lines.iter().position(|l| l.trim().eq_ignore_ascii_case("[overlay]")).map(|i| i + 1)) {
        Some(at) => lines.insert(at, "FirstLaunchMenuShown=1".to_owned()),
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Overlay]".to_owned());
            lines.push("FirstLaunchMenuShown=1".to_owned());
        }
    }
    Some(lines.join("\r\n") + "\r\n")
}

fn overlay_theme_env(theme: &config::Theme) -> String {
    let mut parts = Vec::with_capacity(1 + theme.colors.len());
    parts.push(theme.preset.clone());
    for (key, value) in &theme.colors {
        parts.push(format!("{key}={value}"));
    }
    parts.join(";")
}

/// The `LARP_*` variables `prepare_command` sets (or leaves unset on purpose) from the
/// launcher's settings. The settings page's own launch keys (`SETTINGS` entries with an `env`,
/// such as `LARP_RESOLUTION`) are managed too, through [`is_managed_larp_env`].
const MANAGED_LARP_ENV_KEYS: &[&str] = &[
    "LARP_LOG",
    "LARP_GAME_DIR",
    "LARP_CACHE_DIR",
    "LARP_SHADER_REPLACE",
    "LARP_DATA_DIR",
    "LARP_DLSS_PATH",
    "LARP_FSR_PATH",
    "LARP_XESS_PATH",
    "LARP_STREAMLINE_DIR",
    "LARP_MNK_BINDINGS",
    "LARP_OVERLAY_THEME",
    "LARP_XESS_FG",
    "LARP_MFG_UNLOCKER",
    "LARP_DLSS_PRESET",
    "LARP_DLSS_INT8",
    "LARP_DLSS_INT8_DIR",
    "LARP_OWNED",
    "LARP_RT",
    "LARP_GI_ULTRA_RANGE",
    "LARP_SUBRENDER_WORKERS",
    "LARP_LAZY_PIPELINES",
    "LARP_PERF_OVERLAY",
    "LARP_ULTRAWIDE",
    "LARP_NO_TEARING",
    "LARP_VSYNC",
    "LARP_ASYNC_COMPUTE",
    "LARP_WEATHER_FIX",
    "LARP_RAIN_FIX",
    "LARP_DISTRICT_LOGOS",
    "LARP_DS_TRIGGERS",
    "LARP_DS_HAPTICS",
    "LARP_DS_TRIGGER_STRENGTH",
    "LARP_DS_LIGHTBAR",
    "LARP_MIP_BIAS",
    "LARP_TEXTURE_POLICY",
    "LARP_QUAD_PREWARM",
    "LARP_CACHE_MAX_GB",
    "LARP_D3D_IMPLICIT_CACHE",
    "LARP_DSTORAGE_CACHE_GB",
];

/// A `LARP_*` variable (its name in upper case) the launcher owns: cleared before each launch
/// so a value from an earlier run or the launcher's own environment cannot leak into this one.
/// Any other `LARP_*` variable is a user's diagnostic or tuning override and passes through.
fn is_managed_larp_env(upper_name: &str) -> bool {
    MANAGED_LARP_ENV_KEYS.contains(&upper_name)
        || SETTINGS
            .iter()
            .filter_map(|def| def.env)
            .any(|key| key.eq_ignore_ascii_case(upper_name))
}

fn prepare_args(mode: &str) -> &'static [&'static str] {
    match mode {
        "fast" => &[],
        "balanced" => &["--prepare-mode", "balanced"],
        _ => &["--pipelines"],
    }
}

fn prepare_command(config: &Config, root: &Path, kind: Kind) -> Result<Command> {
    let paths = &config.paths;
    ensure!(
        !config::is_launcher_exe(&paths.larp_exe),
        "NEAT Executable is set to neat-launcher.exe (the launcher itself). Select neat.exe in Settings -> Game & Paths."
    );
    let mut child = command(&paths.larp_exe);
    child.current_dir(root);
    child
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Clear only the launcher's own `LARP_*` keys: user overrides such as
    // `LARP_PIPELINE_WORKERS` or `LARP_RT_FAST_TRACE` reach the game (#57, #66).
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if is_managed_larp_env(&name) {
            child.env_remove(key);
        }
    }
    child.env("LARP_LOG", "info").env("NO_COLOR", "1");
    if kind == Kind::Profile {
        return Ok(child);
    }

    config::validate_path("gameDir", &paths.game_dir)?;
    config::validate_path("cacheDir", &paths.cache_dir)?;
    config::validate_path("shaderReplace", &paths.shader_replace)?;

    fs::create_dir_all(&paths.cache_dir).context("Creating the shader cache directory")?;
    child
        .env("LARP_GAME_DIR", &paths.game_dir)
        .env("LARP_CACHE_DIR", &paths.cache_dir);
    let source_shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
    let shader_replace = if !paths.shader_replace.as_os_str().is_empty() {
        if !paths.shader_replace.is_dir() {
            anyhow::bail!(
                "The configured shader-replace folder does not exist: {}. Extract the full neat-win64.zip archive or fix Shader Replacements in Settings -> Advanced.",
                paths.shader_replace.display()
            );
        }
        Some(paths.shader_replace.clone())
    } else {
        [root.join("shader-replace"), source_shaders]
            .into_iter()
            .find(|path| path.is_dir())
    };
    if let Some(dir) = shader_replace {
        child.env("LARP_SHADER_REPLACE", dir);
    } else if !native::present(root) {
        anyhow::bail!(
            "Missing 'shader-replace' folder next to neat.exe ({}). Extract the full neat-win64.zip archive (including the shader-replace folder) into one folder, not just the .exe files.",
            root.join("shader-replace").display()
        );
    }
    if let Some(cap) = config.launch.cache_max_gb {
        child.env("LARP_CACHE_MAX_GB", cap.to_string());
    }
    if config.launch.disable_d3d_implicit_cache {
        child.env("LARP_D3D_IMPLICIT_CACHE", "0");
    }
    if paths.data_dir.is_absolute() {
        // Preparation reads the same settings.ini (including postfx_strips) as Play.
        child.env("LARP_DATA_DIR", &paths.data_dir);
    }
    if kind == Kind::Shaders {
        return Ok(child);
    }

    config::validate_path("bindings", &paths.bindings)?;
    let data = config::data_dir(&paths.data_dir)?;
    child.env("LARP_DATA_DIR", data);
    let dlss_dir = resolve_runtime_dir(root, &paths.game_dir, "dlss", "nvngx_dlss.dll")
        .unwrap_or_else(|| root.join("dlss"));
    let xess_dir = resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess.dll")
        .or_else(|| resolve_runtime_dir(root, &paths.game_dir, "xess", "libxess_fg.dll"))
        .unwrap_or_else(|| root.join("xess"));
    let streamline_dir =
        resolve_runtime_dir(root, &paths.game_dir, "streamline", "sl.interposer.dll");
    child
        .env("LARP_DLSS_PATH", dlss_dir)
        .env("LARP_XESS_PATH", &xess_dir);
    if let Some(ref dir) = streamline_dir {
        child.env("LARP_STREAMLINE_DIR", dir);
    }
    let bindings_file = if !paths.bindings.as_os_str().is_empty() {
        Some(paths.bindings.clone())
    } else {
        let candidate = paths.game_dir.join("bindings.ini");
        if candidate.is_file() {
            Some(candidate)
        } else if crate::bindings::save(&candidate, crate::bindings::Bindings::default()).is_ok() {
            Some(candidate)
        } else {
            let fallback = paths.data_dir.join("bindings.ini");
            if fallback.is_file()
                || crate::bindings::save(&fallback, crate::bindings::Bindings::default()).is_ok()
            {
                Some(fallback)
            } else {
                None
            }
        }
    };
    if let Some(bindings) = bindings_file {
        child.env("LARP_MNK_BINDINGS", bindings);
    }
    child.env("LARP_OVERLAY_THEME", overlay_theme_env(&config.theme));

    let launch = &config.launch;
    let saved_settings = crate::settings::load(&paths.data_dir).unwrap_or_default();
    let xess_fg_mult = if saved_settings
        .get("frame_generator")
        .map(String::as_str)
        == Some("xess")
    {
        match saved_settings.get("frame_generation").map(String::as_str) {
            Some("2x") => Some("2"),
            Some("3x") => Some("3"),
            Some("4x") => Some("4"),
            _ => None,
        }
    } else {
        None
    };
    if let Some(mult) = xess_fg_mult {
        child.env("LARP_XESS_FG", mult);
    } else if let Some(mfg) =
        resolve_mfg_unlocker(root, &paths.game_dir, launch, streamline_dir.is_some())?
    {
        child.env("LARP_MFG_UNLOCKER", mfg);
        // Whiskey already configures the unlocker: keep its first-launch menu closed.
        let ini = root.join(MFG_UI_INI);
        let text = fs::read_to_string(&ini).unwrap_or_default();
        if let Some(seen) = mfg_menu_marked_seen(&text) {
            if let Err(error) = fs::write(&ini, seen) {
                eprintln!("could not write {}: {error}", ini.display());
            }
        }
    }
    if launch.resolution != DEFAULT {
        let resolution = SETTINGS.iter().find(|def| def.key == "resolution").unwrap();
        child.env(resolution.env.unwrap(), &launch.resolution);
    }
    if launch.dlss_preset != DEFAULT {
        child.env("LARP_DLSS_PRESET", &launch.dlss_preset);
    }
    if launch.dlss_int8 != "off" {
        let dir = resolve_runtime_dir(root, &paths.game_dir, "dlss-int8", "dlssg_sm86.dll")
            .unwrap_or_else(|| root.join("dlss-int8"));
        child
            .env("LARP_DLSS_INT8", &launch.dlss_int8)
            .env("LARP_DLSS_INT8_DIR", dir);
    }
    let owned = [
        (launch.ultimate_edition, "9PN4LLBR8RCH"),
        (launch.vice_city_pack, "9PLVSSH8849X"),
    ]
    .into_iter()
    .filter_map(|(owned, id)| owned.then_some(id))
    .collect::<Vec<_>>();
    if !owned.is_empty() {
        child.env("LARP_OWNED", owned.join(","));
    }

    child
        .env("LARP_RT", "hardware")
        .env(
            "LARP_SUBRENDER_WORKERS",
            match launch.subrender_workers {
                0 => "auto".to_owned(),
                n => n.to_string(),
            },
        )
        .env(
            "LARP_LAZY_PIPELINES",
            if launch.lazy_pipelines { "1" } else { "0" },
        )
        .env(
            "LARP_PERF_OVERLAY",
            if launch.perf_overlay { "1" } else { "0" },
        )
        .env("LARP_ULTRAWIDE", if launch.ultrawide { "1" } else { "0" });
    if !launch.allow_tearing {
        child.env("LARP_NO_TEARING", "1");
    }
    if launch.vsync {
        child.env("LARP_VSYNC", "1");
    }
    if !launch.async_compute {
        child.env("LARP_ASYNC_COMPUTE", "0");
    }
    // (The native program has it on without a word from us.)
    child.env("LARP_WEATHER_FIX", if launch.weather_fix { "1" } else { "0" });
    if launch.rain_fix {
        child.env("LARP_RAIN_FIX", "1");
    }
    if launch.gi_ultra_range != "medium" {
        child.env("LARP_GI_ULTRA_RANGE", &launch.gi_ultra_range);
    }
    if launch.district_logos {
        child.env("LARP_DISTRICT_LOGOS", "1");
    }
    // DualSense: left unset when on, so they turn on only while a PlayStation
    // pad is connected (`1` would force the PS5 rumble curve on Xbox pads too).
    if !launch.ds_triggers {
        child.env("LARP_DS_TRIGGERS", "0");
    }
    if !launch.ds_haptics {
        child.env("LARP_DS_HAPTICS", "0");
    }
    if matches!(launch.ds_trigger_strength.as_str(), "strong" | "medium" | "weak" | "off") {
        child.env("LARP_DS_TRIGGER_STRENGTH", &launch.ds_trigger_strength);
    }
    if launch.ds_lightbar != "dynamic" && !launch.ds_lightbar.is_empty() {
        child.env("LARP_DS_LIGHTBAR", &launch.ds_lightbar);
    }
    let mip_bias = launch.mip_bias_value();
    if mip_bias != "stable" && !mip_bias.is_empty() {
        child.env("LARP_MIP_BIAS", mip_bias);
    }
    if launch.texture_policy != "off" && !launch.texture_policy.is_empty() {
        child.env("LARP_TEXTURE_POLICY", &launch.texture_policy);
    }
    if launch.quad_prewarm != "masked" && !launch.quad_prewarm.is_empty() {
        child.env("LARP_QUAD_PREWARM", &launch.quad_prewarm);
    }
    if let Some(cap) = launch.dstorage_cache_gb {
        child.env("LARP_DSTORAGE_CACHE_GB", cap.to_string());
    }
    if kind == Kind::Pipelines {
        return Ok(child);
    }

    child
        .arg("run")
        .arg(paths.game_dir.join(GAME_EXE))
        .arg("--execute")
        .args(["--console", &launch.console]);
    for (flag, value) in [
        ("--stream-budget", launch.stream_budget),
        ("--card-budget", launch.card_budget),
    ] {
        if let Some(value) = value {
            child.arg(flag).arg(value.to_string());
        }
    }
    child.arg("--");
    if launch.skip_intro {
        child.arg("-skipToIIS");
    }
    Ok(child)
}

fn parse_kv_u32(line: &str, key: &str) -> Option<u32> {
    let needle = format!("{key}=");
    let pos = line.find(&needle)?;
    let rest = &line[pos + needle.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn observe_workers(line: &str, status: &mut Status) -> bool {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("COMPILE_LIMIT ") {
        let mut parts = rest.split_whitespace();
        let reason = parts.next().unwrap_or("");
        let count = parts.next().and_then(|n| n.parse::<u32>().ok());
        match (reason, count) {
            ("commit", Some(n)) => {
                status.workers = Some(n);
                status.workers_note = Some("commit limit".into());
                return true;
            }
            ("ram", Some(n)) => {
                status.workers = Some(n);
                status.workers_note = Some("RAM limit".into());
                return true;
            }
            ("none", _) => {
                if status.workers_max.is_some() {
                    status.workers = status.workers_max;
                }
                status.workers_note = None;
                return true;
            }
            _ => {}
        }
    }
    if trimmed.contains("host pipeline workers: started") {
        let steady = parse_kv_u32(trimmed, "workers");
        let held = parse_kv_u32(trimmed, "while_held");
        if let Some(active) = held.or(steady) {
            let max = steady.map_or(active, |s| s.max(active));
            status.workers = Some(active);
            status.workers_max = Some(max);
            status.workers_note = None;
            return true;
        }
    }
    if trimmed.contains("host pipeline workers: low Windows memory headroom") {
        if let Some(n) = parse_kv_u32(trimmed, "workers") {
            status.workers = Some(n);
            status.workers_note = Some("low memory".into());
            return true;
        }
    }
    if trimmed.starts_with("timing ") {
        if let Some(n) = parse_kv_u32(trimmed, "workers") {
            status.workers = Some(n);
            status.workers_max = Some(n);
            return true;
        }
    }
    false
}

fn default_shader_workers() -> u32 {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    ((logical * 3) / 4).clamp(2, 24) as u32
}

/// Offline `prepare-pipelines` worker budget when the game is closed:
/// reserves 2 GiB of physical RAM for Windows and allocates 1 worker per
/// 512 MiB of remaining free RAM, up to 3/4 of logical cores (capped at 24).
/// `whiskey.exe`'s live `BulkLimit` memory guard still throttles if free RAM
/// or commit ever drops below 2 GiB / 1 GiB.
fn offline_pipeline_workers_for(logical: usize, avail_phys: Option<u64>) -> u32 {
    const RESERVE: u64 = 2 << 30;
    const PER_WORKER: u64 = 512 << 20;
    let cpu_cap = ((logical * 3) / 4).clamp(4, 24);
    let ram_cap = match avail_phys {
        Some(avail) => (avail.saturating_sub(RESERVE) / PER_WORKER) as usize,
        None => cpu_cap.min(8),
    };
    ram_cap.min(cpu_cap).max(2) as u32
}

#[cfg(windows)]
fn avail_physical_ram() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: sized Win32 struct filled by GlobalMemoryStatusEx.
    unsafe { GlobalMemoryStatusEx(&mut mem).ok()? };
    Some(mem.ullAvailPhys)
}

#[cfg(not(windows))]
fn avail_physical_ram() -> Option<u64> {
    None
}

fn offline_pipeline_workers() -> u32 {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    offline_pipeline_workers_for(logical, avail_physical_ram())
}

fn user_set_pipeline_workers() -> bool {
    ["LARP_PIPELINE_WORKERS", "LARP_PRELOAD_THREADS", "LARP_PRELOAD_CPU"]
        .into_iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

fn progress(text: &str) -> Option<(u64, u64)> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("PROGRESS ") {
        let (done, total) = rest.split_whitespace().next()?.split_once('/')?;
        let (done, total): (u64, u64) = (done.parse().ok()?, total.parse().ok()?);
        return (total > 0).then_some((done.min(total), total));
    }
    if let Some(rest) = text.strip_prefix("programs ") {
        let (done, total) = rest.trim().split_once(" translated of ")?;
        let (done, total): (u64, u64) = (
            done.parse().ok()?,
            total.split_whitespace().next()?.parse().ok()?,
        );
        return (total > 0).then_some((done.min(total), total));
    }
    None
}

fn read_lines(stream: impl Read, source: &'static str, output: mpsc::Sender<Line>) {
    let mut reader = BufReader::new(stream);
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&bytes)
                    .trim_end_matches(['\n', '\r'])
                    .to_owned();
                if output.send(Line { source, text }).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = output.send(Line {
                    source,
                    text: format!("Reading process output: {error}"),
                });
                break;
            }
        }
    }
}

struct RunReport {
    exit: ExitStatus,
    unknown_prepare: bool,
    compatibility_mode: bool,
    /// The first Rust panic Whiskey printed (`panicked at <file>:<line>`), if any.
    panic: Option<String>,
    /// Whiskey's own crash report lines (`larp: unhandled exception …` and the
    /// `title said:` lines after it), when the run ended on a fault.
    fault: Vec<String>,
    /// Terminal host D3D12 device-removal HRESULT from this process, if any.
    removal_reason: Option<u32>,
    /// Why the native program did not start, in its own words.
    refusal: Option<String>,
    /// The last line on the standard error: where the tools of the native program say what is wrong.
    last_error: Option<String>,
}

enum RunOutcome {
    Finished(RunReport),
    /// `Kind::Play` was spawned detached and the launcher is exiting.
    Detached,
}

/// Spawns `command` detached from the launcher, routing stdout and stderr
/// directly to `log` (never pipes, so exiting the launcher cannot trigger
/// `ERROR_BROKEN_PIPE` panics in `whiskey.exe`).
fn spawn_detached_to_log(command: &mut Command, log: &File) -> Result<Child> {
    let stdout = log.try_clone().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let stderr = log.try_clone().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .context("Starting the game")
}

/// The native program says within this time why it cannot start; until then the launcher stays to show it.
const STARTS_WITHIN: Duration = Duration::from_secs(8);

struct Output {
    app: AppHandle,
    log: File,
    log_path: PathBuf,
    status: Status,
}

impl Output {
    fn message(&mut self, message: impl Into<String>) {
        self.status.message = message.into();
        let _ = self.app.emit("process-status", &self.status);
    }

    fn lines(&mut self, lines: &[Line]) {
        for line in lines {
            let _ = writeln!(self.log, "[{}] {}", line.source, line.text);
        }
        let _ = self.app.emit("process-log", lines);
    }

    fn note(&mut self, text: impl Into<String>) {
        self.lines(&[Line {
            source: "launcher",
            text: text.into(),
        }]);
    }
}

impl Runner {
    pub fn busy(&self) -> bool {
        self.active.lock().unwrap().kind.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.active.lock().unwrap().kind.is_some()
    }

    pub fn stop(&self) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if active.kind.is_some() {
            active.cancelled = true;
            if let Some(child) = active.child.as_mut()
                && child.try_wait()?.is_none()
            {
                child.kill().context("Stopping neat.exe")?;
            }
        }
        Ok(())
    }

    pub fn start(
        &self,
        app: AppHandle,
        base: &Path,
        config: Config,
        kind: Kind,
        changes: Values,
    ) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        ensure!(active.kind.is_none(), "An operation is already running");
        config.validate()?;
        let root = runtime_dir(&config.paths.larp_exe)?;
        if matches!(kind, Kind::Play | Kind::Pipelines) {
            let dir = config::data_dir(&config.paths.data_dir)?;
            if !settings::path(&dir).exists() {
                settings::save(&dir, &settings::default_values())?;
            }
            if !changes.is_empty() {
                settings::save(&dir, &changes)?;
            }
        }
        let first = prepare_command(&config, &root, kind)?;
        let logs = base.join("logs");
        fs::create_dir_all(&logs)?;
        let log_path = logs.join("launcher.log");
        let log = OpenOptions::new().create(true).append(true).open(&log_path)?;
        let initial_workers = (kind == Kind::Shaders).then(default_shader_workers);
        let mut output = Output {
            app,
            log,
            log_path,
            status: Status {
                kind,
                active: true,
                message: String::new(),
                done: None,
                total: None,
                workers: initial_workers,
                workers_max: initial_workers,
                workers_note: None,
                failed: false,
            },
        };
        *active = Active {
            kind: Some(kind),
            child: None,
            cancelled: false,
        };
        drop(active);
        let runner = self.clone();
        output.message(format!("Starting {}", kind.label()));
        thread::spawn(move || {
            output.note(format!(
                "{} • {}",
                kind.label(),
                config.paths.larp_exe.display()
            ));
            let result = runner.run(first, &config, &root, &mut output);
            if matches!(result, Ok(RunOutcome::Detached)) {
                let mut active = runner.active.lock().unwrap();
                output.status.active = false;
                let _ = output.log.flush();
                *active = Active::default();
                drop(active);
                output.app.exit(0);
                return;
            }
            let mut active = runner.active.lock().unwrap();
            output.status.active = false;
            output.status.kind = kind;
            let message = if active.cancelled {
                if kind == Kind::Play {
                    "Game stopped".into()
                } else {
                    "Operation canceled".into()
                }
            } else {
                match result {
                    Ok(RunOutcome::Detached) => unreachable!(),
                    Ok(RunOutcome::Finished(report)) if report.exit.success() && report.compatibility_mode => {
                        "Shader translation finished in compatibility mode".into()
                    }
                    Ok(RunOutcome::Finished(report)) if report.exit.success() => format!("{} finished", kind.label()),
                    Ok(RunOutcome::Finished(report)) if kind == Kind::Profile && report.exit.code() == Some(3) => {
                        "NVIDIA shader profile needs no changes".into()
                    }
                    Ok(RunOutcome::Finished(report)) => {
                        output.status.failed = true;
                        if kind == Kind::Profile && report.exit.code() == Some(2) {
                            "NVIDIA shader profile requires administrator rights".into()
                        } else {
                            diagnose_exit(kind, &report, &root, &config.paths.data_dir)
                        }
                    }
                    Err(error) => {
                        output.status.failed = true;
                        format!("{error:#}")
                    }
                }
            };
            output.note(&message);
            output.message(message);
            *active = Active::default();
        });
        Ok(())
    }

    fn run(
        &self,
        mut first: Command,
        config: &Config,
        root: &Path,
        output: &mut Output,
    ) -> Result<RunOutcome> {
        let kind = output.status.kind;
        if kind != Kind::Profile
            && let Some(native) = Native::find(config, root)
        {
            if kind == Kind::Play {
                ensure_nvprofile(&config.paths.larp_exe, root, output);
            }
            return self.run_native(&native, &first, config, output);
        }
        match kind {
            Kind::Play => {
                warn_foreign_shaders(config, root, output);
                ensure_nvprofile(&config.paths.larp_exe, root, output);
                if config.launch.close_on_launch {
                    ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
                    spawn_detached_to_log(&mut first, &output.log)?;
                    output.note("Game started; closing launcher to free memory.");
                    return Ok(RunOutcome::Detached);
                }
            }
            Kind::Shaders => {
                warn_foreign_shaders(config, root, output);
                first
                    .arg("prepare-shaders")
                    .arg(&config.paths.game_dir)
                    .args(prepare_args(&config.launch.prepare_mode));
            }
            Kind::Pipelines => {
                warn_foreign_shaders(config, root, output);
                if !user_set_pipeline_workers() {
                    let workers = offline_pipeline_workers();
                    first.env("LARP_PIPELINE_WORKERS", workers.to_string());
                }
                first
                    .arg("prepare-pipelines")
                    .arg(&config.paths.game_dir);
            }
            Kind::Profile => {
                first = Profile::new(&config.paths.larp_exe, root).shown(root);
            }
        };
        let report = self.execute(first, output)?;
        if kind == Kind::Profile
            && report.exit.code() == Some(2)
            && !self.active.lock().unwrap().cancelled
        {
            output.message("Applying NVIDIA shader profile (UAC prompt)…");
            if run_nvprofile_elevated(&config.paths.larp_exe, root) {
                return self.execute(Profile::new(&config.paths.larp_exe, root).shown(root), output).map(RunOutcome::Finished);
            }
        }
        if kind == Kind::Shaders
            && !report.exit.success()
            && report.unknown_prepare
            && !self.active.lock().unwrap().cancelled
        {
            output.status.done = None;
            output.status.total = None;
            output.message("Translating shaders in compatibility mode");
            output.note("This LARP build uses translate --pipelines. Compatibility mode reports shader and pipeline results, and may leave the gameplay cache unchanged.");
            let mut fallback = prepare_command(config, root, kind)?;
            fallback
                .arg("translate")
                .arg(&config.paths.game_dir)
                .arg("--pipelines");
            let mut report = self.execute(fallback, output)?;
            report.compatibility_mode = true;
            return Ok(RunOutcome::Finished(report));
        }
        if kind == Kind::Pipelines
            && !report.exit.success()
            && report.unknown_prepare
            && !self.active.lock().unwrap().cancelled
        {
            anyhow::bail!("This neat.exe does not support offline prepare-pipelines.");
        }
        Ok(RunOutcome::Finished(report))
    }

    /// The same with the native program: what is missing of it is made first.
    fn run_native(&self, native: &Native, base: &Command, config: &Config, output: &mut Output) -> Result<RunOutcome> {
        let kind = output.status.kind;
        let mut steps = native.missing();
        if kind == Kind::Shaders && !steps.contains(&native::Step::Shaders) {
            // (Asked for: with the pipelines met since.)
            steps.push(native::Step::Shaders);
        }
        let mut last = None;
        for step in steps {
            // (The launcher shows it as what it is, also before the game starts.)
            output.status.kind = Kind::Shaders;
            output.status.done = None;
            output.status.total = None;
            output.message(step.says());
            let report = self.execute(native.make(step, base)?, output)?;
            ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
            if !report.exit.success() {
                let why = report.last_error.unwrap_or_else(|| format!("exit code {}", report.exit.code().unwrap_or(-1)));
                anyhow::bail!("{} failed: {why}", step.says());
            }
            native.made(step)?;
            last = Some(report);
        }
        output.status.kind = kind;
        output.status.done = None;
        output.status.total = None;
        if kind == Kind::Shaders {
            return Ok(RunOutcome::Finished(last.context("Nothing was prepared")?));
        }
        let mut title = native.title(base)?;
        if kind == Kind::Pipelines {
            title.env("LARP_PC_RENDER_COMPILE", "1");
            return self.execute(title, output).map(RunOutcome::Finished);
        }
        let launch = &config.launch;
        title.env("LARP_CONSOLE", &launch.console);
        if launch.subrender_workers == 0 {
            // (Unset, the program fits them to the processor.)
            title.env_remove("LARP_SUBRENDER_WORKERS");
        }
        if let Some(megabytes) = launch.stream_budget {
            title.env("LARP_STREAM_BUDGET_MB", megabytes.to_string());
        }
        if launch.skip_intro {
            title.arg("-skipToIIS");
        }
        if !launch.close_on_launch {
            return self.execute(title, output).map(RunOutcome::Finished);
        }
        ensure!(!self.active.lock().unwrap().cancelled, "Operation canceled");
        output.message("Starting the game");
        let before = output.log.metadata().map_or(0, |log| log.len());
        let mut child = spawn_detached_to_log(&mut title, &output.log)?;
        let began = Instant::now();
        while began.elapsed() < STARTS_WITHIN {
            thread::sleep(Duration::from_millis(100));
            if self.active.lock().unwrap().cancelled {
                let _ = child.kill();
                anyhow::bail!("Operation canceled");
            }
            if let Some(exit) = child.try_wait()? {
                let said = read_from(&output.log_path, before);
                ensure!(exit.success(), "{}", native::why(&said).unwrap_or_else(|| diagnose_exit_code(kind, exit.code(), &said)));
                break;
            }
        }
        output.note("Game started; closing launcher to free memory.");
        Ok(RunOutcome::Detached)
    }

    fn execute(&self, mut command: Command, output: &mut Output) -> Result<RunReport> {
        let mut active = self.active.lock().unwrap();
        ensure!(!active.cancelled, "Operation canceled");
        let program = Path::new(command.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut child = command.spawn().with_context(|| format!("Starting {program}"))?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        active.child = Some(child);
        drop(active);

        if output.status.kind == Kind::Play {
            output.message("Game running");
        } else if output.status.kind == Kind::Profile {
            output.message("Applying NVIDIA shader profile");
        } else if output.status.kind == Kind::Pipelines {
            output.message("Compiling pipelines");
        } else if !["Translating", "Preparing"].iter().any(|begins| output.status.message.starts_with(begins)) {
            output.message("Preparing shaders");
        }
        let (send, receive) = mpsc::channel();
        let error_send = send.clone();
        thread::spawn(move || read_lines(stdout, "stdout", send));
        thread::spawn(move || read_lines(stderr, "stderr", error_send));
        let mut unknown_prepare = false;
        let mut panic: Option<String> = None;
        let mut fault: Vec<String> = Vec::new();
        let mut removal_reason: Option<u32> = None;
        let mut refusal = None;
        let mut last_error = None;
        let mut exit = None;
        let mut disconnected = false;
        let mut exited_at = None;
        while exit.is_none() || !disconnected {
            let mut lines = Vec::new();
            match receive.recv_timeout(Duration::from_millis(60)) {
                Ok(line) => lines.push(line),
                Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for _ in 0..255 {
                match receive.try_recv() {
                    Ok(line) => lines.push(line),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let mut update = None;
            let mut workers_changed = false;
            for line in &lines {
                let lower = line.text.to_ascii_lowercase();
                if line.source == "stderr" && !line.text.trim().is_empty() {
                    last_error = Some(line.text.trim().to_owned());
                }
                if let Some(why) = native::why(&line.text) {
                    refusal = Some(why);
                }
                if removal_reason.is_none() && lower.contains("dxgi_removal_reason=") {
                    removal_reason = host_removal_reason(&lower);
                }
                if panic.is_none()
                    && let Some(at) = lower.find("panicked at ")
                {
                    panic = Some(line.text[at..].trim().to_owned());
                }
                if (fault.is_empty() && lower.contains("larp: unhandled exception"))
                    || (!fault.is_empty() && fault.len() < 4 && lower.trim_start().starts_with("title said:"))
                {
                    fault.push(line.text.trim().trim_start_matches("larp: ").to_owned());
                }
                unknown_prepare |= (lower.contains("prepare-shaders") || lower.contains("prepare-pipelines"))
                    && (lower.contains("unrecognized subcommand")
                        || lower.contains("unknown command")
                        || lower.contains("unexpected argument")
                        || lower.contains("unknown subcommand"));
                if matches!(output.status.kind, Kind::Shaders | Kind::Pipelines) {
                    if observe_workers(&line.text, &mut output.status) {
                        workers_changed = true;
                    }
                    if let Some((done, total)) = progress(&line.text) {
                        output.status.done = Some(done);
                        output.status.total = Some(total);
                        update = Some(line.text.clone());
                    } else if lower.starts_with("containers ") || lower.starts_with("programs ") {
                        update = Some(line.text.clone());
                    }
                }
            }
            if !lines.is_empty() {
                output.lines(&lines);
            }
            if let Some(message) = update {
                output.message(message);
            } else if workers_changed {
                let _ = output.app.emit("process-status", &output.status);
            }
            if exit.is_none() {
                exit = self
                    .active
                    .lock()
                    .unwrap()
                    .child
                    .as_mut()
                    .unwrap()
                    .try_wait()?;
                if exit.is_some() {
                    exited_at = Some(Instant::now());
                }
            }
            if exited_at.is_some_and(|time| time.elapsed() > Duration::from_secs(1)) {
                break;
            }
            if disconnected && exit.is_none() {
                thread::sleep(Duration::from_millis(60));
            }
        }
        self.active.lock().unwrap().child = None;
        Ok(RunReport {
            exit: exit.unwrap(),
            unknown_prepare,
            compatibility_mode: false,
            panic,
            fault,
            removal_reason,
            refusal,
            last_error,
        })
    }
}

/// What was written to `log` behind its first `from` bytes.
fn read_from(log: &Path, from: u64) -> String {
    let mut bytes = Vec::new();
    if let Ok(mut file) = File::open(log)
        && file.seek(SeekFrom::Start(from)).is_ok()
    {
        let _ = file.take(1 << 20).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn read_recent_crash_tail(root: &Path, data_dir: &Path) -> String {
    let mut candidates = Vec::new();
    if !data_dir.as_os_str().is_empty() {
        candidates.push(data_dir.join("7952987A").join("crashes.log"));
    }
    if let Ok(default_dir) = config::data_dir(root) {
        candidates.push(default_dir.join("7952987A").join("crashes.log"));
    }
    let Some(path) = candidates.into_iter().find(|p| p.is_file()) else {
        return String::new();
    };
    let Ok(meta) = fs::metadata(&path) else {
        return String::new();
    };
    if let Ok(modified) = meta.modified()
        && modified.elapsed().is_ok_and(|age| age > Duration::from_secs(120))
    {
        return String::new();
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(24);
    lines[start..].join("\n")
}

fn diagnose_exit(kind: Kind, report: &RunReport, root: &Path, data_dir: &Path) -> String {
    if let Some(why) = &report.refusal {
        return why.clone();
    }
    if let Some(reason) = report.removal_reason {
        return removal_message(reason, report.exit.code());
    }
    if let Some(panic) = &report.panic {
        return diagnose_panic(kind, report.exit.code(), panic);
    }
    let mut tail = read_recent_crash_tail(root, data_dir);
    for line in &report.fault {
        tail.push('\n');
        tail.push_str(line);
    }
    diagnose_exit_code(kind, report.exit.code(), &tail)
}

/// Whiskey stopped on an internal error of its own (a Rust panic). Those also
/// end with 0xC0000409 (a panic on a thread that cannot unwind) or exit code
/// 101, which must not be reported as a VRAM, pagefile or GPU problem.
fn diagnose_panic(kind: Kind, code: Option<i32>, panic: &str) -> String {
    let code = code.map(|raw| format!(" ({:#010x})", raw as u32)).unwrap_or_default();
    let mut at: String = panic.chars().take(160).collect();
    if at.len() < panic.len() {
        at.push('…');
    }
    format!(
        "{} stopped on an internal NEAT error{code}: {at}. Update NEAT to the latest version; if it still happens, report it on GitHub with your logs (Console → Open Logs Folder).",
        kind.label()
    )
}

fn host_removal_reason(line: &str) -> Option<u32> {
    let (_, tail) = line.split_once("; dxgi_removal_reason=0x")?;
    let digits = tail.split(|c: char| !c.is_ascii_hexdigit()).next()?;
    if digits.len() != 8 {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().filter(|v| *v >= 0x8000_0000)
}

fn removal_message(reason: u32, exit: Option<i32>) -> String {
    let name = match reason {
        0x887A_0001 => "DXGI_ERROR_INVALID_CALL",
        0x887A_0005 => "DXGI_ERROR_DEVICE_REMOVED",
        0x887A_0006 => "DXGI_ERROR_DEVICE_HUNG",
        0x887A_0007 => "DXGI_ERROR_DEVICE_RESET",
        0x887A_0020 => "DXGI_ERROR_DRIVER_INTERNAL_ERROR",
        _ => "D3D12 device removed",
    };
    let wrapper = exit
        .map(|v| v as u32)
        .filter(|v| *v != reason)
        .map(|v| format!(" (process exit 0x{v:08X})"))
        .unwrap_or_default();
    format!(
        "{name} 0x{reason:08X}{wrapper}. Please keep the latest log from Console → Open Logs Folder. Include the error, GPU, driver version, Frame Generation setting and scene in your report. Redact personal paths."
    )
}

fn diagnose_exit_code(kind: Kind, code: Option<i32>, crash_tail: &str) -> String {
    let Some(raw) = code else {
        return format!("{} ended unexpectedly", kind.label());
    };
    let hex = raw as u32;
    if matches!(hex, 0x887A_0001 | 0x887A_0005..=0x887A_0007 | 0x887A_0020) {
        return removal_message(hex, code);
    }
    let lower = crash_tail.to_ascii_lowercase();
    if lower.contains("os error 1455")
        || lower.contains("paging file is too small")
        || lower.contains("llvm error: out of memory")
    {
        return "Windows ran out of virtual memory / pagefile (os error 1455): Your Windows commit limit was exhausted. Set Windows pagefile to System Managed in PC Setup (with 20+ GB free on your Windows drive), close heavy background apps, and restart Windows.".into();
    }
    match hex {
        0xC000_0005 if kind == Kind::Shaders => {
            "Shader preparation crashed (0xC0000005). Click Prepare Shaders again: finished shaders are kept, so it continues where it stopped. If it keeps crashing, update your GPU driver, set your Windows pagefile to System Managed, and close other heavy apps.".into()
        }
        0xC000_0005 if kind == Kind::Pipelines => {
            "Pipeline compilation crashed (0xC0000005). Click Compile Pipelines again: finished blobs are kept, so it continues where it stopped. If it keeps crashing, update your GPU driver, set your Windows pagefile to System Managed, and close other heavy apps.".into()
        }
        0xC000_0005 => {
            if lower.contains("+0x2215c35") || lower.contains("+0x23cf683") {
                "30-Second Hang Watchdog (0xC0000005): A game frame or shader/pipeline compile stalled for over 30s. Click Play again — compiled shaders are already saved. If it happens mid-game, close heavy background apps and check crashes.log.".into()
            } else if lower.contains("amdxc64.dll") {
                "Crash (0xC0000005 in a non-NVIDIA shader compiler): NEAT supports NVIDIA GPUs only.".into()
            } else if lower.contains("nvwgf2umx.dll") || lower.contains("sl.interposer") || lower.contains("mfgunlocker") {
                "Crash (0xC0000005 in NVIDIA / Frame Gen driver): Try turning off Built-in MFG-Unlocker or Frame Generation, and update your NVIDIA driver.".into()
            } else if lower.contains("larp-image-") {
                "Crash (0xC0000005 inside game code): Check that your Windows pagefile is System Managed (at least 2x RAM) and verify your game .rpf files are not corrupted.".into()
            } else {
                "Crash (0xC0000005 access violation): Try disabling Built-in MFG-Unlocker in Settings -> Upscaling, ensure Windows pagefile is System Managed, and check crashes.log in Open Logs Folder.".into()
            }
        }
        0xC000_0409 => {
            "NEAT stopped unexpectedly (0xC0000409). Check Console → Open Logs Folder for the final error before restarting.".into()
        }
        0x8000_0003 => {
            if lower.contains("+0x3e42541") {
                "Game Assertion (0x80000003): Missing data\\ttdb\\graphics\\ttdb_graphics.ttpf in your game folder. Re-verify your game dump.".into()
            } else if lower.contains("+0x2237178") || lower.contains("+0x2237320") {
                "Game Assertion (0x80000003): Missing or corrupted appdata0.rpf. Ensure game_scarlett_master.exe is in the same folder as your .rpf files.".into()
            } else if lower.contains("+0x2219650") {
                "Game Assertion (0x80000003): Series S does not support Native/DLAA upscaler mode. Set Upscaler Mode to Quality or Performance.".into()
            } else if lower.contains("+0x1ce6e13") || lower.contains("+0x29defb1") {
                "Game Assertion (0x80000003): Corrupted or truncated .rpf archive in your game folder. Re-copy your game files.".into()
            } else if lower.contains("+0x2215c35") || lower.contains("+0x23cf683") {
                "30-Second Hang Watchdog (0x80000003): First-time shader/pipeline compile took over 30s. Simply click Play again — compiled shaders are already saved!".into()
            } else {
                "Game Assertion / Breakpoint (0x80000003): Check data\\7952987A\\crashes.log for the +0x offset, or verify your game files.".into()
            }
        }
        0xE06D_7363 => diagnose_cpp_exception(kind, crash_tail),
        78 => {
            "Unsupported GPU (exit 78): Your GPU does not support DirectX 12 Hardware Ray Tracing (DXR), which the game requires (NVIDIA RTX 20-series or newer).".into()
        }
        _ => format!("{} ended with exit code {raw} ({hex:#010x})", kind.label()),
    }
}

/// An unhandled C++ exception (0xE06D7363): thrown by the game or by a graphics
/// component (driver, Streamline, frame generation). Whiskey's crash line names
/// what was thrown; it is shown, with a hint for the causes it points to.
fn diagnose_cpp_exception(kind: Kind, crash_tail: &str) -> String {
    let lower = crash_tail.to_ascii_lowercase();
    let thrown = crash_tail
        .lines()
        .find(|l| l.contains("0xe06d7363") || l.contains("0xE06D7363"))
        .and_then(|l| l.split_once("(C++ "))
        .map(|(_, rest)| rest.trim_end_matches(')').trim_end_matches(" thrown").to_owned());
    let said = crash_tail
        .lines()
        .filter_map(|l| l.trim().strip_prefix("title said:"))
        .map(str::trim)
        .find(|l| !l.is_empty());
    let mut message = format!(
        "{} stopped on an error the game or a graphics component did not handle (0xE06D7363)",
        kind.label()
    );
    if let Some(said) = said {
        let said: String = said.chars().take(140).collect();
        message.push_str(&format!(": the game said \"{said}\""));
    } else if let Some(thrown) = thrown {
        message.push_str(&format!(" ({thrown})"));
    }
    message.push_str(". ");
    let hint = if lower.contains("887a0005")
        || lower.contains("887a0006")
        || lower.contains("887a0007")
        || lower.contains("887a0020")
    {
        "A graphics device error appears in the crash log. Keep the full error and driver version from Console → Open Logs Folder."
    } else if lower.contains("d3d12 xdxr error") || lower.contains("887e0003") {
        "D3D12 / Agility SDK initialization failed: open Runtimes -> verify Direct3D 12 Agility SDK, set neat.exe to High Performance NVIDIA GPU in Windows Graphics Settings, and close overlays (RivaTuner/MSI Afterburner)."
    } else if lower.contains("8007000e") || lower.contains("bad_alloc") || lower.contains("out of memory") {
        "Windows ran out of memory: set your pagefile to System Managed and close other heavy apps."
    } else if lower.contains("sl.") || lower.contains("mfgunlocker") || lower.contains("nvngx") {
        "It came from DLSS / Frame Generation: turn off Built-in MFG-Unlocker or Frame Generation and update your NVIDIA driver."
    } else {
        "Update your GPU driver, try with Frame Generation and Built-in MFG-Unlocker off, and click Play again. If it keeps happening, report it on GitHub with your logs (Console -> Open Logs Folder)."
    };
    message.push_str(hint);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_administrator_is_asked_about_the_program_that_plays() {
        let root = Path::new(r"C:\Games\NEAT O'Neil");
        let old = Profile { exe: root.join("neat.exe"), args: vec!["nvprofile".into()] };
        assert!(old.script(root).contains("-ArgumentList 'nvprofile' -WorkingDirectory 'C:\\Games\\NEAT O''Neil'"), "{}", old.script(root));
        let native = Profile { exe: "hustler.exe".into(), args: vec!["driver-room".into(), r"C:\NEAT O'Neil\larp.exe".into()] };
        assert!(native.script(root).contains("-ArgumentList 'driver-room','\"C:\\NEAT O''Neil\\larp.exe\"'"), "{}", native.script(root));
    }

    #[test]
    fn removal_reasons_survive_wrapper_exits_and_stale_crash_text() {
        for (code, label) in [
            (0x887a_0001u32, "INVALID_CALL"),
            (0x887a_0005, "REMOVED"),
            (0x887a_0006, "HUNG"),
            (0x887a_0007, "RESET"),
            (0x887a_0020, "DRIVER_INTERNAL_ERROR"),
        ] {
            let direct = diagnose_exit_code(Kind::Play, Some(code as i32), "os error 1455");
            assert!(direct.contains(label) && direct.contains(&format!("0x{code:08X}")), "{direct}");
            let line = format!("error: device removed; dxgi_removal_reason=0x{code:08x}; debug layer");
            assert_eq!(host_removal_reason(&line), Some(code));
            let wrapped = removal_message(code, Some(101));
            assert!(
                wrapped.contains(label) && wrapped.contains("process exit 0x00000065"),
                "{wrapped}"
            );
        }
        for line in [
            "0x887a0006",
            "; dxgi_removal_reason=0x887a0",
            "; dxgi_removal_reason=0x887a00055",
            "; dxgi_removal_reason=0x00000000",
        ] {
            assert_eq!(host_removal_reason(line), None, "{line}");
        }
        let fail_fast = diagnose_exit_code(Kind::Play, Some(0xc000_0409u32 as i32), "");
        assert!(!fail_fast.contains("VRAM"), "{fail_fast}");
        assert!(fail_fast.contains("NEAT"), "{fail_fast}");
    }

    #[test]
    fn cpp_exceptions_show_what_was_thrown() {
        let tail = "unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc569a (C++ .J = 0x887e0003 thrown)\ntitle said: D3D12 XDXR Error:";
        let message = diagnose_exit_code(Kind::Play, Some(0xE06D_7363_u32 as i32), tail);
        assert!(message.contains("0xE06D7363"), "{message}");
        assert!(message.contains("D3D12 XDXR Error:"), "{message}");
        let message = diagnose_exit_code(Kind::Play, Some(0xE06D_7363_u32 as i32), "");
        assert!(message.contains("Update your GPU driver"), "{message}");
        assert!(!message.contains("exit code"), "{message}");
    }

    #[test]
    fn shader_prepare_crashes_get_their_own_advice() {
        let message = diagnose_exit_code(Kind::Shaders, Some(0xC000_0005_u32 as i32), "");
        assert!(message.contains("Prepare Shaders again"), "{message}");
        assert!(!message.contains("MFG"), "{message}");
        let pipe_msg = diagnose_exit_code(Kind::Pipelines, Some(0xC000_0005_u32 as i32), "");
        assert!(pipe_msg.contains("Compile Pipelines again"), "{pipe_msg}");
    }

    #[test]
    fn prepare_pipelines_uses_play_env_without_run_args() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(GAME_EXE), b"exe").unwrap();
        let config = Config {
            paths: config::Paths {
                game_dir: root.to_owned(),
                larp_exe: root.join("whiskey.exe"),
                data_dir: root.join("data"),
                cache_dir: root.join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        let cmd = prepare_command(&config, root, Kind::Pipelines).unwrap();
        assert_eq!(cmd.get_args().count(), 0, "Kind::Pipelines must not append Play run args");
        let vars: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            vars.get(std::ffi::OsStr::new("LARP_RT")).copied().flatten(),
            Some(std::ffi::OsStr::new("hardware"))
        );
        assert!(vars.contains_key(std::ffi::OsStr::new("LARP_DATA_DIR")));
    }

    #[test]
    fn offline_pipeline_workers_scale_with_free_ram_and_cores() {
        const GIB: u64 = 1 << 30;
        // 16 GB / 32-thread laptop with ~8.2 GiB free -> 12 workers (vs 5 with in-game cap)
        assert_eq!(offline_pipeline_workers_for(32, Some(8 * GIB + (200 << 20))), 12);
        // 32 GB / 32-thread desktop with 20 GiB free -> full 24-worker CPU cap
        assert_eq!(offline_pipeline_workers_for(32, Some(20 * GIB)), 24);
        // Tight RAM -> stays at safe floor of 2
        assert_eq!(offline_pipeline_workers_for(32, Some(2 * GIB)), 2);
        assert_eq!(offline_pipeline_workers_for(32, Some(1 * GIB)), 2);
        // 16 GB / 16-thread with 5 GiB free -> 6 workers
        assert_eq!(offline_pipeline_workers_for(16, Some(5 * GIB)), 6);
    }

    #[test]
    fn worker_status_parses_pipeline_and_compile_limit_lines() {
        let mut status = Status {
            kind: Kind::Pipelines,
            active: true,
            message: String::new(),
            done: None,
            total: None,
            workers: None,
            workers_max: None,
            workers_note: None,
            failed: false,
        };
        assert!(observe_workers(
            "2026-12-15 INFO host pipeline workers: started workers=12 while_held=16 logical=24",
            &mut status
        ));
        assert_eq!(status.workers, Some(16));
        assert_eq!(status.workers_max, Some(16));
        assert_eq!(status.workers_note, None);

        assert!(observe_workers(
            "2026-12-15 WARN host pipeline workers: low Windows memory headroom, throttling compiles avail_commit_mb=1500 workers=2",
            &mut status
        ));
        assert_eq!(status.workers, Some(2));
        assert_eq!(status.workers_note.as_deref(), Some("low memory"));

        assert!(observe_workers("COMPILE_LIMIT ram 1", &mut status));
        assert_eq!(status.workers, Some(1));
        assert_eq!(status.workers_note.as_deref(), Some("RAM limit"));

        assert!(observe_workers("COMPILE_LIMIT none 0", &mut status));
        assert_eq!(status.workers, Some(16));
        assert_eq!(status.workers_note, None);
    }

    #[test]
    fn panics_are_not_reported_as_vram_problems() {
        let text = diagnose_panic(
            Kind::Shaders,
            Some(101),
            "panicked at crates\\larp-shader\\src\\emit\\bitcode\\opt.rs:4211:27:",
        );
        assert!(text.contains("internal NEAT error (0x00000065)"));
        assert!(text.contains("opt.rs:4211"));
        assert!(!text.contains("VRAM"));
    }

    #[test]
    fn shader_progress_accepts_both_cli_formats() {
        assert_eq!(progress("PROGRESS 4/12 compiling"), Some((4, 12)));
        assert_eq!(
            progress("programs     59 translated of 60 (600 IR instructions)"),
            Some((59, 60))
        );
        assert_eq!(progress("PROGRESS 0/0"), None);
        assert_eq!(progress("containers   10 (1 duplicates skipped)"), None);
    }

    #[test]
    fn worker_preferences_reach_the_engine() {
        use std::ffi::OsStr;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: root.to_owned(),
                larp_exe: root.join("whiskey.exe"),
                data_dir: root.join("data"),
                cache_dir: root.join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        for (count, expected) in [(0, "auto"), (5, "5"), (8, "8")] {
            for enabled in [true, false] {
                config.launch.subrender_workers = count;
                config.launch.async_compute = enabled;
                let child = prepare_command(&config, root, Kind::Play).unwrap();
                let vars: std::collections::HashMap<_, _> = child.get_envs().collect();
                assert_eq!(vars[OsStr::new("LARP_SUBRENDER_WORKERS")], Some(OsStr::new(expected)));
                assert_eq!(vars.get(OsStr::new("LARP_ASYNC_COMPUTE")).copied().flatten(),
                    (!enabled).then(|| OsStr::new("0")));
            }
        }
    }

    #[test]
    fn play_sets_dlss_int8_environment_only_when_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        let runtime = game.join("bin").join("dlss-int8");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("whiskey.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };

        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        assert!(child.get_envs().all(|(key, value)| {
            !key.to_string_lossy().starts_with("LARP_DLSS_INT8") || value.is_none()
        }));

        config.launch.dlss_int8 = "m-int8".into();
        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        let env: std::collections::HashMap<_, _> = child.get_envs().collect();
        assert_eq!(
            env[std::ffi::OsStr::new("LARP_DLSS_INT8")],
            Some(std::ffi::OsStr::new("m-int8"))
        );
        assert_eq!(
            env[std::ffi::OsStr::new("LARP_DLSS_INT8_DIR")],
            Some(runtime.as_os_str())
        );
    }

    /// The native program has the weather fix on unless it is told otherwise: off has to be said.
    #[test]
    fn play_says_whether_the_weather_fix_is_on() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("neat.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        for (on, said) in [(true, "1"), (false, "0")] {
            config.launch.weather_fix = on;
            let child = prepare_command(&config, &root, Kind::Play).unwrap();
            let env: std::collections::HashMap<_, _> = child.get_envs().collect();
            assert_eq!(env[std::ffi::OsStr::new("LARP_WEATHER_FIX")], Some(std::ffi::OsStr::new(said)));
        }
    }

    #[test]
    fn mfg_first_launch_menu_is_marked_seen() {
        assert_eq!(mfg_menu_marked_seen("").unwrap(), "[Overlay]\r\nFirstLaunchMenuShown=1\r\n");
        assert_eq!(
            mfg_menu_marked_seen("[Overlay]\nLayoutScale=1.5\n[Diagnostics]\nLogging=0\n").unwrap(),
            "[Overlay]\r\nLayoutScale=1.5\r\nFirstLaunchMenuShown=1\r\n[Diagnostics]\r\nLogging=0\r\n"
        );
        assert_eq!(
            mfg_menu_marked_seen("[Overlay]\r\nFirstLaunchMenuShown=0\r\n").unwrap(),
            "[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
        );
        assert_eq!(mfg_menu_marked_seen("[overlay]\nFirstLaunchMenuShown = 1\n"), None);
        assert_eq!(
            mfg_menu_marked_seen("[Diagnostics]\nLogging=0").unwrap(),
            "[Diagnostics]\r\nLogging=0\r\n\r\n[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
        );
    }

    #[test]
    fn mfg_unlocker_auto_resolves_and_requires_streamline() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("bin");
        let game = temp.path().join("game");
        let mfg = root.join("mfg").join("MFGUnlocker.dll");
        fs::create_dir_all(mfg.parent().unwrap()).unwrap();
        fs::write(&mfg, b"dll").unwrap();

        let mut launch = config::LaunchOptions::default();
        assert!(!launch.use_mfg_unlocker);
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, true).unwrap(),
            None
        );

        launch.use_mfg_unlocker = true;
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, false).unwrap(),
            None
        );
        assert_eq!(
            resolve_mfg_unlocker(&root, &game, &launch, true).unwrap(),
            Some(mfg.clone())
        );
    }

    /// Every `"LARP_*"` key literal in `prepare_command`'s source, so a key added there later
    /// without adding it to [`MANAGED_LARP_ENV_KEYS`] fails this test.
    fn prepare_command_literal_keys() -> Vec<String> {
        let source = include_str!("process.rs");
        let start = source.find("fn prepare_command(").expect("prepare_command in process.rs");
        // (up to its closing brace, the first line that is only `}`, whatever the line endings)
        let mut keys = Vec::new();
        let mut closed = false;
        for line in source[start..].lines() {
            if line.trim_end() == "}" {
                closed = true;
                break;
            }
            let mut rest = line;
            while let Some(at) = rest.find("\"LARP_") {
                let tail = &rest[at + 1..];
                let end = tail.find('"').expect("closing quote");
                keys.push(tail[..end].to_owned());
                rest = &tail[end + 1..];
            }
        }
        assert!(closed, "end of prepare_command");
        keys
    }

    #[test]
    fn every_key_prepare_command_sets_is_managed() {
        let literals = prepare_command_literal_keys();
        // (a sanity check that the scan found the body: these are set on every launch)
        for key in ["LARP_LOG", "LARP_GAME_DIR", "LARP_RT", "LARP_NO_TEARING", "LARP_XESS_FG", "LARP_XESS_PATH"] {
            assert!(literals.iter().any(|k| k == key), "{key} not found in prepare_command");
        }
        for key in &literals {
            assert!(is_managed_larp_env(key), "{key} is set by prepare_command but not managed");
        }
        for def in SETTINGS {
            if let Some(key) = def.env {
                assert!(is_managed_larp_env(&key.to_ascii_uppercase()), "SETTINGS env key {key} not managed");
            }
        }

        // And what a launch with every optional key turned on really sets.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("launcher");
        let game = temp.path().join("game");
        let runtime = game.join("bin").join("dlss-int8");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
        fs::write(game.join(GAME_EXE), b"exe").unwrap();
        let mut config = Config {
            paths: config::Paths {
                game_dir: game,
                larp_exe: root.join("whiskey.exe"),
                data_dir: temp.path().join("data"),
                cache_dir: temp.path().join("cache"),
                ..Default::default()
            },
            ..Default::default()
        };
        let launch = &mut config.launch;
        launch.resolution = "1920x1080".into();
        launch.dlss_preset = "k".into();
        launch.dlss_int8 = "m-int8".into();
        launch.gi_ultra_range = "wide".into();
        launch.ultimate_edition = true;
        launch.allow_tearing = false;
        launch.ds_triggers = false;
        launch.ds_haptics = false;
        launch.ds_trigger_strength = "weak".into();
        launch.ds_lightbar = "off".into();
        launch.mip_bias = Some(-0.5);
        launch.dstorage_cache_gb = Some(4);
        launch.cache_max_gb = Some(10);
        launch.disable_d3d_implicit_cache = true;
        let child = prepare_command(&config, &root, Kind::Play).unwrap();
        let set: Vec<String> = child
            .get_envs()
            .filter(|(_, value)| value.is_some())
            .map(|(key, _)| key.to_string_lossy().to_ascii_uppercase())
            .filter(|key| key.starts_with("LARP_"))
            .collect();
        for key in [
            "LARP_RESOLUTION",
            "LARP_NO_TEARING",
            "LARP_MIP_BIAS",
            "LARP_CACHE_MAX_GB",
            "LARP_D3D_IMPLICIT_CACHE",
            "LARP_DSTORAGE_CACHE_GB",
            "LARP_GI_ULTRA_RANGE",
        ] {
            assert!(set.iter().any(|k| k == key), "{key} not set by the test launch");
        }
        for key in &set {
            assert!(is_managed_larp_env(key), "{key} is set by prepare_command but not managed");
        }
        // Offline shader and pipeline preparation must also receive the cache storage env vars.
        for kind in [Kind::Shaders, Kind::Pipelines] {
            let offline = prepare_command(&config, &root, kind).unwrap();
            let env_map: std::collections::HashMap<String, String> = offline
                .get_envs()
                .filter_map(|(k, v)| Some((k.to_string_lossy().to_ascii_uppercase(), v?.to_string_lossy().into_owned())))
                .collect();
            assert_eq!(env_map.get("LARP_CACHE_MAX_GB").map(String::as_str), Some("10"));
            assert_eq!(env_map.get("LARP_D3D_IMPLICIT_CACHE").map(String::as_str), Some("0"));
        }
    }

    #[test]
    fn detached_launch_writes_output_directly_to_log_file() {
        let temp = tempfile::tempdir().unwrap();
        let log_path = temp.path().join("launcher.log");
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .unwrap();
        let mut cmd = command("cmd.exe");
        cmd.args(["/C", "echo detached-stdout-check"]);
        spawn_detached_to_log(&mut cmd, &log).unwrap();
        drop(log);
        let mut text = String::new();
        for _ in 0..40 {
            text = fs::read_to_string(&log_path).unwrap_or_default();
            if text.contains("detached-stdout-check") {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(text.contains("detached-stdout-check"), "log was: {text:?}");
    }

    #[test]
    fn unmanaged_larp_overrides_pass_through() {
        for key in [
            "LARP_PIPELINE_WORKERS",
            "LARP_SL_BUFFERS",
            "LARP_RT_FAST_TRACE",
            "LARP_SLFG_NO_CAMERA",
            "LARP_SHADER_OPT",
            "LARP_NO_MODS",
        ] {
            assert!(!is_managed_larp_env(key), "{key} is a user override and must not be cleared");
        }
        // (a managed key matches whatever case the variable was set in)
        assert!(is_managed_larp_env("LARP_RESOLUTION"));
        assert!(is_managed_larp_env("LARP_CACHE_DIR"));
    }
}
