use std::{
    cmp::Ordering,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use crate::process;

pub const REPO: &str = env!("WHISKEY_UPDATE_REPO");
pub const ASSET_NAME: &str = "neat-win64.zip";
pub const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_RELEASE_ZIP: u64 = 256 * 1024 * 1024;
const MAX_RELEASE_MEMBER: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_name: String,
    pub release_url: String,
    pub notes: String,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    pub checksums_url: Option<String>,
    pub source: String,
    #[serde(skip)]
    signed_digest: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub stage: String,
    pub message: String,
    pub bytes: u64,
    pub total: Option<u64>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: String,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let (core, pre) = match stripped.split_once('-') {
        Some((c, p)) => (c, p.to_owned()),
        None => (stripped, String::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn parse_checksum(contents: &str, filename: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next().unwrap_or("").trim_start_matches('*');
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && (name.eq_ignore_ascii_case(filename)
                || Path::new(name)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(filename)))
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

// Verify the release manifest before showing or installing a new version.
// Always requires a valid SHA-256 entry for `ASSET_NAME` fetched over pinned
// GitHub HTTPS (`release_asset`). When an optional `# RSA-SHA256 ` publisher
// signature is present, verifies it strictly against `update-public.der` and
// binds the repository and tag to the digest.
fn verified_digest(text: &str, repo: &str, version: &str) -> Result<String> {
    if let Some((manifest, hex)) = text.rsplit_once("# RSA-SHA256 ") {
        use ring::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
        let hex = hex.trim_end();
        ensure!(hex.len() == 768 && hex.is_ascii(), "Invalid signature format");
        let signature = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        let public_key = include_bytes!("../update-public.der");
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public_key.as_slice())
            .verify(manifest.as_bytes(), &signature)
            .map_err(|_| anyhow!("NEAT publisher signature verification failed"))?;
        ensure!(
            manifest.starts_with(&format!("# NEAT {repo} v{version}\n"))
                || manifest.starts_with(&format!("# Whiskey {repo} v{version}\n")),
            "Release source or version does not match the signed manifest"
        );
        return parse_checksum(manifest, ASSET_NAME).context("Missing signed NEAT ZIP checksum");
    }
    parse_checksum(text, ASSET_NAME).context("Missing NEAT ZIP checksum in SHA256SUMS.txt")
}

fn signed_checksum(client: &Client, url: &str, version: &str) -> Result<String> {
    let response = client.get(url).send()?.error_for_status()?;
    let mut body = String::new();
    response.take(16385).read_to_string(&mut body)?;
    ensure!(body.len() <= 16384, "Release manifest too large");
    verified_digest(&body, REPO, version)
}

fn release_asset(repo: &str, tag: &str, name: &str, url: &str) -> bool {
    !repo.is_empty()
        && !tag.is_empty()
        && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        && url.strip_prefix("https://github.com/")
            .and_then(|path| path.strip_suffix(&format!("/releases/download/{tag}/{name}")))
            .is_some_and(|owner_project| owner_project.eq_ignore_ascii_case(repo))
}

fn http_client(timeout: Duration) -> Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() < 5 && url.scheme() == "https"
                && matches!(url.host_str(), Some("github.com" | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com" | "api.github.com"))
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout)
        .user_agent(format!("NEAT-Launcher/{CURRENT_VERSION}"))
        .build()
        .context("Creating HTTP client for updater")
}

/// Remove any `.old` / `.new` launcher artifact left behind by a previous self-update.
pub fn cleanup_old_launcher() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let old = append_suffix(&exe, ".old");
    if old.is_file() {
        let _ = fs::remove_file(&old);
    }
    let staged = append_suffix(&exe, ".new");
    if staged.is_file() {
        let _ = fs::remove_file(&staged);
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Only the fork selected at build time can supply an update.
pub fn check() -> Result<UpdateInfo> {
    ensure!(!REPO.is_empty(), "This build has no NEAT update repository configured.");
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let client = http_client(Duration::from_secs(20))?;
    let request = client.get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    let name = "GitHub";
    let response = request
        .send()
        .with_context(|| format!("Checking {name} for NEAT updates"))?;
    // A fork with no release yet: nothing to update to.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(UpdateInfo {
            signed_digest: None,
            current_version: CURRENT_VERSION.to_owned(),
            latest_version: CURRENT_VERSION.to_owned(),
            update_available: false,
            release_name: "No release yet".to_owned(),
            release_url: format!("https://github.com/{REPO}"),
            notes: String::new(),
            asset_url: None,
            asset_size: None,
            checksums_url: None,
            source: name.to_owned(),
        });
    }
    ensure!(
        response.status().is_success(),
        "{name} returned HTTP {}",
        response.status()
    );
    let mut body = String::new();
    response.take(2_097_153).read_to_string(&mut body)?;
    ensure!(body.len() <= 2_097_152, "Release metadata too large");
    let release: GitHubRelease = serde_json::from_str(&body)
        .with_context(|| format!("Parsing the {name} release metadata"))?;
    let latest_version = release
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    let asset = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(ASSET_NAME));
    let checksums = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(CHECKSUMS_NAME));
    let update_available = is_newer(CURRENT_VERSION, &latest_version);
    if update_available {
        for (file, entry) in [(ASSET_NAME, asset), (CHECKSUMS_NAME, checksums)] {
            ensure!(entry.is_some_and(|a| release_asset(REPO, &release.tag_name, file, &a.browser_download_url)),
                "Missing or invalid NEAT release file {file}");
        }
    }

    let signed_digest = if update_available {
        let sums = checksums.context("Missing release manifest")?;
        Some(signed_checksum(&client, &sums.browser_download_url, &latest_version)?)
    } else {
        None
    };
    Ok(UpdateInfo {
        signed_digest,
        current_version: CURRENT_VERSION.to_owned(),
        latest_version,
        update_available,
        release_name: release.name.filter(|n| !n.is_empty()).unwrap_or(release.tag_name),
        release_url: if !release.html_url.starts_with(&format!("https://github.com/{REPO}/releases/")) {
            format!("https://github.com/{REPO}/releases/latest")
        } else {
            release.html_url
        },
        notes: release.body.unwrap_or_default(),
        asset_url: asset.map(|a| a.browser_download_url.clone()),
        asset_size: asset.map(|a| a.size),
        checksums_url: checksums.map(|a| a.browser_download_url.clone()),
        source: name.to_owned(),
    })
}

fn emit_progress(app: &AppHandle, stage: &str, message: impl Into<String>, bytes: u64, total: Option<u64>) {
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: stage.to_owned(),
            message: message.into(),
            bytes,
            total,
        },
    );
}

fn download_verified_zip(
    app: &AppHandle,
    client: &Client,
    info: &UpdateInfo,
    dir: &Path,
) -> Result<NamedTempFile> {
    let asset_url = info
        .asset_url
        .as_deref()
        .context("Release is missing neat-win64.zip")?;

    let expected_hash = info.signed_digest.as_deref().context("Missing verified publisher digest")?;

    emit_progress(
        app,
        "downloading",
        format!("Downloading NEAT v{}...", info.latest_version),
        0,
        info.asset_size,
    );
    let mut response = client
        .get(asset_url)
        .send()
        .context("Downloading neat-win64.zip")?;
    ensure!(
        response.status().is_success(),
        "Update download returned HTTP {}",
        response.status()
    );
    let total = response.content_length().or(info.asset_size);
    if let Some(len) = total {
        ensure!(len <= MAX_RELEASE_ZIP, "Update archive exceeds size limit");
    }

    let mut temp = NamedTempFile::new_in(dir)
        .or_else(|_| NamedTempFile::new())
        .context("Creating temporary download file")?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_emit = Instant::now();
    loop {
        let n = response
            .read(&mut buffer)
            .context("Reading update archive")?;
        if n == 0 {
            break;
        }
        downloaded += n as u64;
        ensure!(
            downloaded <= MAX_RELEASE_ZIP,
            "Update archive exceeded size limit"
        );
        hasher.update(&buffer[..n]);
        temp.write_all(&buffer[..n])
            .context("Writing update archive")?;
        if last_emit.elapsed() >= Duration::from_millis(100) {
            emit_progress(
                app,
                "downloading",
                format!("Downloading NEAT v{}...", info.latest_version),
                downloaded,
                total,
            );
            last_emit = Instant::now();
        }
    }
    temp.flush().context("Flushing update archive")?;
    temp.as_file_mut().seek(SeekFrom::Start(0))?;

    emit_progress(
        app,
        "verifying",
        "Verifying SHA-256 checksumâ€¦",
        downloaded,
        total,
    );
    let actual_hash = format!("{:x}", hasher.finalize());
    ensure!(
        actual_hash.eq_ignore_ascii_case(expected_hash),
        "SHA-256 mismatch for {ASSET_NAME}: expected {expected_hash}, got {actual_hash}"
    );

    Ok(temp)
}

/// Relative path allowed to be extracted from a Whiskey release archive.
/// Never touches `data/`, `cache/`, runtime DLL folders, `launcher-config.json`, or game files.
fn allowed_release_entry(raw: &str) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.ends_with('/') || trimmed.contains(':') {
        return None;
    }
    let path = Path::new(trimmed);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) if !part.to_string_lossy().ends_with([' ', '.']) => clean.push(part),
            _ => return None,
        }
    }
    let mut iter = clean.components();
    let first = iter.next()?.as_os_str().to_str()?;
    let second = iter.next();
    match (first, second) {
        (
            "neat.exe" | "neat-launcher.exe" | "LICENSE" | "README.md"
            | "CHANGELOG.md",
            None,
        ) => Some(clean),
        ("scripts" | "licenses" | "shader-replace" | "native", Some(_)) => Some(clean),
        _ => None,
    }
}

fn write_atomic_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest
        .parent()
        .context("Missing destination parent directory")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("Creating folder {}", parent.display()))?;
    let mut temp = NamedTempFile::new_in(parent)
        .with_context(|| format!("Creating temp file in {}", parent.display()))?;
    temp.write_all(bytes)
        .with_context(|| format!("Writing {}", dest.display()))?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(dest)
        .map(|_| ())
        .map_err(|e| anyhow!("Replacing {}: {}", dest.display(), e.error))
}

// Keep the previous package until the new launcher actually starts.
// Publish the rollback directory with one rename, before the first live write.
const JOURNAL: &str = ".neat-rollback";
#[derive(Serialize, Deserialize)]
struct Journal {
    launcher_sha: String,
    // Backups use indices, never paths from the ZIP.
    files: Vec<(PathBuf, Option<String>)>,
}

fn install_lock(root: &Path) -> Result<File> {
    let file = File::options().read(true).write(true).create(true).truncate(false)
        .open(root.join(".neat-install.lock"))?;
    file.try_lock().context("Another NEAT installation is running")?;
    Ok(file)
}

fn plan_rollback(root: &Path, launcher: &[u8], paths: &[PathBuf]) -> Result<()> {
    let temp = tempfile::Builder::new().prefix(".neat-backup-").tempdir_in(root)?;
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        ensure!(seen.insert(path.as_os_str().to_ascii_lowercase()), "Duplicate update destination");
        let dest = root.join(path);
        let original = if dest.try_exists()? {
            let bytes = fs::read(&dest)?;
            let mut copy = File::create(temp.path().join(files.len().to_string()))?;
            copy.write_all(&bytes)?;
            copy.sync_all()?;
            Some(format!("{:x}", Sha256::digest(&bytes)))
        } else {
            None
        };
        files.push((path.clone(), original));
    }
    let journal = Journal { launcher_sha: format!("{:x}", Sha256::digest(launcher)), files };
    let mut manifest = File::create(temp.path().join("index.json"))?;
    serde_json::to_writer(&mut manifest, &journal)?;
    manifest.sync_all()?;
    drop(manifest);
    fs::rename(temp.path(), root.join(JOURNAL))?;
    Ok(())
}

fn recover(root: &Path, launched: Option<&Path>) -> Result<()> {
    let dir = root.join(JOURNAL);
    if !dir.try_exists()? { return Ok(()); }
    let info: Journal = serde_json::from_slice(&fs::read(dir.join("index.json"))?)?;
    let committed = match launched {
        Some(exe) => dir.join("complete").is_file() && format!("{:x}", Sha256::digest(fs::read(exe)?)) == info.launcher_sha,
        None => false,
    };
    if !committed {
        for (i, (path, old)) in info.files.iter().enumerate().rev() {
            let checked = allowed_release_entry(path.to_str().context("Invalid update path")?);
            ensure!(checked.as_ref() == Some(path) && path != Path::new("neat-launcher.exe"),
                "Unexpected rollback destination");
            let dest = root.join(path);
            if let Some(expected) = old {
                let bytes = fs::read(dir.join(i.to_string()))?;
                ensure!(&format!("{:x}", Sha256::digest(&bytes)) == expected, "Damaged update backup");
                if fs::read(&dest).ok().as_ref() != Some(&bytes) {
                    write_atomic_file(&dest, &bytes)?;
                }
            } else if dest.try_exists()? {
                fs::remove_file(dest)?;
            }
        }
    }
    // A second interruption during cleanup can only leave an inert temp dir.
    let retired = tempfile::Builder::new().prefix(".neat-done-").tempdir_in(root)?;
    fs::rename(dir, retired.path().join("completed"))?;
    Ok(())
}

pub fn recover_installation() -> Result<()> {
    let exe = std::env::current_exe()?;
    let root = exe.parent().context("Missing install directory")?;
    if root.join(JOURNAL).try_exists()? {
        let _lock = install_lock(root)?;
        recover(root, Some(&exe)).context("Restoring an interrupted NEAT update")?;
    }
    Ok(())
}
fn self_replace_executable(current_exe: &Path, new_bytes: &[u8]) -> Result<()> {
    let parent = current_exe
        .parent()
        .context("Current launcher path has no parent directory")?;
    let staged = append_suffix(current_exe, ".new");
    let backup = append_suffix(current_exe, ".old");

    {
        let mut f = File::create(&staged)
            .with_context(|| format!("Staging {}", staged.display()))?;
        f.write_all(new_bytes)
            .with_context(|| format!("Writing {}", staged.display()))?;
        f.sync_all()?;
    }

    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }

    // Windows allows renaming a running executable on the same volume.
    fs::rename(current_exe, &backup).with_context(|| {
        format!(
            "Backing up running launcher in {} before replacement",
            parent.display()
        )
    })?;

    if let Err(err) = fs::rename(&staged, current_exe) {
        let _ = fs::rename(&backup, current_exe);
        let _ = fs::remove_file(&staged);
        return Err(err).with_context(|| format!("Installing updated {}", current_exe.display()));
    }

    Ok(())
}

/// Extract validated payload entries from `archive_file` into `install_dir`.
/// Returns the new `neat-launcher.exe` bytes separately so the caller can perform
/// self-replacement only after every non-launcher file (including `neat.exe`) succeeds.
fn apply_archive(archive_file: File, install_dir: &Path) -> Result<Vec<u8>> {
    ensure!(!install_dir.join(JOURNAL).try_exists()?, "Restart NEAT to recover the previous update");
    let mut archive = ZipArchive::new(archive_file).context("Opening downloaded ZIP archive")?;
    let mut entries: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut remaining = 512 * 1024 * 1024u64;
    let mut launcher_bytes: Option<Vec<u8>> = None;
    let mut installed_neat_exe = false;

    for i in 0..archive.len() {
        let mut member = archive.by_index(i).context("Reading ZIP entry")?;
        if member.is_dir() {
            continue;
        }
        let Some(rel) = allowed_release_entry(member.name()) else {
            continue;
        };
        ensure!(
            member.size() <= MAX_RELEASE_MEMBER.min(remaining),
            "Archive member {} exceeds size limit",
            rel.display()
        );
        let mut bytes = Vec::with_capacity(member.size().min(MAX_RELEASE_MEMBER) as usize);
        member
            .by_ref()
            .take(MAX_RELEASE_MEMBER + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("Extracting {}", rel.display()))?;
        ensure!(
            bytes.len() as u64 <= MAX_RELEASE_MEMBER,
            "Archive member {} exceeded size limit",
            rel.display()
        );
        remaining = remaining.checked_sub(bytes.len() as u64)
            .context("NEAT archive exceeds the unpacked size limit")?;
        if rel == Path::new("neat-launcher.exe") {
            ensure!(launcher_bytes.is_none(), "Duplicate NEAT launcher");
            launcher_bytes = Some(bytes);
        } else {
            if rel == Path::new("neat.exe") {
                ensure!(!installed_neat_exe && !bytes.is_empty(), "Invalid NEAT core");
                installed_neat_exe = true;
            }
            entries.push((rel, bytes));
        }
    }

    let launcher = launcher_bytes.filter(|bytes| !bytes.is_empty())
        .context("NEAT release is missing the launcher")?;
    ensure!(installed_neat_exe, "NEAT release is missing the core");

    // Replace neat.exe first so if an external game process holds a lock we abort cleanly
    // before touching shader-replace/ or the launcher executable.
    entries.sort_by_key(|(rel, _)| if rel == Path::new("neat.exe") { 0 } else { 1 });

    // Track shipped shader-replace/ files so retired .dxil/.views files left over from
    // older releases are pruned once the new release is written.
    let mut new_shader_files = std::collections::HashSet::new();
    let mut destinations = Vec::new();
    for (rel, _) in &entries {
        destinations.push(rel.clone());
        if let Ok(inner) = rel.strip_prefix("shader-replace") {
            new_shader_files.insert(inner.as_os_str().to_ascii_lowercase());
        }
    }
    let retained = destinations.len();
    if !new_shader_files.is_empty() {
        collect_retired_shaders(install_dir, Path::new(""), &new_shader_files, &mut destinations)?;
    }

    plan_rollback(install_dir, &launcher, &destinations)?;
    for (rel, bytes) in entries {
        write_atomic_file(&install_dir.join(rel), &bytes)?;
    }
    for rel in &destinations[retained..] {
        fs::remove_file(install_dir.join(rel))?;
    }
    File::create(install_dir.join(JOURNAL).join("complete"))?.sync_all()?;
    Ok(launcher)
}

/// Walk `shader-replace/` (and its packaged `nvidia-od/` subtree) to prune
/// retired shipped shaders through the rollback journal, refusing symlinks
/// and junctions (`FILE_ATTRIBUTE_REPARSE_POINT`).
fn collect_retired_shaders(
    root: &Path,
    relative: &Path,
    incoming: &std::collections::HashSet<std::ffi::OsString>,
    destinations: &mut Vec<PathBuf>,
) -> Result<()> {
    let dir = root.join("shader-replace").join(relative);
    let metadata = match fs::symlink_metadata(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            metadata.file_attributes() & 0x400 == 0,
            "Linked shader directory {}",
            dir.display()
        );
    }
    ensure!(
        metadata.is_dir(),
        "Invalid shader directory {}",
        dir.display()
    );
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let rel = relative.join(&name);
        let kind = entry.file_type()?;
        if (relative.as_os_str().is_empty() && name.eq_ignore_ascii_case("nvidia-od"))
            || (!relative.as_os_str().is_empty() && (kind.is_dir() || kind.is_symlink()))
        {
            collect_retired_shaders(root, &rel, incoming, destinations)?;
        } else if kind.is_file() {
            let lower = name.to_string_lossy().to_ascii_lowercase();
            let shipped = if relative.as_os_str().is_empty() {
                crate::pcsetup::SHIPPED_SHADERS
                    .binary_search(&lower.as_str())
                    .is_ok()
            } else {
                // Inside `nvidia-od/`, prune retired packaged shader files without touching non-shader files.
                matches!(
                    Path::new(&lower).extension().and_then(|e| e.to_str()),
                    Some(
                        "dxil"
                            | "views"
                            | "interface"
                            | "cbvs"
                            | "srvs"
                            | "tsrvs"
                            | "tuavs"
                            | "uavs"
                            | "samplers"
                            | "roots"
                            | "bindings"
                            | "meta"
                            | "manifest"
                            | "json"
                            | "toml"
                            | "txt"
                            | "cfg"
                    )
                ) || lower == ".shader-pack-version"
            };
            if shipped && !incoming.contains(&rel.as_os_str().to_ascii_lowercase()) {
                destinations.push(Path::new("shader-replace").join(rel));
            }
        }
    }
    Ok(())
}

/// Download, SHA-256 verify, extract, self-replace, and relaunch NEAT from the latest GitHub Release.
pub fn install_and_restart(app: &AppHandle, core_exe: &Path) -> Result<UpdateInfo> {
    let info = check()?;
    if !info.update_available {
        bail!("NEAT v{} is already up to date", info.current_version);
    }

    let current_exe = std::env::current_exe().context("Locating current launcher executable")?;
    let install_dir = current_exe.parent().context("Missing NEAT install directory")?;
    let local_core = install_dir.join("neat.exe");
    ensure!(current_exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("neat-launcher.exe"))
        && local_core.is_file()
        && (core_exe.as_os_str().is_empty() || core_exe.canonicalize()? == local_core.canonicalize()?),
        "Keep neat-launcher.exe beside neat.exe and select that copy before updating.");

    let client = http_client(Duration::from_secs(300))?;
    let temp = download_verified_zip(app, &client, &info, install_dir)?;

    emit_progress(
        app,
        "installing",
        format!("Installing NEAT v{}...", info.latest_version),
        0,
        None,
    );
    let archive_file = temp.reopen().context("Reopening downloaded update archive")?;
    let lock = install_lock(install_dir)?;
    ensure!(!install_dir.join(JOURNAL).try_exists()?, "Restart to finish the previous update");
    let apply = apply_archive(archive_file, install_dir)
        .and_then(|launcher| self_replace_executable(&current_exe, &launcher));
    if let Err(error) = apply {
        recover(install_dir, None).context("Update failed and recovery needs a restart")?;
        return Err(error);
    }
    drop(temp);
    drop(lock);

    emit_progress(
        app,
        "restarting",
        format!("Updated to v{} — restarting NEAT...", info.latest_version),
        0,
        None,
    );

    process::command(&current_exe)
        .spawn()
        .with_context(|| format!("Relaunching {}", current_exe.display()))?;
    app.exit(0);
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    // Offline release check. Opt in against the actual signed distribution.
    #[test]
    #[ignore = "requires packaged release assets"]
    fn signed_distribution() {
        let root = PathBuf::from(std::env::var_os("WHISKEY_TEST_ASSETS").unwrap());
        let manifest = fs::read_to_string(root.join(CHECKSUMS_NAME)).unwrap();
        let digest = verified_digest(&manifest, REPO, CURRENT_VERSION).unwrap();
        let bytes = fs::read(root.join(ASSET_NAME)).unwrap();
        assert_eq!(digest, format!("{:x}", Sha256::digest(&bytes)));
        assert!(verified_digest(&manifest, REPO, "0.0.0").is_err());
        assert!(verified_digest(&manifest, "other/project", CURRENT_VERSION).is_err());
        let altered = manifest.replace("neat-source.zip", "different.zip");
        assert!(verified_digest(&altered, REPO, CURRENT_VERSION).is_err());
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("launcher-config.json"), "keep").unwrap();
        let launcher = apply_archive(File::open(root.join(ASSET_NAME)).unwrap(), dir.path()).unwrap();
        assert!(launcher.starts_with(b"MZ"));
        assert_eq!(fs::read_to_string(dir.path().join("launcher-config.json")).unwrap(), "keep");
        assert!(dir.path().join("neat.exe").is_file());
    }

    #[test]
    fn semver_ordering_handles_v_prefix_and_prereleases() {
        assert!(is_newer("0.1.1", "0.2.0"));
        assert!(is_newer("0.1.1", "v0.2.0"));
        assert!(is_newer("0.2.9", "0.2.10"));
        assert!(is_newer("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer("0.2.0", "not-a-version"));
    }

    // Run the exact updater replacement/launch path in a disposable directory.
    // A child running from the installed name replaces its own mapped image,
    // then launches the new one to process the committed journal.
    #[test]
    #[cfg(windows)]
    fn live_self_replace_and_relaunch() {
        const NAME: &str = "updater::tests::live_self_replace_and_relaunch";
        let exe = std::env::current_exe().unwrap();
        if exe.file_name().is_some_and(|n| n == "neat-launcher.exe")
            && exe.parent().unwrap().file_name().is_some_and(|n| n.to_string_lossy().starts_with("neat-test-"))
        {
            let root = exe.parent().unwrap();
            if root.join(JOURNAL).exists() {
                recover_installation().unwrap();
                assert!(!root.join(JOURNAL).exists());
                assert_eq!(fs::read(root.join("neat.exe")).unwrap(), b"new core");
                fs::write(root.join("restarted"), b"ok").unwrap();
                return;
            }
            let mut bytes = fs::read(&exe).unwrap();
            // Harmless PE overlay distinguishes the two process images.
            bytes.extend_from_slice(b"NEAT test fixture");
            let lock = install_lock(root).unwrap();
            plan_rollback(root, &bytes, &[PathBuf::from("neat.exe")]).unwrap();
            write_atomic_file(&root.join("neat.exe"), b"new core").unwrap();
            fs::write(root.join(JOURNAL).join("complete"), b"").unwrap();
            self_replace_executable(&exe, &bytes).unwrap();
            drop(lock);
            assert!(process::command(&exe).args(["--exact", NAME]).status().unwrap().success());
            return;
        }
        let temp = tempfile::Builder::new().prefix("neat-test-").tempdir().unwrap();
        let target = temp.path().join("neat-launcher.exe");
        fs::copy(exe, &target).unwrap();
        fs::write(temp.path().join("neat.exe"), b"old core").unwrap();
        assert!(process::command(&target).args(["--exact", NAME]).status().unwrap().success());
        assert_eq!(fs::read(temp.path().join("restarted")).unwrap(), b"ok");
        assert!(append_suffix(&target, ".old").is_file());
    }

    #[test]
    fn recovery_is_repeatable_and_keeps_the_active_release_coherent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let core = root.join("neat.exe");
        let launcher = root.join("neat-launcher.exe");
        let added = root.join("README.md");
        fs::write(&core, b"original").unwrap();
        fs::write(&launcher, b"old launcher").unwrap();
        let paths = vec![PathBuf::from("neat.exe"), PathBuf::from("README.md")];
        plan_rollback(root, b"next", &paths).unwrap();
        fs::write(&core, b"incomplete").unwrap();
        fs::write(&added, b"partial").unwrap();
        recover(root, Some(&launcher)).unwrap();
        recover(root, Some(&launcher)).unwrap();
        assert_eq!(fs::read(&core).unwrap(), b"original");
        assert!(!added.exists());
        plan_rollback(root, b"next", &paths).unwrap();
        fs::write(&core, b"complete").unwrap();
        fs::write(root.join(JOURNAL).join("complete"), b"").unwrap();
        fs::write(&launcher, b"next").unwrap();
        recover(root, Some(&launcher)).unwrap();
        assert_eq!(fs::read(&core).unwrap(), b"complete");
        assert!(!root.join(JOURNAL).exists());
        let _lock = install_lock(root).unwrap();
        assert!(install_lock(root).is_err());
    }

    #[test]
    fn parses_sha256sums_lines() {
        let hash = "6d8e088e9e26c112fccf49f4655b974637f537947412da59fe8942ec71a720ae";
        let text = format!("# release sums\n{hash}  neat-win64.zip\n");
        assert_eq!(parse_checksum(&text, ASSET_NAME).as_deref(), Some(hash));
        assert_eq!(
            verified_digest(&text, "clemthohere/NEAT-Xbox-compatibility-layer", "0.2.5").unwrap(),
            hash
        );
        let star = format!("{} *dist/neat-win64.zip\n", hash.to_uppercase());
        assert_eq!(parse_checksum(&star, ASSET_NAME).as_deref(), Some(hash));
        assert_eq!(parse_checksum("badhash  neat-win64.zip", ASSET_NAME), None);
        assert!(verified_digest("badhash  neat-win64.zip", "clemthohere/NEAT-Xbox-compatibility-layer", "0.2.5").is_err());
        let bad_sig = format!("{text}# RSA-SHA256 {}\n", "00".repeat(384));
        assert!(verified_digest(&bad_sig, "clemthohere/NEAT-Xbox-compatibility-layer", "0.2.5").is_err());
    }

    #[test]
    fn archive_extraction_updates_release_files_and_preserves_user_data() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let save_file = data_dir.join("settings.ini");
        fs::write(&save_file, b"heat_haze=off\n").unwrap();

        let zip_path = dir.path().join("release.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("neat.exe", opts).unwrap();
            zw.write_all(b"NEW-NEAT-CORE").unwrap();
            zw.start_file("neat-launcher.exe", opts).unwrap();
            zw.write_all(b"NEW-LAUNCHER").unwrap();
            zw.start_file("shader-replace/0123456789abcdef.pixel.dxil", opts)
                .unwrap();
            zw.write_all(b"SHADER").unwrap();
            // Disallowed entries (traversal and user data) must be ignored.
            zw.start_file("../escape.txt", opts).unwrap();
            zw.write_all(b"NOPE").unwrap();
            zw.start_file("data/settings.ini", opts).unwrap();
            zw.write_all(b"OVERWRITE").unwrap();
            zw.finish().unwrap();
        }

        let launcher = apply_archive(File::open(&zip_path).unwrap(), dir.path()).unwrap();
        assert_eq!(launcher.as_slice(), b"NEW-LAUNCHER");
        assert_eq!(fs::read(dir.path().join("neat.exe")).unwrap(), b"NEW-NEAT-CORE");
        assert_eq!(
            fs::read(dir.path().join("shader-replace/0123456789abcdef.pixel.dxil")).unwrap(),
            b"SHADER"
        );
        // User data untouched!
        assert_eq!(fs::read(&save_file).unwrap(), b"heat_haze=off\n");
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
    }

    #[test]
    fn pinned_release_requires_our_repository_tag_and_asset() {
        let url = "https://github.com/example/neat/releases/download/v1.2.3/neat-win64.zip";
        assert!(release_asset("example/neat", "v1.2.3", ASSET_NAME, url));
        assert!(!release_asset("other/neat", "v1.2.3", ASSET_NAME, url));
        assert!(!release_asset("example/neat", "v1.2.4", ASSET_NAME, url));
        assert!(!release_asset("example/neat", "v1.2.3", CHECKSUMS_NAME, url));
        for name in ["native/hustler.exe", "native/shader-replace/raw/0123456789abcdef.compute.dxil", "native/shader-replace/meshes/packed/0123456789abcdef.mesh.dxil"] {
            assert_eq!(allowed_release_entry(name).as_deref(), Some(Path::new(name)));
        }
        assert!(allowed_release_entry("native").is_none());
        assert!(allowed_release_entry("vodka.exe").is_none());
        assert!(allowed_release_entry("larp.exe").is_none());
        assert!(allowed_release_entry("whiskey.exe").is_none());
        assert!(allowed_release_entry("scripts/.. /settings.ini").is_none());
        assert!(allowed_release_entry("scripts/asset:stream").is_none());
    }
}
