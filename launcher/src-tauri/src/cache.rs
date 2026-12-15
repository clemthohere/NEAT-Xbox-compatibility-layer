use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::config;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStorageStats {
    pub shaders_bytes: u64,
    pub shaders_files: u64,
    pub pipelines_bytes: u64,
    pub pipelines_files: u64,
    pub blobs_bytes: u64,
    pub blobs_files: u64,
    pub dstorage_bytes: u64,
    pub dstorage_files: u64,
    pub images_bytes: u64,
    pub images_files: u64,
    pub total_bytes: u64,
    pub drive_free_bytes: Option<u64>,
    pub d3ds_cache_bytes: u64,
    pub nv_dxcache_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearCacheResult {
    pub removed_files: u64,
    pub reclaimed_bytes: u64,
    pub stats: CacheStorageStats,
}

fn dir_usage(root: &Path) -> (u64, u64) {
    if !root.is_dir() {
        return (0, 0);
    }
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && let Ok(meta) = entry.metadata()
            {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

fn blob_dirs(pipelines_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(pipelines_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let name = entry.file_name();
            let name = name.to_str()?;
            (name == "blobs" || name.starts_with("blobs-")).then(|| entry.path())
        })
        .collect()
}

#[cfg(windows)]
fn drive_free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_bytes_available: *mut u64,
            total_number_of_bytes: *mut u64,
            total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }

    let probe = path.ancestors().find(|dir| dir.exists())?;
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: null-terminated UTF-16 path and valid output pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn drive_free_bytes(_path: &Path) -> Option<u64> {
    None
}

fn os_driver_cache_bytes() -> (u64, u64) {
    let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return (0, 0);
    };
    let d3ds = dir_usage(&local.join("D3DSCache")).0;
    let nv = dir_usage(&local.join("NVIDIA").join("DXCache")).0;
    (d3ds, nv)
}

pub fn stats(cache_dir: &Path) -> Result<CacheStorageStats> {
    let dir = config::absolute(cache_dir)?;
    Ok(stats_in(&dir, true))
}

fn stats_in(dir: &Path, include_os_caches: bool) -> CacheStorageStats {
    let (shaders_bytes, shaders_files) = dir_usage(&dir.join("shaders"));
    let pipelines_dir = dir.join("pipelines");
    let (pipelines_bytes, pipelines_files) = dir_usage(&pipelines_dir);
    let mut blobs_bytes = 0u64;
    let mut blobs_files = 0u64;
    for bdir in blob_dirs(&pipelines_dir) {
        let (b, f) = dir_usage(&bdir);
        blobs_bytes = blobs_bytes.saturating_add(b);
        blobs_files = blobs_files.saturating_add(f);
    }
    let (dstorage_bytes, dstorage_files) = dir_usage(&dir.join("dstorage"));
    let (images_bytes, images_files) = dir_usage(&dir.join("images"));
    let total_bytes = shaders_bytes
        .saturating_add(pipelines_bytes)
        .saturating_add(dstorage_bytes)
        .saturating_add(images_bytes);
    let (d3ds_cache_bytes, nv_dxcache_bytes) = if include_os_caches {
        os_driver_cache_bytes()
    } else {
        (0, 0)
    };
    CacheStorageStats {
        shaders_bytes,
        shaders_files,
        pipelines_bytes,
        pipelines_files,
        blobs_bytes,
        blobs_files,
        dstorage_bytes,
        dstorage_files,
        images_bytes,
        images_files,
        total_bytes,
        drive_free_bytes: drive_free_bytes(dir),
        d3ds_cache_bytes,
        nv_dxcache_bytes,
    }
}

fn remove_dir_counted(dir: &Path) -> Result<(u64, u64)> {
    if !dir.exists() {
        return Ok((0, 0));
    }
    let (bytes, files) = dir_usage(dir);
    fs::remove_dir_all(dir).with_context(|| format!("Clearing {}", dir.display()))?;
    Ok((files, bytes))
}

/// Clear a safe subset of `cache_dir` (`"shaders"`, `"blobs"`, or `"all"`).
/// Preserves pipeline creation lists (`created-pipelines.bin`, `created-shaders.bin`,
/// `drawn-pipelines.txt`, `quad-pipelines.txt`) so offline Compile Pipelines can
/// immediately rebuild blobs without a cold game launch.
pub fn clear(cache_dir: &Path, scope: &str) -> Result<ClearCacheResult> {
    clear_inner(cache_dir, scope, true)
}

fn clear_inner(cache_dir: &Path, scope: &str, include_os_caches: bool) -> Result<ClearCacheResult> {
    let dir = config::writable_dir(cache_dir)?;
    let mut targets: Vec<PathBuf> = Vec::new();
    match scope {
        "shaders" => targets.push(dir.join("shaders")),
        "blobs" => targets.extend(blob_dirs(&dir.join("pipelines"))),
        "all" => {
            targets.push(dir.join("shaders"));
            targets.extend(blob_dirs(&dir.join("pipelines")));
            targets.push(dir.join("dstorage"));
            targets.push(dir.join("images"));
        }
        other => bail!("Unknown cache clear scope: {other}"),
    }
    let mut removed_files = 0u64;
    let mut reclaimed_bytes = 0u64;
    for target in targets {
        let (files, bytes) = remove_dir_counted(&target)?;
        removed_files = removed_files.saturating_add(files);
        reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
    }
    Ok(ClearCacheResult {
        removed_files,
        reclaimed_bytes,
        stats: stats_in(&dir, include_os_caches),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("whiskey-launcher-cache-{label}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stats_and_scoped_clear_preserve_pipeline_lists() {
        let root = scratch("scopes");
        fs::create_dir_all(root.join("shaders/ab")).unwrap();
        fs::create_dir_all(root.join("pipelines/blobs/01")).unwrap();
        fs::create_dir_all(root.join("pipelines/blobs-pix/02")).unwrap();
        fs::create_dir_all(root.join("dstorage")).unwrap();
        fs::create_dir_all(root.join("images")).unwrap();

        fs::write(root.join("shaders/ab/s1"), vec![1u8; 100]).unwrap();
        fs::write(root.join("pipelines/blobs/01/b1"), vec![2u8; 250]).unwrap();
        fs::write(root.join("pipelines/blobs-pix/02/b2"), vec![3u8; 50]).unwrap();
        fs::write(root.join("pipelines/created-pipelines.bin"), vec![4u8; 40]).unwrap();
        fs::write(root.join("dstorage/data.bin"), vec![5u8; 80]).unwrap();
        fs::write(root.join("images/img.bin"), vec![6u8; 20]).unwrap();

        let initial = stats_in(&root, false);
        assert_eq!(initial.shaders_bytes, 100);
        assert_eq!(initial.shaders_files, 1);
        assert_eq!(initial.blobs_bytes, 300);
        assert_eq!(initial.blobs_files, 2);
        assert_eq!(initial.pipelines_bytes, 340);
        assert_eq!(initial.dstorage_bytes, 80);
        assert_eq!(initial.images_bytes, 20);
        assert_eq!(initial.total_bytes, 540);

        let cleared_blobs = clear_inner(&root, "blobs", false).unwrap();
        assert_eq!(cleared_blobs.removed_files, 2);
        assert_eq!(cleared_blobs.reclaimed_bytes, 300);
        assert_eq!(cleared_blobs.stats.blobs_bytes, 0);
        assert!(root.join("pipelines/created-pipelines.bin").is_file());
        assert!(root.join("shaders/ab/s1").is_file());

        let cleared_all = clear_inner(&root, "all", false).unwrap();
        assert_eq!(cleared_all.removed_files, 3);
        assert_eq!(cleared_all.reclaimed_bytes, 200);
        assert_eq!(cleared_all.stats.shaders_bytes, 0);
        assert_eq!(cleared_all.stats.dstorage_bytes, 0);
        assert_eq!(cleared_all.stats.images_bytes, 0);
        assert!(root.join("pipelines/created-pipelines.bin").is_file());

        assert!(clear_inner(&root, "invalid", false).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn refuses_clearing_inside_larp_source_tree() {
        let root = scratch("repo-guard");
        fs::write(root.join(".larp-root"), b"").unwrap();
        let inside = root.join("cache");
        fs::create_dir_all(inside.join("shaders")).unwrap();
        assert!(clear_inner(&inside, "shaders", false).is_err());
        assert!(inside.join("shaders").is_dir());
        fs::remove_dir_all(&root).unwrap();
    }
}
