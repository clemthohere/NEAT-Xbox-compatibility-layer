//! Bound disk cache growth and leave space for saves and logs.
//! All rendering still runs while writes pause; offline preparation stops early.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const FLOOR: u64 = 4 << 30;
const HYSTERESIS: u64 = 512 << 20;
/// Default ceiling for the combined shader + pipeline disk cache (12 GiB:
/// fits one live generation plus one upgrade transition before post-prep pruning
/// drops steady-state usage back to ~3.5-4.5 GiB). `LARP_CACHE_MAX_GB=0` disables it.
pub const DEFAULT_CAP_GB: u64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    LowDiskFree { available: u64, floor: u64 },
    CapReached { used: u64, cap: u64 },
}

impl PauseReason {
    pub fn describe(self) -> String {
        match self {
            Self::LowDiskFree { available, floor } => format!(
                "low free disk space ({:.2} GiB free, {:.1} GiB reserved)",
                available as f64 / (1u64 << 30) as f64,
                floor as f64 / (1u64 << 30) as f64,
            ),
            Self::CapReached { used, cap } => format!(
                "disk cache cap reached ({:.2} GiB used, limit {:.1} GiB via LARP_CACHE_MAX_GB)",
                used as f64 / (1u64 << 30) as f64,
                cap as f64 / (1u64 << 30) as f64,
            ),
        }
    }
}

#[derive(Default)]
struct State {
    at: Option<Instant>,
    free: Option<u64>,
    charged: u64,
    used: Option<u64>,
    cap: Option<u64>,
    paused: Option<PauseReason>,
}

fn parse_cap_bytes(raw: Option<&str>) -> Option<u64> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(DEFAULT_CAP_GB << 30);
    };
    match raw.parse::<u64>() {
        Ok(0) => None,
        Ok(gb) => Some(gb.saturating_mul(1 << 30)),
        Err(_) => {
            tracing::warn!(value = raw, default_gb = DEFAULT_CAP_GB, "LARP_CACHE_MAX_GB: invalid value, using default");
            Some(DEFAULT_CAP_GB << 30)
        }
    }
}

fn configured_cap() -> Option<u64> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    *CAP.get_or_init(|| parse_cap_bytes(std::env::var("LARP_CACHE_MAX_GB").ok().as_deref()))
}

fn space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: live zero-terminated path and an output for this user's quota.
    let ok = unsafe {
        GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(free)
}

/// Normalize `.../shaders`, `.../pipelines`, or `.../pipelines/blobs*` to the
/// shared cache root so shader and pipeline writes share one budget.
fn cache_root_for(dir: &Path) -> PathBuf {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return dir.to_path_buf();
    };
    if name == "shaders" || name == "pipelines" {
        return dir.parent().unwrap_or(dir).to_path_buf();
    }
    if name == "blobs" || name.starts_with("blobs-") {
        if let Some(pipelines) = dir.parent() {
            if pipelines.file_name().and_then(|n| n.to_str()) == Some("pipelines") {
                return pipelines.parent().unwrap_or(pipelines).to_path_buf();
            }
            return pipelines.to_path_buf();
        }
    }
    dir.to_path_buf()
}

/// Total bytes currently used by `shaders` and `pipelines` under `cache_root`.
pub(crate) fn measure_usage(cache_root: &Path) -> u64 {
    let mut total = 0u64;
    for sub in ["shaders", "pipelines"] {
        let root = cache_root.join(sub);
        if !root.is_dir() {
            continue;
        }
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if ft.is_file()
                    && let Ok(meta) = entry.metadata()
                {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }
    total
}

static CACHE: Mutex<State> = Mutex::new(State {
    at: None,
    free: None,
    charged: 0,
    used: None,
    cap: None,
    paused: None,
});
static SEED_STARTED: AtomicBool = AtomicBool::new(false);

fn ensure_background_seed(dir: &Path) {
    if SEED_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let root = cache_root_for(dir);
    let _ = std::thread::Builder::new()
        .name("larp-cache-size".into())
        .spawn(move || {
            let bytes = measure_usage(&root);
            let mut s = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if s.used.is_none() {
                s.used = Some(bytes);
                s.cap = configured_cap();
            }
        });
}

impl State {
    fn admit(&mut self, len: usize) -> bool {
        let block = if len == 0 {
            0
        } else {
            (len as u64).saturating_add(4095) & !4095
        };
        let requested = self.charged.saturating_add(block);
        let low_floor = FLOOR + if matches!(self.paused, Some(PauseReason::LowDiskFree { .. })) { HYSTERESIS } else { 0 };
        let low_free = self.free.filter(|&f| f.saturating_sub(requested) < low_floor);
        let cap_hit = match (self.cap, self.used) {
            (Some(cap), Some(used)) => {
                let resume_margin = HYSTERESIS.min(cap / 4);
                let cap_limit = if matches!(self.paused, Some(PauseReason::CapReached { .. })) {
                    cap.saturating_sub(resume_margin)
                } else {
                    cap
                };
                let over = if block == 0 {
                    used >= cap_limit
                } else {
                    used.saturating_add(block) > cap_limit
                };
                over.then_some((used, cap))
            }
            _ => None,
        };
        let next_pause = if let Some(available) = low_free {
            Some(PauseReason::LowDiskFree { available, floor: FLOOR })
        } else if let Some((used, cap)) = cap_hit {
            Some(PauseReason::CapReached { used, cap })
        } else {
            None
        };
        if self.paused != next_pause {
            if let Some(reason) = next_pause {
                tracing::warn!(reason = %reason.describe(), "disk cache writes paused, rendering continues");
            } else {
                tracing::info!(available = ?self.free, used = ?self.used, "disk cache writes resumed");
            }
            self.paused = next_pause;
        }
        if next_pause.is_none() {
            self.charged = requested;
            if block > 0
                && let Some(used) = &mut self.used
            {
                *used = used.saturating_add(block);
            }
        }
        next_pause.is_none()
    }

    fn record_reclaimed(&mut self, bytes: u64) {
        if let Some(used) = &mut self.used {
            *used = used.saturating_sub(bytes);
        }
        if let Some(free) = &mut self.free {
            *free = free.saturating_add(bytes);
        }
        if self.paused.is_some() {
            let _ = self.admit(0);
        }
    }
}

/// Synchronously seed current shader + pipeline cache usage for offline tools
/// (`prepare-shaders`, `prepare-pipelines`).
pub fn seed_usage(cache_root: &Path) -> u64 {
    SEED_STARTED.store(true, Ordering::Release);
    let bytes = measure_usage(cache_root);
    let free = space(cache_root);
    let cap = configured_cap();
    let mut s = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    s.at = Some(Instant::now());
    s.free = free;
    s.charged = 0;
    s.used = Some(bytes);
    s.cap = cap;
    s.paused = None;
    let _ = s.admit(0);
    bytes
}

/// Subtract reclaimed bytes after pruning so subsequent writes see freed budget.
pub(crate) fn record_reclaimed(bytes: u64) {
    if bytes == 0 {
        return;
    }
    let mut s = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    s.record_reclaimed(bytes);
}

/// Whether disk cache writes are currently paused due to low free space or cap.
pub fn is_paused() -> bool {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).paused.is_some()
}

/// Human-readable reason when disk cache writes are paused.
pub fn pause_reason() -> Option<PauseReason> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).paused
}

pub(crate) fn admit(dir: &Path, len: usize) -> bool {
    let cap = configured_cap();
    if cap.is_some() {
        ensure_background_seed(dir);
    }
    let mut s = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    s.cap = cap;
    if s.at.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) || s.charged >= 64 << 20 {
        s.at = Some(Instant::now());
        s.free = space(dir);
        s.charged = 0;
    }
    s.admit(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leave_room_for_saves_and_resume_after_recovery() {
        let mut s = State { free: Some(FLOOR + 8192), ..Default::default() };
        assert!(s.admit(4097));
        assert!(!s.admit(1));
        assert!(matches!(s.paused, Some(PauseReason::LowDiskFree { .. })));
        s.charged = 0;
        assert!(!s.admit(1));
        s.free = Some(FLOOR + HYSTERESIS + 4096);
        assert!(s.admit(1));
        assert!(s.paused.is_none());
        s.free = Some(0);
        assert!(!s.admit(0));
    }

    #[test]
    fn cap_pauses_writes_and_resumes_after_reclaim() {
        let cap = 4 << 30;
        let mut s = State {
            free: Some(100 << 30),
            used: Some(cap - 8192),
            cap: Some(cap),
            ..Default::default()
        };
        assert!(s.admit(0));
        assert!(s.admit(4096));
        assert_eq!(s.used, Some(cap - 4096));
        assert!(!s.admit(8192));
        assert!(matches!(s.paused, Some(PauseReason::CapReached { .. })));
        // Small reclaim inside hysteresis keeps pause active.
        s.record_reclaimed(1 << 20);
        assert!(s.paused.is_some());
        // Reclaiming past hysteresis resumes writes.
        s.record_reclaimed(HYSTERESIS + (1 << 20));
        assert!(s.paused.is_none());
        assert!(s.admit(4096));
    }

    #[test]
    fn parse_cap_handles_default_zero_and_invalid() {
        assert_eq!(parse_cap_bytes(None), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("")), Some(DEFAULT_CAP_GB << 30));
        assert_eq!(parse_cap_bytes(Some("0")), None);
        assert_eq!(parse_cap_bytes(Some("16")), Some(16 << 30));
        assert_eq!(parse_cap_bytes(Some("not-a-number")), Some(DEFAULT_CAP_GB << 30));
    }

    #[test]
    fn cache_root_normalizes_shader_and_pipeline_subdirs() {
        let base = Path::new("C:/cache");
        assert_eq!(cache_root_for(&base.join("shaders")), base);
        assert_eq!(cache_root_for(&base.join("pipelines")), base);
        assert_eq!(cache_root_for(&base.join("pipelines").join("blobs")), base);
        assert_eq!(cache_root_for(&base.join("pipelines").join("blobs-abc123")), base);
    }
}
