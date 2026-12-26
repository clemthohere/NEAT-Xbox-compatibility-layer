//! The guide decode pass of DLSS Ray Reconstruction, ported from the old
//! renderer's `larp_gpu::rrdecode` (its HLSL verbatim in
//! `shaders/rr_decode.hlsl`, less the `[RootSignature]` attribute: the root
//! signature is built here as data, as [`super::sheet`] builds its own).
//!
//! The title's G-buffer holds its albedo as sRGB, its normal as 24-bit
//! octahedral bytes beside smoothness, and its specular albedo encoded;
//! Ray Reconstruction takes linear albedo, world normals in `[-1, 1]` with
//! roughness in their alpha and linear specular albedo integrated with the
//! environment BRDF, plus a specular hit distance. This pass decodes the
//! three slots the recorder noted ([`super::dlss::guides_for`]) into
//! RGBA16F textures of ours at the render size, on the `aside` list
//! ([`super::dlss::run`]), just before the Ray Reconstruction evaluation.
//!
//! The shader also carries what LarpSandwich Native's `shaders/guides.hlsl`
//! carries beyond that decode (from the old renderer's `rrhit`, `rr_layers`
//! and `rr_raw`, GPL-3.0-or-later): the hit-distance fill from the snapshot
//! the recorder notes at the title's TemporalResolve passes
//! ([`super::rrhit`]), the water and glass in front of the G-buffer surface
//! with their own rays' distances, the specular motion vectors from the
//! last frame's camera, and the picture itself sanitised (no non-finite, no
//! negative, nothing past 65000) for the evaluation's colour. Every extra
//! input is optional: where [`super::rrhit::find`] has none, its slot is a
//! null view and its flag bit clear, and the evaluation binds null there —
//! the old renderer's own no-hit path, which still evaluates. Theirs also
//! computes the reflected thing's own motion from the trace's hit words;
//! here as there those words are not bound, so that term is none.
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface as _;

use super::hlsl;
use super::paths::{Guides, Size};
use crate::d3d::err;

/// A side of the square of pixels a thread group decodes.
const GROUP: u32 = 8;
/// Descriptor heaps in turn: one per evaluation, none rewritten while a
/// frame in flight may still read it (the old renderer's heap ring).
const HEAPS: usize = 16;
/// Views in a heap: the fourteen inputs (the three guides, the hit snapshot, the depth, the motion
/// vectors, the water and glass layers with their rays, and the picture), then the six outputs, and a
/// seventh while the light is path traced.
const VIEWS: u32 = 21;
/// Sets of outputs kept, per render size: the current size and the one
/// before it (a size change drops the older; lists in flight hold their
/// own references to what they recorded).
const KEPT_SIZES: usize = 2;

/// The shader, verbatim from the old renderer's `rrdecode::SOURCE` (its
/// `[RootSignature]` line is the root signature built in [`make`]).
const SOURCE: &str = include_str!("../../shaders/rr_decode.hlsl");
/// Its entry point and target, as the old renderer compiles it.
const ENTRY: &str = "larp_rr_decode";
const TARGET: &str = "cs_5_1";

/// Hit-distance filter mode (`LARP_RR_HIT_FILTER=bilateral3|nearest|legacy`),
/// as the old renderer reads it; its flag bits reach the shader, which
/// filters the snapshot [`super::rrhit`] noted where there is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HitFilter {
    Bilateral3 = 0,
    Nearest = 1,
    Legacy = 2,
}

fn parse_hit_filter(raw: Option<&str>) -> HitFilter {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("nearest" | "point" | "vodka") => HitFilter::Nearest,
        Some("legacy" | "harmonic" | "harmonic5") => HitFilter::Legacy,
        _ => HitFilter::Bilateral3,
    }
}

static HIT_FILTER_MODE: AtomicU8 = AtomicU8::new(HitFilter::Bilateral3 as u8);
static HIT_FILTER_INIT: Once = Once::new();

fn hit_filter() -> HitFilter {
    HIT_FILTER_INIT.call_once(|| {
        let mode = parse_hit_filter(std::env::var("LARP_RR_HIT_FILTER").ok().as_deref());
        tracing::info!(mode = ?mode, "DLSS Ray Reconstruction: specular hit distance filter (LARP_RR_HIT_FILTER)");
        HIT_FILTER_MODE.store(mode as u8, Relaxed);
    });
    match HIT_FILTER_MODE.load(Relaxed) {
        1 => HitFilter::Nearest,
        2 => HitFilter::Legacy,
        _ => HitFilter::Bilateral3,
    }
}

/// The compiled pass: its root signature and pipeline state, made once on a
/// thread of its own (the old renderer's way), so a first dispatch is not
/// held by a compile. Until it is made the caller falls back to Super
/// Resolution; a failure to make stays absent.
struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

static MADE: OnceLock<Option<Pass>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

/// The pass as it is while the light is path traced ([`super::paths`]), for both sizes of its buffer: that
/// says how far away each pixel's own mirrored rays ended, what mirrors there and how the relief lies.
static OF_PATHS: [OnceLock<Option<Pass>>; 2] = [OnceLock::new(), OnceLock::new()];
/// Their entry points: what is compiled is kept by them.
const PATHS_ENTRIES: [&str; 2] = ["larp_rr_decode_paths", "larp_rr_decode_paths_large"];

/// Starts making the pass for path traced light.
pub(crate) fn prepare_paths(size: Size) {
    static BEGUN: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
    let n = size as usize;
    if BEGUN[n].swap(true, Relaxed) {
        return;
    }
    let make = move || {
        let _ = OF_PATHS[n].set(make(&paths_source(size), PATHS_ENTRIES[n], true));
    };
    if std::thread::Builder::new().name("pc-rr-decode".into()).spawn(make).is_err() {
        let _ = OF_PATHS[n].set(None);
    }
}

/// Whether it is there.
pub(crate) fn paths_ready(size: Size) -> bool {
    matches!(OF_PATHS[size as usize].get(), Some(Some(_)))
}

/// The same source with what the light's buffer needs: where things lie in it.
fn paths_source(size: Size) -> String {
    let at = size.areas();
    let numbers = [
        ("FACE_AT", at.face),
        ("GLOW_AT", at.mirrored),
        ("STUFF_AT", at.stuff),
        ("RAISE_LIGHT", at.light),
        ("RAISE_SUN", at.sun),
        ("RAISE_FROM", at.rise),
        ("SEA_AT", at.sea),
        ("SEA_PIXELS", size.pixels()),
        ("PANES_AT", at.glass),
        ("PANE_PIXELS", size.pixels()),
    ];
    let mut source = format!("#define PATHS 1\n#define {ENTRY} {}\n", PATHS_ENTRIES[size as usize]);
    numbers.iter().for_each(|(name, at)| source += &format!("#define {name} {at}u\n"));
    source + &SOURCE.replace("#include \"paths/raise.hlsli\"", include_str!("../../shaders/paths/raise.hlsli"))
}

fn pass() -> Option<&'static Pass> {
    if let Some(made) = MADE.get() {
        return made.as_ref();
    }
    if !STARTED.swap(true, Relaxed) {
        let spawned = std::thread::Builder::new().name("pc-rr-decode".into()).spawn(|| {
            let _ = MADE.set(make(SOURCE, ENTRY, false));
        });
        if spawned.is_err() {
            let _ = MADE.set(None);
        }
    }
    None
}

/// Starts making the pass (Ray Reconstruction was asked for at a dispatch).
pub(crate) fn prepare() {
    let _ = pass();
}

/// Whether the pass is made.
pub(crate) fn ready() -> bool {
    pass().is_some()
}

/// Whether making the pass failed for good (said where it was tried).
pub(crate) fn failed() -> bool {
    MADE.get().is_some_and(Option::is_none)
}

/// Why a decode could not be recorded: permanent (the pass could not be
/// made) latches Ray Reconstruction off in [`super::dlss`]; transient (not
/// made yet, or no texture could be made) falls back this dispatch only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordError {
    Transient(&'static str),
    Permanent(&'static str),
}

impl RecordError {
    pub(crate) fn permanent(&self) -> bool {
        matches!(self, RecordError::Permanent(_))
    }
    pub(crate) fn why(&self) -> &'static str {
        match self {
            RecordError::Transient(w) | RecordError::Permanent(w) => w,
        }
    }
}

/// The root signature ([`ROOT`] in the old renderer, widened as
/// LarpSandwich Native's `guides.hlsl` widens it): forty root constants
/// at `b0`, one table of SRV `t0..t13` and UAV `u0..u5`. `paths`: `u6` too, and at `u7` the buffer of the
/// path traced light by its address.
fn root_signature(device: &ID3D12Device, paths: bool) -> Result<ID3D12RootSignature, String> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 14,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        },
        D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: if paths { 7 } else { 6 },
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        },
    ];
    let parameters = [
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 40 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 { NumDescriptorRanges: 2, pDescriptorRanges: ranges.as_ptr() },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 { ShaderRegister: 7, RegisterSpace: 0, Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let parameters = &parameters[..if paths { 3 } else { 2 }];
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: parameters.len() as u32,
                pParameters: parameters.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                ..Default::default()
            },
        },
    };
    // SAFETY: descriptions that live for the calls, programs of ours.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("the guide decode root signature"))?;
        let blob = blob.ok_or("the guide decode root signature: no blob")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(err("the guide decode root signature"))
    }
}

fn make(source: &str, entry: &'static str, paths: bool) -> Option<Pass> {
    let device = super::card::get()?.device.clone();
    let code = match hlsl::compile(source, entry, TARGET) {
        Ok(code) => code,
        Err(why) => {
            tracing::warn!(why, "DLSS Ray Reconstruction: the guide decode shader did not compile");
            return None;
        }
    };
    let made = (|| -> Result<Pass, String> {
        let root = root_signature(&device, paths)?;
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: the signature and code live for the call.
        let pso = unsafe { device.CreateComputePipelineState(&desc) }.map_err(err("the guide decode program"))?;
        // SAFETY: the pipeline took its own reference; ours is given back.
        unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
        Ok(Pass { root, pso })
    })();
    match made {
        Ok(pass) => {
            tracing::info!(entry, "DLSS Ray Reconstruction: the guide decode pass is made");
            Some(pass)
        }
        Err(why) => {
            tracing::warn!(why, "DLSS Ray Reconstruction: the guide decode pass was not made");
            None
        }
    }
}

/// Our outputs at a size: albedo, normals with roughness, specular albedo
/// (RGBA16F), the specular hit distance (R16F), the specular motion vectors
/// (RG16F) and the sanitised picture (RGBA16F), at home in COMMON between
/// lists, as every texture of the aside list is between its turns.
pub(crate) struct Outputs {
    pub(crate) albedo: ID3D12Resource,
    pub(crate) normal_roughness: ID3D12Resource,
    pub(crate) specular: ID3D12Resource,
    pub(crate) hit_distance: ID3D12Resource,
    pub(crate) specular_mv: ID3D12Resource,
    pub(crate) colour: ID3D12Resource,
    /// While the light is path traced: how quickly the denoiser is to follow it (R8).
    pub(crate) quick: Option<ID3D12Resource>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Outputs {}
// SAFETY: as above.
unsafe impl Sync for Outputs {}

static OUTPUTS: Mutex<Vec<([u32; 2], Arc<Outputs>)>> = Mutex::new(Vec::new());

fn output(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Result<ID3D12Resource, RecordError> {
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let device10 = device.cast::<ID3D12Device10>().map_err(|_| RecordError::Transient("the device is no ID3D12Device10"))?;
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation into our own out value; COMMON at home, as
    // the caller's turns expect.
    let result = unsafe {
        device10.CreateCommittedResource3(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_BARRIER_LAYOUT_COMMON,
            None,
            None,
            None,
            &mut made,
        )
    };
    result.map_err(|_| RecordError::Transient("no texture for the decoded guides"))?;
    made.ok_or(RecordError::Transient("no texture for the decoded guides"))
}

/// The outputs for a scene of `size`, made if they are not kept yet (`paths`: with those of path traced light). The
/// caller puts them in unordered access around [`record`] and in shader
/// resource for the evaluation ([`super::dlss`]'s turns).
pub(crate) fn outputs_for(device: &ID3D12Device, size: [u32; 2], paths: bool) -> Result<Arc<Outputs>, RecordError> {
    let serves = |(s, outs): &&([u32; 2], Arc<Outputs>)| *s == size && outs.quick.is_some() == paths;
    {
        let kept = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, outs)) = kept.iter().find(serves) {
            return Ok(outs.clone());
        }
    }
    let outs = Arc::new(Outputs {
        albedo: output(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
        normal_roughness: output(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
        specular: output(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
        hit_distance: output(device, size, DXGI_FORMAT_R16_FLOAT)?,
        specular_mv: output(device, size, DXGI_FORMAT_R16G16_FLOAT)?,
        colour: output(device, size, DXGI_FORMAT_R16G16B16A16_FLOAT)?,
        quick: if paths { Some(output(device, size, DXGI_FORMAT_R8_UNORM)?) } else { None },
    });
    let mut kept = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, already)) = kept.iter().find(serves) {
        return Ok(already.clone());
    }
    kept.insert(0, (size, outs.clone()));
    kept.truncate(KEPT_SIZES);
    tracing::info!(size = format_args!("{}x{}", size[0], size[1]), "DLSS Ray Reconstruction: decoded guide textures made");
    Ok(outs)
}

/// Descriptor heaps in turn, made lazily (see [`HEAPS`]).
static HEAP_LIST: Mutex<Vec<ID3D12DescriptorHeap>> = Mutex::new(Vec::new());
static NEXT_HEAP: AtomicUsize = AtomicUsize::new(0);

fn heap_for(device: &ID3D12Device) -> Result<ID3D12DescriptorHeap, RecordError> {
    let mut heaps = HEAP_LIST.lock().unwrap_or_else(PoisonError::into_inner);
    while heaps.len() < HEAPS {
        // SAFETY: a plain creation.
        let made = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        };
        heaps.push(made.map_err(|_| RecordError::Transient("no descriptor heap for the guide decode"))?);
    }
    Ok(heaps[NEXT_HEAP.fetch_add(1, Relaxed) % HEAPS].clone())
}

/// A G-buffer target's format as the pass views it: its bytes as they are,
/// or decoded from sRGB where the albedo was bound so (the old renderer's
/// `view_format`, on the PC formats of [`super::textures::Tex`]).
pub(crate) fn view_format(format: u32, srgb: bool, casts: &[u32]) -> u32 {
    let want = if srgb { 29 } else { 28 }; // RGBA8_UNORM_SRGB / RGBA8_UNORM
    if format == want || casts.contains(&want) { want } else { format }
}

/// The rotation of the row-vector world-to-view matrix is orthonormal; its
/// columns are the camera's right, up and forward vectors in world space
/// (the old renderer's `camera_constants`).
fn camera_constants([to_view, to_clip]: &[[[f32; 4]; 4]; 2]) -> [u32; 12] {
    [
        to_view[0][0], to_view[1][0], to_view[2][0], to_clip[0][0],
        to_view[0][1], to_view[1][1], to_view[2][1], to_clip[1][1],
        to_view[0][2], to_view[1][2], to_view[2][2], 0.0,
    ]
    .map(f32::to_bits)
}

/// One guide input as the pass views it: its resource and the format to
/// view it in.
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub resource: &'a ID3D12Resource,
    pub format: u32,
}

/// What [`super::rrhit::find`] left of this frame's reflections, as the
/// pass views it: the hit snapshot (or mirror depth) with its size, the
/// motion vectors, the water and the glass with their rays, and the
/// water's roughness bias. Anything absent is a null view there.
#[derive(Clone, Copy)]
pub(crate) struct Extra<'a> {
    pub hit: Option<Input<'a>>,
    pub hit_size: [u32; 2],
    pub mirror: bool,
    pub vectors: Option<Input<'a>>,
    pub water: Option<(Input<'a>, Input<'a>, Input<'a>)>,
    pub water_rays: Option<Input<'a>>,
    pub glass: Option<(Input<'a>, Input<'a>)>,
    pub glass_rays: Option<Input<'a>>,
    pub bias: f32,
}

/// Records the decode dispatch on `list`: the three guides bound, `depth`
/// (where the shader reads it as a float) bound or a null view, and what
/// [`extra`] has of the reflections (see the module's), with `colour` the
/// picture to sanitise and `spec_mv` the specular motion vectors' words
/// ([`super::rrhit::spec_mv_words`]). `paths`: the light is path traced, and `outputs` are of that kind. The caller has the inputs in shader
/// resource and the outputs in unordered access, and puts the outputs in
/// shader resource after ([`super::dlss::run`]'s turns); this leaves the
/// list's heaps, root signature and pipeline changed, as the caller resets
/// them for what follows.
#[allow(clippy::too_many_arguments, reason = "one dispatch's inputs")]
pub(crate) fn record(
    list: &ID3D12GraphicsCommandList7,
    device: &ID3D12Device,
    inputs: [Input<'_>; 3],
    outputs: &Outputs,
    depth: Option<(&ID3D12Resource, u32)>,
    extra: Extra<'_>,
    colour: Input<'_>,
    spec_mv: Option<[f32; 16]>,
    planes: [f32; 2],
    depth_inverted: bool,
    camera: &[[[f32; 4]; 4]; 2],
    paths: Option<&Guides>,
) -> Result<(), RecordError> {
    let paths = paths.and_then(|p| Some((p, OF_PATHS[p.world.size as usize].get()?.as_ref()?, outputs.quick.as_ref()?)));
    let pass = paths.as_ref().map(|p| p.1).or_else(pass).ok_or_else(|| {
        if failed() {
            RecordError::Permanent("the guide decode pass failed to compile")
        } else {
            RecordError::Transient("the guide decode pass is not made (yet)")
        }
    })?;
    let size = {
        // SAFETY: a live output's description.
        let desc = unsafe { outputs.albedo.GetDesc() };
        [desc.Width as u32, desc.Height]
    };
    let heap = heap_for(device)?;
    let hit_bound = extra.hit.is_some();
    let flags = (u32::from(hit_bound))
        | (u32::from(depth_inverted) << 1)
        | (u32::from(depth.is_some()) << 2)
        | ((hit_filter() as u32) << 3)
        | (u32::from(spec_mv.is_some()) << 5)
        | (u32::from(extra.mirror && hit_bound) << 6);
    // (A layer is given whole or not at all, and only against a depth: as [`super::rrhit::find`] left it.)
    let layers = if depth.is_some() {
        (u32::from(extra.water.is_some()))
            | (u32::from(extra.water.is_some() && extra.water_rays.is_some()) << 1)
            | (u32::from(extra.glass.is_some()) << 2)
            | (u32::from(extra.glass.is_some() && extra.glass_rays.is_some()) << 3)
    } else {
        0
    };
    let hit_size = if hit_bound { extra.hit_size } else { [0; 2] };
    let mut words = [0u32; 40];
    words[..7].copy_from_slice(&[size[0], size[1], flags, planes[0].to_bits(), planes[1].to_bits(), hit_size[0], hit_size[1]]);
    words[8..20].copy_from_slice(&camera_constants(camera));
    if let Some(spec_mv) = spec_mv {
        words[20..36].copy_from_slice(&spec_mv.map(f32::to_bits));
    }
    (words[36], words[37]) = (layers, extra.bias.to_bits());
    if let Some((guides, ..)) = &paths {
        let part = |v: f32| (v * 255.0).round() as u32 & 255;
        words[7] = u32::from(super::paths::DROWNS) | part(guides.relief) << 8 | part(guides.quick) << 16;
    }
    let srv = |format: u32| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT(format as i32),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    // (What is not there reads as nought, in a format of the kind the program declares.)
    const NONE: [u32; 14] = [28, 28, 28, 10, 41, 34, 28, 41, 34, 42, 17, 34, 42, 10];
    let depth_input = depth.map(|(resource, format)| Input { resource, format });
    let slots: [Option<Input<'_>>; 14] = [
        Some(inputs[0]),
        Some(inputs[1]),
        Some(inputs[2]),
        extra.hit,
        depth_input,
        extra.vectors,
        extra.water.map(|w| w.0),
        extra.water.map(|w| w.1),
        extra.water.map(|w| w.2),
        extra.water_rays,
        extra.glass.map(|g| g.0),
        extra.glass.map(|g| g.1),
        extra.glass_rays,
        Some(colour),
    ];
    // SAFETY: an open list of ours; views of live textures in a heap no
    // frame in flight reads (taken in turn); the inputs are in shader
    // resource and the outputs in unordered access by the caller's turns.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + i * step };
        for (i, slot) in slots.iter().enumerate() {
            match slot {
                Some(input) => device.CreateShaderResourceView(Some(input.resource), Some(&srv(input.format)), at(i)),
                None => device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&srv(NONE[i])), at(i)),
            }
        }
        let quick = paths.as_ref().map(|p| (p.2, DXGI_FORMAT_R8_UNORM));
        let outs = [
            (&outputs.albedo, DXGI_FORMAT_R16G16B16A16_FLOAT),
            (&outputs.normal_roughness, DXGI_FORMAT_R16G16B16A16_FLOAT),
            (&outputs.specular, DXGI_FORMAT_R16G16B16A16_FLOAT),
            (&outputs.hit_distance, DXGI_FORMAT_R16_FLOAT),
            (&outputs.specular_mv, DXGI_FORMAT_R16G16_FLOAT),
            (&outputs.colour, DXGI_FORMAT_R16G16B16A16_FLOAT),
        ];
        for (i, (out, format)) in outs.iter().chain(&quick).enumerate() {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: *format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
                },
            };
            device.CreateUnorderedAccessView(Some(*out), None::<&ID3D12Resource>, Some(&desc), at(14 + i));
        }
        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        if let Some((guides, ..)) = &paths {
            list.SetComputeRootUnorderedAccessView(2, guides.world.va);
        }
        list.Dispatch(size[0].div_ceil(GROUP), size[1].div_ceil(GROUP), 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_camera_constants_use_world_axes_and_clip_scale() {
        let to_view = [
            [0.0, 0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [12.0, 34.0, 56.0, 1.0],
        ];
        let mut to_clip = [[0.0; 4]; 4];
        to_clip[0][0] = 1.25;
        to_clip[1][1] = 2.5;
        assert_eq!(
            camera_constants(&[to_view, to_clip]).map(f32::from_bits),
            [0.0, -1.0, 0.0, 1.25, 0.0, 0.0, 1.0, 2.5, 1.0, 0.0, 0.0, 0.0],
        );
    }

    #[test]
    fn a_guide_format_is_viewed_as_it_was_bound() {
        // sRGB albedo is decoded from sRGB; plain formats pass through; a
        // format the texture cannot show is not asked for.
        assert_eq!(view_format(29, true, &[28]), 29);
        assert_eq!(view_format(28, true, &[29]), 29);
        assert_eq!(view_format(28, true, &[]), 28);
        assert_eq!(view_format(28, false, &[29]), 28);
        assert_eq!(view_format(10, false, &[]), 10);
    }

    #[test]
    fn the_hit_filter_words_are_the_old_renderers() {
        assert_eq!(parse_hit_filter(None), HitFilter::Bilateral3);
        assert_eq!(parse_hit_filter(Some(" Nearest ")), HitFilter::Nearest);
        assert_eq!(parse_hit_filter(Some("legacy")), HitFilter::Legacy);
        assert_eq!(parse_hit_filter(Some("nonsense")), HitFilter::Bilateral3);
    }

    #[test]
    fn the_decode_shader_compiles_when_the_platform_compiler_is_there() {
        #[cfg(windows)]
        {
            let of_paths = [Size::Usual, Size::Large].map(|s| (paths_source(s), PATHS_ENTRIES[s as usize]));
            for (source, entry) in [(SOURCE, ENTRY)].into_iter().chain(of_paths.iter().map(|(s, e)| (&**s, *e))) {
                if let Err(why) = hlsl::compile(source, entry, TARGET) {
                    assert!(why.contains("d3dcompiler_47"), "{entry} failed for another reason: {why}");
                }
            }
        }
    }
}
