//! NVIDIA's NGX, loaded, and DLSS Super Resolution found or not.
//!
//! NGX is the driver's own library: its core, `_nvngx.dll`, is found through the registry (where the driver put it), and its functions are
//! called by pointer. Nothing of NVIDIA's is linked into this program, and no NVIDIA library is part of it: `scripts/get-runtimes.ps1` puts
//! `nvngx_dlss.dll` in a `dlss` folder beside the program (a `streamline` folder there is searched after it), and NGX looks for its feature
//! libraries in the folders [`load`] hands it.
//!
//! Loading is all this is. What the capability parameters say of Super Resolution is kept with the core's functions in [`Ngx`];
//! making a feature and evaluating it are in [`super::dlss`], which these functions serve. No setting of the player's is read here.

// Loading is called at startup where DLSS is wanted (in `start`); the rest of what is here is for [`super::dlss`], so what it does
// not call yet is still allowed to be unused until it gets there.
#![allow(dead_code)]

use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The version of NGX this loader asks for (`NVSDK_NGX_Version` in `nvsdk_ngx_defs.h`), given to its init.
const VERSION_API: u32 = 0x15;
/// NGX's engine kind for a program with no engine of its own (`NVSDK_NGX_ENGINE_CUSTOM`).
const ENGINE_CUSTOM: i32 = 0;
/// NGX's number for Super Resolution (`NVSDK_NGX_Feature_SuperSampling`): the feature the next slice makes.
pub(crate) const FEATURE_SUPER_SAMPLING: i32 = 1;
/// NGX's number for Ray Reconstruction (`NVSDK_NGX_Feature_RayReconstruction`), in `nvngx_dlssd.dll`.
pub(crate) const FEATURE_RAY_RECONSTRUCTION: i32 = 13;
/// The library of DLSS Super Resolution that NGX looks for in the model folders.
const MODEL_LIBRARY: &str = "nvngx_dlss.dll";
/// The library of DLSS Ray Reconstruction that NGX looks for in the model folders.
const RR_MODEL_LIBRARY: &str = "nvngx_dlssd.dll";

// ---- What NGX answers --------------------------------------------------------------------------------------------------------------------

/// `NVSDK_NGX_SUCCEED`.
pub(crate) fn succeeded(result: u32) -> bool {
    result & 0xFFF0_0000 != 0xBAD0_0000
}

/// What NGX's header says of a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResultName {
    /// The header's name for it, without the `NVSDK_NGX_Result_` or `NVSDK_NGX_Result_FAIL_` before it.
    pub name: &'static str,
    /// The header's comment on it, in short.
    pub meaning: &'static str,
}

/// The name and meaning NGX's header gives a failure (`NVSDK_NGX_Result`).
/// None: a success, or a failure the header has no name for.
///
/// From `include/nvsdk_ngx_defs.h` of NVIDIA/DLSS (commit 9981c63), lines 96 to 178; each arm names the line of its value.
pub(crate) fn result_name(result: u32) -> Option<ResultName> {
    let (name, meaning) = match result {
        // Line 102.
        0xBAD0_0000 => ("Fail", "a failure of no named kind"),
        // Line 106.
        0xBAD0_0001 => (
            "FeatureNotSupported",
            "not supported by this system, card or graphics API",
        ),
        // Line 113.
        0xBAD0_0002 => (
            "PlatformError",
            "an error in the graphics API, the operating system or a library NGX uses, such as NvAPI",
        ),
        // Line 118.
        0xBAD0_0003 => (
            "FeatureAlreadyExists",
            "a feature with the same parameters exists already",
        ),
        // Line 121.
        0xBAD0_0004 => ("FeatureNotFound", "no feature of this handle was found"),
        // Line 125.
        0xBAD0_0005 => (
            "InvalidParameter",
            "a parameter had the wrong value or type, or a required one was missing",
        ),
        // Line 130.
        0xBAD0_0006 => (
            "ScratchBufferTooSmall",
            "a scratch buffer was needed, and none or too small a one was given",
        ),
        // Line 134.
        0xBAD0_0007 => ("NotInitialized", "NGX was not initialised"),
        // Line 138.
        0xBAD0_0008 => (
            "UnsupportedInputFormat",
            "an input buffer has a format that is not supported",
        ),
        // Line 143.
        0xBAD0_0009 => (
            "RWFlagMissing",
            "an output buffer does not allow unordered access",
        ),
        // Line 146.
        0xBAD0_000A => ("MissingInput", "a required input was not given"),
        // Line 150.
        0xBAD0_000B => (
            "UnableToInitializeFeature",
            "the feature could not be initialised, likely because its library was not found",
        ),
        // Line 154.
        0xBAD0_000C => ("OutOfDate", "a newer driver or feature library is needed"),
        // Line 158.
        0xBAD0_000D => ("OutOfGPUMemory", "not enough GPU memory"),
        // Line 161.
        0xBAD0_000E => (
            "UnsupportedFormat",
            "a buffer has a format that is not supported",
        ),
        // Line 165.
        0xBAD0_000F => (
            "UnableToWriteToAppDataPath",
            "NGX has no permission to write to its data folder",
        ),
        // Line 169.
        0xBAD0_0010 => (
            "UnsupportedParameter",
            "a parameter or its value is not supported by this version",
        ),
        // Line 173.
        0xBAD0_0011 => (
            "Denied",
            "NVIDIA has restricted the feature for this application",
        ),
        // Line 177.
        0xBAD0_0012 => (
            "NotImplemented",
            "not implemented in this version of NGX, the driver or the feature library",
        ),
        _ => return None,
    };
    Some(ResultName { name, meaning })
}

/// A result code as a message shows it: the number, and where the header names it ([`result_name`]) the name and meaning, as in
/// `0xbad00005 (InvalidParameter: a parameter had the wrong value ...)`.
pub(crate) fn result_text(result: u32) -> String {
    match result_name(result) {
        Some(ResultName { name, meaning }) => format!("{result:#x} ({name}: {meaning})"),
        None => format!("{result:#x}"),
    }
}

/// A feature's `FeatureInitResult` capability parameter as a message shows it: a result code ([`result_text`]) NGX gives as a signed integer,
/// or that NGX gave none.
pub(crate) fn init_result_text(init_result: Option<i32>) -> String {
    init_result.map_or("not given".to_owned(), |result| result_text(result as u32))
}

// ---- The core's functions ----------------------------------------------------------------------------------------------------------------

/// `NVSDK_NGX_D3D12_Init`: by an application number, where [`InitProjectId`] inits by a project identifier. Loading uses the identifier; this
/// is kept for the table, for a core that offers it.
type Init = unsafe extern "C" fn(
    application: u32,
    engine: i32,
    engine_version: *const u8,
    data_path: *const u16,
    device: *mut c_void,
    version: u32,
    info: *const CommonInfo,
) -> u32;
/// `NVSDK_NGX_D3D12_Init_ProjectID`.
type InitProjectId = unsafe extern "C" fn(
    project: *const u8,
    engine: i32,
    engine_version: *const u8,
    data_path: *const u16,
    device: *mut c_void,
    version: u32,
    info: *const CommonInfo,
) -> u32;
/// `NVSDK_NGX_D3D12_GetCapabilityParameters`, and `NVSDK_NGX_D3D12_AllocateParameters`: each writes a parameter map's pointer.
pub(crate) type GetParams = unsafe extern "C" fn(out: *mut *mut Params) -> u32;
/// `NVSDK_NGX_D3D12_DestroyParameters`.
pub(crate) type DestroyParams = unsafe extern "C" fn(params: *mut Params) -> u32;
/// `NVSDK_NGX_D3D12_CreateFeature`.
pub(crate) type CreateFeature = unsafe extern "C" fn(
    list: *mut c_void,
    feature: i32,
    params: *mut Params,
    handle: *mut *mut c_void,
) -> u32;
/// `NVSDK_NGX_D3D12_EvaluateFeature`.
pub(crate) type EvaluateFeature = unsafe extern "C" fn(
    list: *mut c_void,
    handle: *const c_void,
    params: *const Params,
    progress: *const c_void,
) -> u32;
/// `NVSDK_NGX_D3D12_ReleaseFeature`.
pub(crate) type ReleaseFeature = unsafe extern "C" fn(handle: *mut c_void) -> u32;
/// `NVSDK_NGX_D3D12_GetOptimalSettings`, where the core offers it: it reads a parameter map (the output's sizes and the quality
/// wanted) and writes the render sizes it recommends into the same map.
pub(crate) type GetOptimalSettings = unsafe extern "C" fn(params: *mut Params) -> u32;
/// `NVSDK_NGX_D3D12_Shutdown`, where the core offers it.
type Shutdown = unsafe extern "C" fn() -> u32;
type LogCallback = unsafe extern "C" fn(message: *const u8, level: u32, feature: i32);

/// `NVSDK_NGX_FeatureCommonInfo`, as NGX reads it.
#[repr(C)]
pub(crate) struct CommonInfo {
    paths: *const *const u16,
    path_count: u32,
    internal: *mut c_void,
    log: Option<LogCallback>,
    log_level: u32,
    other_sinks_off: bool,
}

// ---- A parameter map ---------------------------------------------------------------------------------------------------------------------

/// `NVSDK_NGX_Parameter`: a C++ object, its virtual function table first.
#[repr(C)]
pub(crate) struct Params {
    vtable: *const usize,
}

/// Where each `Set` and `Get` overload of `NVSDK_NGX_Parameter` is in its table. Declared: `Set` for u64, f32, f64, u32, i32, D3D11, D3D12,
/// pointer, the same eight `Get`, then `Reset`. MSVC places the overloads of one name in reverse order of declaration; which layout the core
/// has is found at loading ([`probe`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    set_u32: usize,
    set_i32: usize,
    set_f32: usize,
    set_d3d12: usize,
    set_pointer: usize,
    get_u32: usize,
    get_i32: usize,
    get_f32: usize,
    name: &'static str,
}

const LAYOUTS: [Layout; 2] = [
    Layout {
        set_u32: 4,
        set_i32: 3,
        set_f32: 6,
        set_d3d12: 1,
        set_pointer: 0,
        get_u32: 12,
        get_i32: 11,
        get_f32: 14,
        name: "overloads in reverse order",
    },
    Layout {
        set_u32: 3,
        set_i32: 4,
        set_f32: 1,
        set_d3d12: 6,
        set_pointer: 7,
        get_u32: 11,
        get_i32: 12,
        get_f32: 9,
        name: "overloads in declared order",
    },
];

/// A parameter map of NGX's and the layout of its table.
#[derive(Clone, Copy)]
pub(crate) struct Map {
    pub(crate) params: *mut Params,
    pub(crate) layout: Layout,
}

impl Map {
    fn slot(&self, index: usize) -> usize {
        // SAFETY: a live map from the core; its table has 17 entries and every index here is below that.
        unsafe { (*self.params).vtable.add(index).read() }
    }

    pub(crate) fn set_u32(&self, name: &CStr, value: u32) {
        // SAFETY: the table's entry for this overload ([`Layout`]).
        let f: unsafe extern "C" fn(*mut Params, *const u8, u32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_u32)) };
        // SAFETY: a live map and a terminated name.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// The next slice puts i32 parameters (a feature's sizes and flags) with this.
    pub(crate) fn set_i32(&self, name: &CStr, value: i32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, i32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_i32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    pub(crate) fn set_f32(&self, name: &CStr, value: f32) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, f32) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_f32)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A D3D12 resource the feature reads or writes. The next slice puts its pictures with this.
    pub(crate) fn set_resource(&self, name: &CStr, value: *mut c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *mut c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_d3d12)) };
        // SAFETY: as `set_u32`; NGX holds no reference to the resource.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A pointer the feature reads at its evaluation (a matrix): it must stay valid until then. The next slice puts those with this.
    pub(crate) fn set_pointer(&self, name: &CStr, value: *const c_void) {
        // SAFETY: as `set_u32`.
        let f: unsafe extern "C" fn(*mut Params, *const u8, *const c_void) =
            unsafe { std::mem::transmute(self.slot(self.layout.set_pointer)) };
        // SAFETY: as `set_u32`.
        unsafe { f(self.params, name.as_ptr().cast(), value) };
    }

    /// A `Get` overload into eight bytes (wider than any of the kinds read).
    fn get(&self, index: usize, name: &CStr) -> Option<u64> {
        let mut out = 0u64;
        // SAFETY: the table's entry; every overload takes a pointer to at most eight bytes.
        let f: unsafe extern "C" fn(*const Params, *const u8, *mut u64) -> u32 =
            unsafe { std::mem::transmute(self.slot(index)) };
        // SAFETY: a live map, a terminated name and eight writable bytes.
        let result = unsafe { f(self.params, name.as_ptr().cast(), &mut out) };
        succeeded(result).then_some(out)
    }

    pub(crate) fn get_i32(&self, name: &CStr) -> Option<i32> {
        self.get(self.layout.get_i32, name).map(|v| v as u32 as i32)
    }

    pub(crate) fn get_u32(&self, name: &CStr) -> Option<u32> {
        self.get(self.layout.get_u32, name).map(|v| v as u32)
    }
}

// ---- What loading found ------------------------------------------------------------------------------------------------------------------

/// What a capability parameter map says of DLSS Super Resolution (`SuperSampling.*`) and of Ray Reconstruction
/// (`SuperSamplingDenoising.*`, as the old renderer asks them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Capability {
    /// `SuperSampling.Available`, as NGX gave it (`1`: there).
    pub(crate) available: Option<i32>,
    /// `SuperSampling.NeedsUpdatedDriver` (`1`: a newer driver is needed).
    pub(crate) needs_updated_driver: Option<i32>,
    /// `SuperSampling.FeatureInitResult`, a result code given as a signed integer.
    pub(crate) init_result: Option<i32>,
    /// `SuperSamplingDenoising.Available` (`1`: Ray Reconstruction's library was found).
    pub(crate) rr_available: Option<i32>,
    /// `SuperSamplingDenoising.NeedsUpdatedDriver`.
    pub(crate) rr_needs_updated_driver: Option<i32>,
    /// `SuperSamplingDenoising.FeatureInitResult`, as a signed integer.
    pub(crate) rr_init_result: Option<i32>,
}

impl Capability {
    /// Whether NGX said Super Resolution is available. (It says nothing here of the driver being new enough: see
    /// [`Self::needs_newer_driver`].)
    pub(crate) fn available(&self) -> bool {
        self.available == Some(1)
    }

    /// Whether NGX said the driver is too old for Super Resolution.
    pub(crate) fn needs_newer_driver(&self) -> bool {
        self.needs_updated_driver.is_some_and(|v| v != 0)
    }

    /// Whether NGX said Ray Reconstruction is available.
    pub(crate) fn rr_available(&self) -> bool {
        self.rr_available == Some(1)
    }

    /// Whether NGX said the driver is too old for Ray Reconstruction.
    pub(crate) fn rr_needs_newer_driver(&self) -> bool {
        self.rr_needs_updated_driver.is_some_and(|v| v != 0)
    }
}

/// The core's functions and what its capability parameters said of Super Resolution, once [`load`] has made them ready.
///
/// Held for the slice that makes a DLSS feature ([`super::dlss`]): beyond the init, the probe and the capability question of
/// [`load`], its create and evaluate functions are called from there, under [`lock`].
pub(crate) struct Ngx {
    /// `NVSDK_NGX_D3D12_Init`, where the core offers it; loading inits by project identifier.
    pub(crate) init: Option<Init>,
    /// `NVSDK_NGX_D3D12_Init_ProjectID`, the init [`load`] made.
    pub(crate) init_project_id: InitProjectId,
    /// `NVSDK_NGX_D3D12_GetCapabilityParameters`.
    pub(crate) capability_params: GetParams,
    /// `NVSDK_NGX_D3D12_AllocateParameters`.
    pub(crate) allocate: GetParams,
    /// `NVSDK_NGX_D3D12_DestroyParameters`.
    pub(crate) destroy: DestroyParams,
    /// `NVSDK_NGX_D3D12_CreateFeature`.
    pub(crate) create: CreateFeature,
    /// `NVSDK_NGX_D3D12_EvaluateFeature`.
    pub(crate) evaluate: EvaluateFeature,
    /// `NVSDK_NGX_D3D12_ReleaseFeature`.
    pub(crate) release: ReleaseFeature,
    /// `NVSDK_NGX_D3D12_GetOptimalSettings`, where the core offers it.
    pub(crate) optimal_settings: Option<GetOptimalSettings>,
    /// `NVSDK_NGX_D3D12_Shutdown`, where the core offers it.
    pub(crate) shutdown: Option<Shutdown>,
    /// Where the core's parameter maps keep each overload in their table.
    pub(crate) layout: Layout,
    /// What the capability parameters said of Super Resolution.
    pub(crate) capability: Capability,
    /// The core that was loaded, by the path it was loaded from.
    pub(crate) core: String,
    /// The model folders handed to NGX, in search order.
    pub(crate) models: Vec<PathBuf>,
}

impl Ngx {
    /// Whether Super Resolution is there, by the capability parameters: available, and the driver new enough. (An [`Ngx`] is only given
    /// back by [`load`] where both hold.)
    pub(crate) fn available(&self) -> bool {
        self.capability.available() && !self.capability.needs_newer_driver()
    }

    /// Whether Ray Reconstruction is there, by the capability parameters: available, and the driver new enough. Unlike
    /// Super Resolution it is not required for [`load`] to hand this back.
    pub(crate) fn rr_available(&self) -> bool {
        self.capability.rr_available() && !self.capability.rr_needs_newer_driver()
    }

    /// One line for the log: the core, the model folders, the maps' layout and what was said of Super Resolution and of
    /// Ray Reconstruction.
    pub(crate) fn summary(&self) -> String {
        format!(
            "NGX core {}, model folders {}; parameter maps with {}; SuperSampling.Available {:?}, NeedsUpdatedDriver {:?}, \
             FeatureInitResult {}; SuperSamplingDenoising.Available {:?}, NeedsUpdatedDriver {:?}, FeatureInitResult {}",
            self.core,
            shown(&self.models),
            self.layout.name,
            self.capability.available,
            self.capability.needs_updated_driver,
            init_result_text(self.capability.init_result),
            self.capability.rr_available,
            self.capability.rr_needs_updated_driver,
            init_result_text(self.capability.rr_init_result),
        )
    }
}

/// The model folders as a message shows them.
fn shown(models: &[PathBuf]) -> String {
    if models.is_empty() {
        "none".to_owned()
    } else {
        models
            .iter()
            .map(|m| m.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

static NGX: OnceLock<Ngx> = OnceLock::new();

/// NGX, once [`load`] made it ready; none before then, or where loading failed.
pub(crate) fn loaded() -> Option<&'static Ngx> {
    NGX.get()
}

/// Whether NGX is loaded and Super Resolution is there.
pub(crate) fn available() -> bool {
    NGX.get().is_some_and(Ngx::available)
}

/// Whether NGX is loaded and Ray Reconstruction is there.
pub(crate) fn rr_available() -> bool {
    NGX.get().is_some_and(Ngx::rr_available)
}

/// NGX's calls are not thread-safe: every one goes under this. The next slice takes it around its calls.
static LOCK: Mutex<()> = Mutex::new(());

/// NGX's lock, for the calls the next slice makes into it.
pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- Finding the core and the model ------------------------------------------------------------------------------------------------------

/// A UTF-16 string, terminated.
#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The folders the registry names for NGX's core, in the order NVIDIA's own loader reads them (`nvsdk_ngx_loader.h`): the driver's keys (a
/// driver installed into the driver store), then the older location, which is the one Wine and Proton set. The loader's first source, a query
/// of the adapter for the same path, is not made.
#[cfg(windows)]
fn core_folders() -> Vec<String> {
    [
        (
            r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Parameters\NGXCore",
            "NGXPath",
        ),
        (
            r"SYSTEM\CurrentControlSet\Services\nvlddmkm\NGXCore",
            "NGXPath",
        ),
        (r"SOFTWARE\NVIDIA Corporation\Global\NGXCore", "FullPath"),
    ]
    .into_iter()
    .filter_map(|(key, value)| registry_text(key, value))
    .collect()
}

/// A text value under `HKEY_LOCAL_MACHINE`. (Declared here, as the registry is not among the Windows features this crate asks for.)
#[cfg(windows)]
fn registry_text(key: &str, value: &str) -> Option<String> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: *mut c_void,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }
    /// `HKEY_LOCAL_MACHINE`.
    const LOCAL_MACHINE: *mut c_void = 0x8000_0002_usize as *mut c_void;
    /// `RRF_RT_REG_SZ`: only a text value counts.
    const REG_SZ_ONLY: u32 = 0x0000_0002;
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 1024];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: terminated strings and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            REG_SZ_ONLY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..len]))
}

/// Loads NGX's core: from the registry's folders, else by name.
#[cfg(windows)]
fn load_core() -> Result<(usize, String), String> {
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::core::PCWSTR;
    let mut tried = Vec::new();
    let named = core_folders()
        .into_iter()
        .map(|folder| format!(r"{}\_nvngx.dll", folder.trim_end_matches('\\')));
    for path in named.chain(["_nvngx.dll".to_owned(), "nvngx.dll".to_owned()]) {
        let w = wide(&path);
        // SAFETY: a terminated path.
        if let Ok(module) = unsafe { LoadLibraryW(PCWSTR(w.as_ptr())) } {
            return Ok((module.0 as usize, path));
        }
        tried.push(path);
    }
    Err(format!("no NGX core ({})", tried.join(", ")))
}

/// An export of the core, by its address.
#[cfg(windows)]
fn export(module: usize, name: &CStr) -> Result<usize, String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::GetProcAddress;
    use windows::core::PCSTR;
    // SAFETY: a loaded module and a terminated name.
    let found =
        unsafe { GetProcAddress(HMODULE(module as *mut c_void), PCSTR(name.as_ptr().cast())) };
    found
        .map(|f| f as usize)
        .ok_or_else(|| format!("the NGX core has no {}", name.to_string_lossy()))
}

/// An export of the core where it offers one; none where it does not.
#[cfg(windows)]
fn export_optional(module: usize, name: &CStr) -> Option<usize> {
    export(module, name).ok()
}

/// The folder `LARP_DLSS_PATH` names: the launcher keeps one for both of its programs, which is not beside this one.
fn named_folder() -> Option<PathBuf> {
    std::env::var_os("LARP_DLSS_PATH").filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// The folders NGX is to search for its feature libraries in, in order: the one named ([`named_folder`]), then those
/// beside the program, `dlss` first (where `scripts/get-runtimes.ps1` puts `nvngx_dlss.dll`, and `nvngx_dlssd.dll`
/// with its `DLSSRR` component), then `streamline` (where a release may instead have put them). A folder counts only
/// where Super Resolution's library or Ray Reconstruction's is in it, so a folder holding only the second is still
/// handed to NGX.
pub(crate) fn model_folders() -> Vec<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    model_folders_from(named_folder(), exe_dir.as_deref())
}

fn model_folders_from(named: Option<PathBuf>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let beside = exe_dir.into_iter().flat_map(|base| ["dlss", "streamline"].map(|name| base.join(name)));
    let mut folders = Vec::new();
    for folder in named.into_iter().chain(beside) {
        let has_one = folder.join(MODEL_LIBRARY).is_file() || folder.join(RR_MODEL_LIBRARY).is_file();
        if has_one && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Whether `nvngx_dlssd.dll` is in one of the [`model_folders`], or beside
/// the program itself: whether NGX could find Ray Reconstruction's library at all, as the capability parameters
/// also say ([`Capability::rr_available`]).
pub(crate) fn rr_dll_present() -> bool {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    rr_dll_present_from(named_folder(), exe_dir.as_deref())
}

fn rr_dll_present_from(named: Option<PathBuf>, exe_dir: Option<&Path>) -> bool {
    let beside = exe_dir.into_iter().flat_map(|base| ["dlss", "streamline", ""].map(|name| base.join(name)));
    named.into_iter().chain(beside).any(|folder| folder.join(RR_MODEL_LIBRARY).is_file())
}

/// Which layout the core's parameter maps have: an integer and a float set and read back on a map of its own. None if neither layout reads
/// them.
#[cfg(windows)]
fn probe(allocate: GetParams, destroy: DestroyParams) -> Option<Layout> {
    for layout in LAYOUTS {
        let mut params = std::ptr::null_mut();
        // SAFETY: the core's export; it writes the map's pointer.
        if !succeeded(unsafe { allocate(&mut params) }) || params.is_null() {
            return None;
        }
        let map = Map { params, layout };
        map.set_u32(c"ngx.probe.u32", 0x1234_5678);
        map.set_f32(c"ngx.probe.f32", 2.5);
        let whole = map.get_u32(c"ngx.probe.u32") == Some(0x1234_5678)
            && map.get(layout.get_f32, c"ngx.probe.f32").map(|v| v as u32)
                == Some(2.5f32.to_bits());
        // SAFETY: a map from `allocate`.
        unsafe { destroy(params) };
        if whole {
            return Some(layout);
        }
    }
    None
}

/// Makes NGX ready on the card's device (Windows only; elsewhere there is no NGX to make ready): loads the core, inits it by a project
/// identifier, asks whether Super Resolution is there and checks the parameter maps' layout. Call once, after the device is made, and from
/// one thread; a second call gives back the NGX the first made.
///
/// Ok: NGX, with Super Resolution there (what it said is in [`Ngx::capability`]). Err: why not; whether the game runs on without DLSS is the
/// caller's.
#[cfg(not(windows))]
pub(crate) fn load() -> Result<&'static Ngx, String> {
    Err("NGX is a Windows library: there is no DLSS here".into())
}

/// Makes NGX ready on the card's device: loads the core, inits it by a project identifier, asks whether Super Resolution is there and checks
/// the parameter maps' layout. Call once, after the device is made, and from one thread; a second call gives back the NGX the first made.
///
/// Ok: NGX, with Super Resolution there (what it said is in [`Ngx::capability`]). Err: why not; whether the game runs on without DLSS is the
/// caller's.
#[cfg(windows)]
pub(crate) fn load() -> Result<&'static Ngx, String> {
    use windows::core::Interface as _;
    if let Some(ngx) = NGX.get() {
        return Ok(ngx);
    }
    let device = super::card::get()
        .ok_or("NGX: there is no device yet (the card is not made)")?
        .device
        .as_raw();
    let (module, core) = load_core()?;
    let init_plain = export_optional(module, c"NVSDK_NGX_D3D12_Init");
    let init_project_id = export(module, c"NVSDK_NGX_D3D12_Init_ProjectID")?;
    let capability_params = export(module, c"NVSDK_NGX_D3D12_GetCapabilityParameters")?;
    let allocate = export(module, c"NVSDK_NGX_D3D12_AllocateParameters")?;
    let destroy = export(module, c"NVSDK_NGX_D3D12_DestroyParameters")?;
    let create = export(module, c"NVSDK_NGX_D3D12_CreateFeature")?;
    let evaluate = export(module, c"NVSDK_NGX_D3D12_EvaluateFeature")?;
    let release = export(module, c"NVSDK_NGX_D3D12_ReleaseFeature")?;
    let optimal_settings = export_optional(module, c"NVSDK_NGX_D3D12_GetOptimalSettings");
    let shutdown = export_optional(module, c"NVSDK_NGX_D3D12_Shutdown");
    // SAFETY: the core's exports, of these signatures (`nvsdk_ngx.h`).
    let (
        init,
        init_project_id,
        capability_params,
        allocate,
        destroy,
        create,
        evaluate,
        release,
        optimal_settings,
        shutdown,
    ): (
        Option<Init>,
        InitProjectId,
        GetParams,
        GetParams,
        DestroyParams,
        CreateFeature,
        EvaluateFeature,
        ReleaseFeature,
        Option<GetOptimalSettings>,
        Option<Shutdown>,
    ) = unsafe {
        (
            init_plain.map(|f| std::mem::transmute::<usize, Init>(f)),
            std::mem::transmute::<usize, InitProjectId>(init_project_id),
            std::mem::transmute::<usize, GetParams>(capability_params),
            std::mem::transmute::<usize, GetParams>(allocate),
            std::mem::transmute::<usize, DestroyParams>(destroy),
            std::mem::transmute::<usize, CreateFeature>(create),
            std::mem::transmute::<usize, EvaluateFeature>(evaluate),
            std::mem::transmute::<usize, ReleaseFeature>(release),
            optimal_settings.map(|f| std::mem::transmute::<usize, GetOptimalSettings>(f)),
            shutdown.map(|f| std::mem::transmute::<usize, Shutdown>(f)),
        )
    };
    // The model folders (`dlss` first, then `streamline`), searched after the program's own.
    let models = model_folders();
    // Kept for the run: NGX may look in these folders after init returns.
    let paths: &'static [*const u16] = Box::leak(
        models
            .iter()
            .map(|p| Box::leak(wide(&p.to_string_lossy()).into_boxed_slice()).as_ptr())
            .collect(),
    );
    let info: &'static CommonInfo = Box::leak(Box::new(CommonInfo {
        paths: if paths.is_empty() {
            std::ptr::null()
        } else {
            paths.as_ptr()
        },
        path_count: paths.len() as u32,
        internal: std::ptr::null_mut(),
        log: None,
        log_level: 0,
        other_sinks_off: false,
    }));
    // NGX writes its own files (logs) under this folder.
    let data = wide(&std::env::temp_dir().to_string_lossy());
    // A project identifier in GUID form, as NGX wants.
    const PROJECT_ID: &CStr = c"6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10";
    // SAFETY: the export, with terminated strings, the live device and an information block that outlives the call.
    let result = unsafe {
        init_project_id(
            PROJECT_ID.as_ptr().cast(),
            ENGINE_CUSTOM,
            c"1.0".as_ptr().cast(),
            data.as_ptr(),
            device,
            VERSION_API,
            info,
        )
    };
    if !succeeded(result) {
        return Err(format!(
            "NGX init refused ({}; core {core})",
            result_text(result)
        ));
    }
    let layout =
        probe(allocate, destroy).ok_or("NGX's parameter maps have neither known layout")?;
    let mut caps = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { capability_params(&mut caps) };
    if !succeeded(result) || caps.is_null() {
        return Err(format!(
            "NGX gave no capability parameters ({})",
            result_text(result)
        ));
    }
    let map = Map {
        params: caps,
        layout,
    };
    let capability = Capability {
        available: map.get_i32(c"SuperSampling.Available"),
        needs_updated_driver: map.get_i32(c"SuperSampling.NeedsUpdatedDriver"),
        init_result: map.get_i32(c"SuperSampling.FeatureInitResult"),
        rr_available: map.get_i32(c"SuperSamplingDenoising.Available"),
        rr_needs_updated_driver: map.get_i32(c"SuperSamplingDenoising.NeedsUpdatedDriver"),
        rr_init_result: map.get_i32(c"SuperSamplingDenoising.FeatureInitResult"),
    };
    // SAFETY: a map from `capability_params`, which the caller destroys.
    unsafe { destroy(caps) };
    if capability.needs_newer_driver() {
        return Err("DLSS needs a newer driver".into());
    }
    if !capability.available() {
        return Err(format!(
            "DLSS is not available (SuperSampling.Available {:?}, FeatureInitResult {}; model folders {})",
            capability.available,
            init_result_text(capability.init_result),
            shown(&models),
        ));
    }
    let ngx = Ngx {
        init,
        init_project_id,
        capability_params,
        allocate,
        destroy,
        create,
        evaluate,
        release,
        optimal_settings,
        shutdown,
        layout,
        capability,
        core,
        models,
    };
    let _ = NGX.set(ngx);
    NGX.get()
        .ok_or_else(|| "NGX was made but not kept".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_reconstruction_capability_needs_available_and_a_new_enough_driver() {
        let said = |rr_available, rr_needs_updated_driver| Capability {
            available: None,
            needs_updated_driver: None,
            init_result: None,
            rr_available,
            rr_needs_updated_driver,
            rr_init_result: None,
        };
        assert!(said(Some(1), Some(0)).rr_available());
        assert!(said(Some(1), None).rr_available());
        assert!(!said(Some(0), Some(0)).rr_available());
        assert!(!said(None, None).rr_available());
        // Available with too old a driver: said available, said too old (the [`Ngx`] takes both together).
        assert!(said(Some(1), Some(1)).rr_available() && said(Some(1), Some(1)).rr_needs_newer_driver());
    }

    #[test]
    fn a_folder_with_only_the_ray_reconstruction_library_is_a_model_folder() {
        let root = std::env::temp_dir().join(format!("hustler-ngx-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dlss, streamline) = (root.join("dlss"), root.join("streamline"));
        // Neither library anywhere: no folder counts.
        std::fs::create_dir_all(&dlss).unwrap();
        std::fs::create_dir_all(&streamline).unwrap();
        assert!(model_folders_from(None, Some(&root)).is_empty());
        assert!(!rr_dll_present_from(None, Some(&root)));
        // Streamline alone, holding only nvngx_dlssd.dll, still counts: after dlss.
        std::fs::write(streamline.join(RR_MODEL_LIBRARY), []).unwrap();
        assert_eq!(model_folders_from(None, Some(&root)), vec![streamline.clone()]);
        assert!(rr_dll_present_from(None, Some(&root)));
        // dlss first, holding only the Super Resolution library.
        std::fs::write(dlss.join(MODEL_LIBRARY), []).unwrap();
        assert_eq!(model_folders_from(None, Some(&root)), vec![dlss.clone(), streamline.clone()]);
        // The one that is named comes first, for a program somewhere else as well, and none comes twice.
        let elsewhere = root.join("native");
        assert_eq!(model_folders_from(Some(streamline.clone()), Some(&elsewhere)), vec![streamline.clone()]);
        assert!(rr_dll_present_from(Some(streamline.clone()), Some(&elsewhere)));
        assert_eq!(model_folders_from(Some(dlss.clone()), Some(&root)), vec![dlss, streamline]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
