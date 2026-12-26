//! HLSL compiled at run time, for the few passes of ours that have no
//! precompiled program beside them (the DLSS Ray Reconstruction guide
//! decode and mask combine, in [`super::rrdecode`] and [`super::rrmask`],
//! ported from the old renderer's `host::compile`).
//!
//! `d3dcompiler_47.dll` is loaded from `System32` only and `D3DCompile` is
//! called by pointer, as NVAPI is loaded in [`super::reflex`]: nothing of
//! the compiler is linked into this program, and no shader compiler ships
//! with it. Where the library or the export is not there, or the source
//! does not compile, the caller falls back (Super Resolution, in the
//! passes' case) and the failure is said once per shader. Compiled blobs
//! are kept by (entry, target) for the run, so a source is compiled at
//! most once.
//!
//! The compiler is called with flags 0, as the old renderer's
//! `host::compile` calls it.
use std::collections::BTreeMap;
use std::ffi::{CString, c_void};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D::ID3DBlob;
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
#[cfg(windows)]
use windows::core::{PCSTR, w};

/// `D3DCompile` (`d3dcompiler_47.dll`): source and its length, a name for
/// messages, no defines and no include handler, the entry point and
/// target, flags, and the code and error blobs it writes. Declared here,
/// as the `windows` features this crate asks for carry no `Fxc`.
#[cfg(windows)]
type CompileFn = unsafe extern "system" fn(
    source: *const c_void,
    source_bytes: usize,
    name: PCSTR,
    defines: *const c_void,
    include: *const c_void,
    entry: PCSTR,
    target: PCSTR,
    flags1: u32,
    flags2: u32,
    code: *mut Option<ID3DBlob>,
    errors: *mut Option<ID3DBlob>,
) -> i32;

/// `D3DCompile`, loaded once from `System32`; `None` where it is not there
/// (said by [`compile`]'s caller, once per shader).
#[cfg(windows)]
fn compiler() -> Option<CompileFn> {
    static FOUND: OnceLock<Option<CompileFn>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        // SAFETY: the platform's compiler library from Windows' folder, for
        // good; the export has the signature above (`d3dcompiler.h`), and a
        // null answer is refused before it is called.
        unsafe {
            let library = LoadLibraryExW(w!("d3dcompiler_47.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let at = GetProcAddress(library, PCSTR(c"D3DCompile".as_ptr().cast::<u8>()))?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, CompileFn>(at))
        }
    })
}

/// Compiled blobs and the failures that preceded them, by (entry, target):
/// a shader is compiled once for the run, and a failure is not retried.
static BLOBS: Mutex<BTreeMap<(&'static str, &'static str), Result<Vec<u8>, String>>> = Mutex::new(BTreeMap::new());

/// A blob's bytes, as text shows them.
fn text(blob: &ID3DBlob) -> String {
    // SAFETY: a live blob's own bytes.
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// Compiles `source` for `entry` at `target` (`cs_5_1` for the passes here),
/// once per (entry, target) pair for the run. An error says what the
/// compiler said, or why it could not be asked.
#[cfg(windows)]
pub(crate) fn compile(source: &str, entry: &'static str, target: &'static str) -> Result<Vec<u8>, String> {
    let key = (entry, target);
    if let Some(made) = BLOBS.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return made.clone();
    }
    let made = compile_now(source, entry, target);
    if let Err(why) = &made {
        tracing::warn!(entry, target, why, "HLSL: a shader of ours did not compile; what needs it falls back (said once per shader)");
    }
    BLOBS.lock().unwrap_or_else(PoisonError::into_inner).insert(key, made.clone());
    made
}

#[cfg(not(windows))]
pub(crate) fn compile(_source: &str, _entry: &'static str, _target: &'static str) -> Result<Vec<u8>, String> {
    Err("D3DCompile is a Windows library: there is no shader compiler here".into())
}

/// The one compilation of [`compile`], on Windows.
#[cfg(windows)]
fn compile_now(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let compile = compiler().ok_or("d3dcompiler_47.dll (D3DCompile) is not in System32")?;
    let entry = CString::new(entry).map_err(|_| "the entry point has a zero byte".to_owned())?;
    let target = CString::new(target).map_err(|_| "the target has a zero byte".to_owned())?;
    let name = CString::new("larp").expect("a plain name");
    let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: the source, names and compiler live through the call; the out
    // blobs are ours. No defines and no include handler: the sources here
    // are whole.
    let status = unsafe {
        compile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR(name.as_ptr().cast::<u8>()),
            std::ptr::null(),
            std::ptr::null(),
            PCSTR(entry.as_ptr().cast::<u8>()),
            PCSTR(target.as_ptr().cast::<u8>()),
            0,
            0,
            &mut code,
            &mut errors,
        )
    };
    match (code, status) {
        (Some(code), status) if status >= 0 => Ok(text_bytes(&code)),
        (_, status) => {
            let said = errors.as_ref().map(|e| text(e)).unwrap_or_default();
            Err(if said.is_empty() {
                format!("D3DCompile: HRESULT {status:#x}")
            } else {
                format!("D3DCompile: HRESULT {status:#x}: {said}")
            })
        }
    }
}

/// A blob's bytes.
fn text_bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: a live blob's own bytes.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) }.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shader_of_ours_compiles_when_the_platform_compiler_is_there() {
        // (Where there is no compiler the passes fall back; that is not a
        // failure of this test's subject. On Windows the compiler is part
        // of the platform, so the sources here are held to compile.)
        #[cfg(windows)]
        {
            let source = "[numthreads(1,1,1)] void hustler_hlsl_probe() {}\n";
            // (A name no pass uses: the cache must not serve another's blob.)
            match compile(source, "hustler_hlsl_probe", "cs_5_1") {
                Ok(code) => assert!(!code.is_empty()),
                Err(why) => assert!(why.contains("d3dcompiler_47"), "a compile failed for another reason: {why}"),
            }
            // (And a call again gives the same answer, compiled or not.)
            assert_eq!(
                compile(source, "hustler_hlsl_probe", "cs_5_1").map(|c| c.len()),
                compile(source, "hustler_hlsl_probe", "cs_5_1").map(|c| c.len())
            );
        }
        #[cfg(not(windows))]
        assert!(compile("", "probe", "cs_5_1").is_err());
    }
}
