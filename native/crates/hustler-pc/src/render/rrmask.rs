//! The mask combiner of DLSS Ray Reconstruction, ported from the old
//! renderer's `larp_gpu::dlss::mask_combine` (its HLSL verbatim in
//! `shaders/rr_mask.hlsl`, less the `[RootSignature]` attribute: the root
//! signature is built here as data, as in [`super::rrdecode`]).
//!
//! The title's dispatch describes a reactive mask and a transparency-and-
//! composition mask (descriptions at `0xD8` and `0x108`,
//! [`super::dlss::dispatch`]); Ray Reconstruction takes their continuous
//! combination `max(max(reactive, transparency), firefly)` (the old
//! renderer's default `bias` mode, into `R8_UNORM` for
//! `DLSS.Input.Bias.Current.Color.Mask`), where the firefly term protects
//! isolated HDR spikes in the colour under the same spatial-contrast guard
//! as the old pass. The pass runs on the `aside` list just before the
//! evaluation ([`super::dlss::run`]), exactly as the guide decode does.
//!
//! Not ported from the old pass: its responsivity mode (`R16_FLOAT`,
//! `DLSSD.ResponsivityMask` — the old default is bias, which is what is
//! bound here, and LarpSandwich Native binds null there too) and its fused
//! colour sanitisation (`WRITE_COLOR`): the guide decode sanitises the
//! colour instead ([`super::rrdecode`]), as LarpSandwich Native's does, and
//! the evaluation gets that. With neither mask
//! input present no pass runs and the bias parameter is null, as in the
//! old renderer's `off` mode; a mask pass that cannot be made likewise
//! leaves the parameter null rather than Ray Reconstruction itself.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface as _;

use super::hlsl;
use super::rrdecode::RecordError;
use crate::d3d::err;

/// A side of the square of pixels a thread group combines.
const GROUP: u32 = 8;
/// Descriptor heaps in turn, as in [`super::rrdecode`].
const HEAPS: usize = 16;
/// Views in a heap: reactive, transparency and colour, then mask and colour out.
const VIEWS: u32 = 5;
/// Sizes of mask output kept: the current and the one before it.
const KEPT_SIZES: usize = 2;

// The shader's flag words (bits of its `flags` constant), as the old pass defines them.
const TRANSPARENCY_ALPHA: u32 = 1 << 0;
const NO_REACTIVE: u32 = 1 << 1;
const NO_TRANSPARENCY: u32 = 1 << 2;
const CONTINUOUS_RR: u32 = 1 << 3;
const USE_COLOR_FIREFLY: u32 = 1 << 4;
const WRITE_MASK: u32 = 1 << 5;

/// The shader, verbatim from the old renderer's `mask_combine::SOURCE`
/// (its `[RootSignature]` line is the root signature built in [`make`]).
const SOURCE: &str = include_str!("../../shaders/rr_mask.hlsl");
const ENTRY: &str = "larp_dlss_mask_combine";
const TARGET: &str = "cs_5_1";

/// The compiled pass, made on a thread of its own as in [`super::rrdecode`].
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

fn pass() -> Option<&'static Pass> {
    if let Some(made) = MADE.get() {
        return made.as_ref();
    }
    if !STARTED.swap(true, Relaxed) {
        let spawned = std::thread::Builder::new().name("pc-rr-mask".into()).spawn(|| {
            let _ = MADE.set(make());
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

/// Whether making the pass failed for good.
pub(crate) fn failed() -> bool {
    MADE.get().is_some_and(Option::is_none)
}

/// The root signature: nine root constants at `b0`, one table of SRV
/// `t0..t2` and UAV `u0..u1`.
fn root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature, String> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 3,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            Flags: D3D12_DESCRIPTOR_RANGE_FLAG_NONE,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        },
        D3D12_DESCRIPTOR_RANGE1 {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 2,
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
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 9 },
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
    ];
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
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).map_err(err("the mask combine root signature"))?;
        let blob = blob.ok_or("the mask combine root signature: no blob")?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(err("the mask combine root signature"))
    }
}

fn make() -> Option<Pass> {
    let device = super::card::get()?.device.clone();
    let code = match hlsl::compile(SOURCE, ENTRY, TARGET) {
        Ok(code) => code,
        Err(why) => {
            tracing::warn!(why, "DLSS Ray Reconstruction: the mask combiner shader did not compile");
            return None;
        }
    };
    let made = (|| -> Result<Pass, String> {
        let root = root_signature(&device)?;
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        // SAFETY: the signature and code live for the call.
        let pso = unsafe { device.CreateComputePipelineState(&desc) }.map_err(err("the mask combiner program"))?;
        // SAFETY: the pipeline took its own reference; ours is given back.
        unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
        Ok(Pass { root, pso })
    })();
    match made {
        Ok(pass) => {
            tracing::info!("DLSS Ray Reconstruction: the mask combiner pass is made");
            Some(pass)
        }
        Err(why) => {
            tracing::warn!(why, "DLSS Ray Reconstruction: the mask combiner pass was not made");
            None
        }
    }
}

/// A mask or colour texture's format as this pass views it, and whether it
/// has an alpha channel (the old pass's `srv_format_and_alpha`, on DXGI
/// numbers): typeless and sRGB become the plain typed view.
pub(crate) fn srv_format_and_alpha(format: u32) -> Option<(u32, bool)> {
    let f = |x: DXGI_FORMAT| x.0 as u32;
    Some(match DXGI_FORMAT(format as i32) {
        DXGI_FORMAT_R8_TYPELESS | DXGI_FORMAT_R8_UNORM => (f(DXGI_FORMAT_R8_UNORM), false),
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_FLOAT => (f(DXGI_FORMAT_R16_FLOAT), false),
        DXGI_FORMAT_R16_UNORM => (f(DXGI_FORMAT_R16_UNORM), false),
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => (f(DXGI_FORMAT_R32_FLOAT), false),
        DXGI_FORMAT_R8G8_TYPELESS | DXGI_FORMAT_R8G8_UNORM => (f(DXGI_FORMAT_R8G8_UNORM), false),
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => (f(DXGI_FORMAT_R16G16_FLOAT), false),
        DXGI_FORMAT_R16G16_UNORM => (f(DXGI_FORMAT_R16G16_UNORM), false),
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => (f(DXGI_FORMAT_R32G32_FLOAT), false),
        DXGI_FORMAT_R11G11B10_FLOAT => (f(DXGI_FORMAT_R11G11B10_FLOAT), false),
        DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
            (f(DXGI_FORMAT_R8G8B8A8_UNORM), true)
        }
        DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
            (f(DXGI_FORMAT_B8G8R8A8_UNORM), true)
        }
        DXGI_FORMAT_R10G10B10A2_TYPELESS | DXGI_FORMAT_R10G10B10A2_UNORM => (f(DXGI_FORMAT_R10G10B10A2_UNORM), true),
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => (f(DXGI_FORMAT_R16G16B16A16_FLOAT), true),
        DXGI_FORMAT_R16G16B16A16_UNORM => (f(DXGI_FORMAT_R16G16B16A16_UNORM), true),
        DXGI_FORMAT_R32G32B32A32_TYPELESS | DXGI_FORMAT_R32G32B32A32_FLOAT => (f(DXGI_FORMAT_R32G32B32A32_FLOAT), true),
        _ => return None,
    })
}

/// The combined bias mask's texture at a size (`R8_UNORM`), at home in
/// COMMON between lists.
pub(crate) struct MaskOut {
    pub(crate) resource: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for MaskOut {}
// SAFETY: as above.
unsafe impl Sync for MaskOut {}

static OUTPUTS: Mutex<Vec<([u32; 2], Arc<MaskOut>)>> = Mutex::new(Vec::new());

/// The mask output for a scene of `size`, made if not kept yet. The caller
/// puts it in unordered access around [`record`] and in shader resource
/// for the evaluation.
pub(crate) fn output_for(device: &ID3D12Device, size: [u32; 2]) -> Result<Arc<MaskOut>, RecordError> {
    {
        let kept = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, outs)) = kept.iter().find(|(s, _)| *s == size) {
            return Ok(outs.clone());
        }
    }
    let device10 = device.cast::<ID3D12Device10>().map_err(|_| RecordError::Transient("the device is no ID3D12Device10"))?;
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation into our own out value; COMMON at home.
    unsafe {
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
    }
    .map_err(|_| RecordError::Transient("no texture for the combined mask"))?;
    let outs = Arc::new(MaskOut { resource: made.ok_or(RecordError::Transient("no texture for the combined mask"))? });
    let mut kept = OUTPUTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, already)) = kept.iter().find(|(s, _)| *s == size) {
        return Ok(already.clone());
    }
    kept.insert(0, (size, outs.clone()));
    kept.truncate(KEPT_SIZES);
    Ok(outs)
}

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
        heaps.push(made.map_err(|_| RecordError::Transient("no descriptor heap for the mask combiner"))?);
    }
    Ok(heaps[NEXT_HEAP.fetch_add(1, Relaxed) % HEAPS].clone())
}

/// One mask or colour input as the pass views it: its resource and the
/// format its texture has.
pub(crate) struct Input<'a> {
    pub resource: &'a ID3D12Resource,
    pub format: u32,
}

/// Records the combine dispatch on `list` into `mask_out`: the continuous
/// RR bias mask. At least one of `reactive`, `transparency` and `color`
/// must be there (an absent slot is filled with another present one and
/// zeroed by its flag, as the old pass does). The caller has the inputs in
/// shader resource and `mask_out` in unordered access, and puts the mask
/// in shader resource after; this leaves the list's heaps, root signature
/// and pipeline changed.
pub(crate) fn record(
    list: &ID3D12GraphicsCommandList7,
    device: &ID3D12Device,
    reactive: Option<Input<'_>>,
    transparency: Option<Input<'_>>,
    color: Option<Input<'_>>,
    mask_out: &ID3D12Resource,
    render: [u32; 2],
) -> Result<(), RecordError> {
    let pass = pass().ok_or_else(|| {
        if failed() {
            RecordError::Permanent("the mask combiner pass failed to compile")
        } else {
            RecordError::Transient("the mask combiner pass is not made (yet)")
        }
    })?;
    if render[0] == 0 || render[1] == 0 {
        return Err(RecordError::Transient("the render size is empty"));
    }
    let present = reactive.as_ref().or(transparency.as_ref()).or(color.as_ref());
    let Some(present) = present else {
        return Err(RecordError::Transient("no mask or colour input"));
    };
    let (r_in, t_in, c_in) = (
        reactive.as_ref().unwrap_or(present),
        transparency.as_ref().unwrap_or(present),
        color.as_ref().unwrap_or(present),
    );
    // SAFETY: live textures' descriptions.
    let (r_desc, t_desc, c_desc) = unsafe { (r_in.resource.GetDesc(), t_in.resource.GetDesc(), c_in.resource.GetDesc()) };
    let valid = |desc: &D3D12_RESOURCE_DESC, format: u32| -> Option<(u32, bool, [u32; 2])> {
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || desc.DepthOrArraySize == 0
            || desc.SampleDesc.Count != 1
            || (desc.Flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) != D3D12_RESOURCE_FLAG_NONE
            || desc.Width == 0
            || desc.Width > u64::from(u32::MAX)
            || desc.Height == 0
        {
            return None;
        }
        let (fmt, alpha) = srv_format_and_alpha(format)?;
        Some((fmt, alpha, [desc.Width as u32, desc.Height]))
    };
    let transient = RecordError::Transient("a mask input cannot be viewed by the combiner");
    let (r_fmt, _, r_size) = valid(&r_desc, r_in.format).ok_or(transient)?;
    let (t_fmt, t_alpha, t_size) = valid(&t_desc, t_in.format).ok_or(transient)?;
    let (c_fmt, _, c_size) = valid(&c_desc, c_in.format).ok_or(transient)?;
    let mut flags = CONTINUOUS_RR | WRITE_MASK;
    if t_alpha {
        flags |= TRANSPARENCY_ALPHA;
    }
    if reactive.is_none() {
        flags |= NO_REACTIVE;
    }
    if transparency.is_none() {
        flags |= NO_TRANSPARENCY;
    }
    if color.is_some() {
        flags |= USE_COLOR_FIREFLY;
    }
    let words: [u32; 9] = [
        render[0],
        render[1],
        r_size[0] - 1,
        r_size[1] - 1,
        t_size[0] - 1,
        t_size[1] - 1,
        c_size[0] - 1,
        c_size[1] - 1,
        flags,
    ];
    let heap = heap_for(device)?;
    let srv = |format: u32| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT(format as i32),
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
        },
    };
    // SAFETY: an open list of ours; views of live textures in a heap no
    // frame in flight reads (taken in turn); the inputs are in shader
    // resource and the mask in unordered access by the caller's turns.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + i * step };
        device.CreateShaderResourceView(Some(r_in.resource), Some(&srv(r_fmt)), at(0));
        device.CreateShaderResourceView(Some(t_in.resource), Some(&srv(t_fmt)), at(1));
        device.CreateShaderResourceView(Some(c_in.resource), Some(&srv(c_fmt)), at(2));
        let uav = |format: DXGI_FORMAT| D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 },
            },
        };
        device.CreateUnorderedAccessView(Some(mask_out), None::<&ID3D12Resource>, Some(&uav(DXGI_FORMAT_R8_UNORM)), at(3));
        device.CreateUnorderedAccessView(None::<&ID3D12Resource>, None::<&ID3D12Resource>, Some(&uav(DXGI_FORMAT_R16G16B16A16_FLOAT)), at(4));
        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pso);
        list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        list.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
        list.Dispatch(render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_formats_map_to_typed_views_and_alpha() {
        let f = |x: DXGI_FORMAT| x.0 as u32;
        assert_eq!(srv_format_and_alpha(f(DXGI_FORMAT_R8_TYPELESS)), Some((f(DXGI_FORMAT_R8_UNORM), false)));
        assert_eq!(srv_format_and_alpha(f(DXGI_FORMAT_R8G8B8A8_UNORM_SRGB)), Some((f(DXGI_FORMAT_R8G8B8A8_UNORM), true)));
        assert_eq!(srv_format_and_alpha(f(DXGI_FORMAT_R16G16B16A16_FLOAT)), Some((f(DXGI_FORMAT_R16G16B16A16_FLOAT), true)));
        assert_eq!(srv_format_and_alpha(f(DXGI_FORMAT_R11G11B10_FLOAT)), Some((f(DXGI_FORMAT_R11G11B10_FLOAT), false)));
        // (A depth format has no view here.)
        assert_eq!(srv_format_and_alpha(f(DXGI_FORMAT_D32_FLOAT)), None);
    }

    #[test]
    fn the_mask_shader_compiles_when_the_platform_compiler_is_there() {
        #[cfg(windows)]
        {
            if let Err(why) = hlsl::compile(SOURCE, ENTRY, TARGET) {
                assert!(why.contains("d3dcompiler_47"), "a compile failed for another reason: {why}");
            }
        }
    }
}
