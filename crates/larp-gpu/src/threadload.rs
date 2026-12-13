//! Which threads of the process use the processors, by name.
//!
//! The F9 overlay's "busiest thread" says how busy the busiest thread is;
//! this says which thread it is, there and in the log: with each frame
//! line (every 5 s) a line `cpu: busiest threads ...` names the busiest
//! threads since the line before, each with its share of one processor.
//! A thread near 100% holds the frame rate back, and whose it is says
//! what to change: the title's own (`title image+0x...`, named by
//! `larp-hle`'s placement when it starts), a list translator
//! (`larp-list-N`), a pipeline worker (`larp-pipelines-N`), the driver's,
//! or another of the layer's.
//!
//! The figures come from one `NtQuerySystemInformation(SystemProcessInformation)`
//! per reading (every thread's kernel + user time); names from
//! `GetThreadDescription`, for the few threads said.

use std::sync::Mutex;
use std::time::Instant;

/// Threads said in the log line.
const SAID: usize = 6;

/// Each thread of this process: its id and kernel + user time (100 ns units).
/// Empty where the host will not say.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn threads() -> Vec<(u32, u64)> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    }

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
    static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let mut buf = BUF.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if buf.len() < 256 * 1024 {
        buf.resize(256 * 1024, 0);
    }
    let mut ret_len = 0u32;
    for _ in 0..4 {
        // SAFETY: querying SystemProcessInformation into a reusable buffer
        // of the length given.
        let st = unsafe {
            NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buf.as_mut_ptr().cast(), buf.len() as u32, &mut ret_len)
        };
        if st >= 0 {
            // SAFETY: plain process ID query.
            let me = unsafe { GetCurrentProcessId() };
            return process_threads(&buf[..(ret_len as usize).min(buf.len())], me);
        }
        if st == STATUS_INFO_LENGTH_MISMATCH {
            let next_len = (ret_len as usize).max(buf.len() * 2).min(32 * 1024 * 1024);
            buf.resize(next_len, 0);
        } else {
            break;
        }
    }
    Vec::new()
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn threads() -> Vec<(u32, u64)> {
    Vec::new()
}

/// Thread IDs and kernel + user times from a Windows x64 SystemProcessInformation snapshot.
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn process_threads(mut buf: &[u8], me: u32) -> Vec<(u32, u64)> {
    const HEADER: usize = 0x100;
    const THREAD: usize = 0x50;
    while buf.len() >= HEADER {
        let next = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        let end = if next == 0 { buf.len() } else { next };
        if !(HEADER..=buf.len()).contains(&end) {
            break;
        }
        // UniqueProcessId is at +0x50. +0x68 is the process key (#315).
        let pid = u64::from_le_bytes(buf[0x50..0x58].try_into().unwrap());
        if pid == u64::from(me) {
            let count = u32::from_le_bytes(buf[4..8].try_into().unwrap()) as usize;
            let mut out = Vec::with_capacity(count.min((end - HEADER) / THREAD));
            for thread in buf[HEADER..end].chunks_exact(THREAD).take(count) {
                let tid = u64::from_le_bytes(thread[0x30..0x38].try_into().unwrap()) as u32;
                if tid != 0 {
                    let kernel = i64::from_le_bytes(thread[..8].try_into().unwrap()).max(0) as u64;
                    let user = i64::from_le_bytes(thread[8..16].try_into().unwrap()).max(0) as u64;
                    out.push((tid, kernel + user));
                }
            }
            return out;
        }
        buf = &buf[end..];
    }
    Vec::new()
}

#[cfg(test)]
#[test]
fn thread_sample_matches_the_process_id_and_stays_within_its_record() {
    let mut buf = [0u8; 0x350];
    buf[..4].copy_from_slice(&0x100u32.to_le_bytes());
    buf[0x68..0x70].copy_from_slice(&42u64.to_le_bytes()); // Decoy process key.
    let process = &mut buf[0x100..];
    process[..4].copy_from_slice(&0x150u32.to_le_bytes());
    process[4..8].copy_from_slice(&2u32.to_le_bytes()); // Only one complete thread fits.
    process[0x50..0x58].copy_from_slice(&42u64.to_le_bytes());
    process[0x100..0x108].copy_from_slice(&7i64.to_le_bytes());
    process[0x108..0x110].copy_from_slice(&11i64.to_le_bytes());
    process[0x130..0x138].copy_from_slice(&17u64.to_le_bytes());
    process[0x180..0x188].copy_from_slice(&99u64.to_le_bytes()); // In the next process.
    assert_eq!(process_threads(&buf, 42), [(17, 18)]);
    assert!(process_threads(&buf, 43).is_empty());
}

/// The name a thread was given (`SetThreadDescription`), if any.
#[cfg(windows)]
pub(crate) fn name_of(thread: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle opened and closed here; the description is the
    // system's string, freed with `LocalFree`.
    unsafe {
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if handle.is_null() {
            return String::new();
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        let ok = GetThreadDescription(handle, &mut text) >= 0 && !text.is_null();
        let mut name = String::new();
        if ok {
            let mut n = 0;
            while *text.add(n) != 0 && n < 256 {
                n += 1;
            }
            name = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            windows_sys::Win32::Foundation::LocalFree(text.cast());
        }
        CloseHandle(handle);
        name
    }
}

#[cfg(not(windows))]
pub(crate) fn name_of(_thread: u32) -> String {
    String::new()
}

/// A thread as said: its name, else its id.
pub(crate) fn called(thread: u32) -> String {
    let name = name_of(thread);
    if name.is_empty() { format!("thread {thread}") } else { name }
}

/// Each thread's share of one processor between two readings (`before`,
/// `now`: id and time in 100 ns units) `wall` 100 ns units apart, the
/// busiest first; threads not in both readings are left out.
fn shares(before: &[(u32, u64)], now: &[(u32, u64)], wall: f64) -> Vec<(u32, f64)> {
    if wall <= 0.0 {
        return Vec::new();
    }
    let mut out: Vec<(u32, f64)> = now
        .iter()
        .filter_map(|&(id, t)| {
            before
                .iter()
                .find(|p| p.0 == id)
                .map(|p| (id, (t.saturating_sub(p.1) as f64 * 100.0 / wall).clamp(0.0, 100.0)))
        })
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
#[test]
fn shares_are_of_one_processor_busiest_first_and_skip_new_threads() {
    // 1 s = 10,000,000 units.
    let before = [(1, 0), (2, 1_000_000), (3, 0)];
    let now = [(1, 5_000_000), (2, 11_000_000), (4, 9_000_000)];
    assert_eq!(shares(&before, &now, 10_000_000.0), [(2, 100.0), (1, 50.0)]);
    assert!(shares(&before, &now, 0.0).is_empty());
}

/// The log line of the busiest threads since the last call, and the sum of
/// all of them (in processors); `None` at the first call or where the host
/// will not say.
pub(crate) fn report_line() -> Option<String> {
    static LAST: Mutex<Option<(Instant, Vec<(u32, u64)>)>> = Mutex::new(None);
    let now = threads();
    if now.is_empty() {
        return None;
    }
    let at = Instant::now();
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let previous = last.replace((at, now.clone()));
    let (then, before) = previous?;
    let wall = at.duration_since(then).as_secs_f64() * 1e7;
    let shares = shares(&before, &now, wall);
    let total: f64 = shares.iter().map(|s| s.1).sum();
    let listed: Vec<String> =
        shares.iter().take(SAID).map(|&(id, pct)| format!("{} {pct:.0}%", called(id))).collect();
    Some(format!(
        "cpu: busiest threads over {:.1} s (% of one processor): {}; all {} threads {:.1} processors",
        wall / 1e7,
        listed.join(", "),
        now.len(),
        total / 100.0
    ))
}
