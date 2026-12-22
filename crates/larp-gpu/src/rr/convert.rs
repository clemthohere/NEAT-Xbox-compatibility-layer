//! Compute pass that converts the title's G-buffer targets into the linear guides
//! expected by DLSS Ray Reconstruction (`NVSDK_NGX_Feature_SuperSamplingDenoising`):
//! - Diffuse albedo (`RGBA16F`, linearized via sRGB SRV when the backing is typeless)
//! - Specular albedo (`RGBA16F`, integrated with `EnvBRDFApprox2` from F0 and N·V)
//! - Normals + packed roughness (`RGBA16F`, `oct24` decoded + normalized, `1 - gloss`)
//! - Optional hit distance (`R16F`, resampled from half-res reflection hit distance)
//! - The colour itself (`RGBA16F`) without NaN, infinities and negative light, which would
//!   stay in the denoiser's history (`LARP_RR_CLEAN_COLOR`)
//!
//! The clean colour and the look at a bright pixel's neighbours for the reactive mask are
//! adapted from larp-more-better v0.8.1 (`dlss/mask_combine.rs`, GPL-3.0-or-later).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use smallvec::SmallVec;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{Map, Normals, Roughness, Specular};
use crate::barriers::{Texture, record_textures, srv_to_uav_around};
use crate::host::HostList;

pub(super) const NOV: f32 = 0.5;
pub(super) const UNWRITTEN: f32 = 0.5;
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const HIT_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16_FLOAT;
const REACTIVE_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8_UNORM;
const GROUP: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Kinds {
    pub oct24: bool,
    pub rough_channel: u32,
    pub gloss: bool,
    pub specular: u32,
}

impl Kinds {
    pub(super) fn of(map: &Map) -> Kinds {
        Kinds {
            oct24: map.normals_kind == Normals::Oct24,
            rough_channel: if map.roughness == Roughness::Packed { 3 } else { 0 },
            gloss: matches!(map.roughness, Roughness::Gloss(_)),
            specular: match map.specular_kind {
                Specular::Albedo => 0,
                Specular::F0 => 1,
                Specular::F0Squared => 2,
            },
        }
    }

    fn defines(&self) -> String {
        format!(
            "#define OCT24 {}\n#define ROUGH_CHANNEL {}\n#define GLOSS {}\n#define SPECULAR {}\n#define UNWRITTEN {:?}\n",
            u32::from(self.oct24),
            self.rough_channel,
            u32::from(self.gloss),
            self.specular,
            UNWRITTEN
        )
    }
}

// The root signature is made in code ([`root_signature`]), not embedded with
// `[RootSignature(...)]`: Wine's `vkd3d-shader` compiler drops that
// attribute, and `CreateRootSignature` on its blob fails.
const SOURCE: &str = r#"
cbuffer Constants : register(b0) {
    uint width;
    uint height;
    float nov;
    uint camera;
    float3 right;
    float scale_x;
    float3 up;
    float scale_y;
    float3 back;
    uint flags;
};
Texture2D<float4> albedo_in : register(t0);
Texture2D<float4> normals_in : register(t1);
Texture2D<float4> rough_in : register(t2);
Texture2D<float4> specular_in : register(t3);
Texture2D<float> hit_in : register(t4);
Texture2D<float4> color_in : register(t5);
Texture2D<float> reactive_in : register(t6);
Texture2D<float> transparency_in : register(t7);
RWTexture2D<float4> albedo_out : register(u0);
RWTexture2D<float4> specular_out : register(u1);
RWTexture2D<float4> normals_out : register(u2);
RWTexture2D<float> hit_out : register(u3);
RWTexture2D<unorm float> reactive_out : register(u4);
RWTexture2D<float4> color_out : register(u5);

float3 clean(float3 c) {
    return isfinite(c) ? clamp(c, 0.0, 65000.0) : 0.0;
}

float luminance(float3 c) {
    return dot(c, float3(0.2126, 0.7152, 0.0722));
}

// 1 where a pixel is four times as bright as the eight around it or more, 0 up to two and
// a half times.
float stands_out(int2 at, float luma) {
    int2 end = int2(width, height);
    float sum = 0.0;
    float count = 0.0;
    [unroll] for (int y = -1; y <= 1; ++y) {
        [unroll] for (int x = -1; x <= 1; ++x) {
            int2 near = at + int2(x, y);
            if (any(int2(x, y) != 0) && all(near >= 0) && all(near < end)) {
                sum += luminance(clean(color_in[near].rgb));
                count += 1.0;
            }
        }
    }
    float around = max(sum / max(count, 1.0), 0.25);
    return saturate((luma / around - 2.5) / 1.5);
}

float3 oct24(float3 gba) {
    uint3 b = (uint3)round(saturate(gba) * 255.0);
    uint p = b.x | (b.y << 8) | (b.z << 16);
    float2 e = float2((float)(p & 0xfff), (float)((p >> 12) & 0xfff)) / 2047.5 - 1.0;
    float3 n = float3(e, 1.0 - abs(e.x) - abs(e.y));
    float t = saturate(-n.z);
    n.x -= n.x >= 0.0 ? t : -t;
    n.y -= n.y >= 0.0 ? t : -t;
    return n;
}

float3 EnvBRDFApprox2(float3 SpecularColor, float alpha, float NoV) {
    NoV = saturate(abs(NoV));
    float4 X;
    X.x = 1.f;
    X.y = NoV;
    X.z = NoV * NoV;
    X.w = NoV * X.z;
    float4 Y;
    Y.x = 1.f;
    Y.y = alpha;
    Y.z = alpha * alpha;
    Y.w = alpha * Y.z;
    float2x2 M1 = float2x2(0.99044f, -1.28514f, 1.29678f, -0.755907f);
    float3x3 M2 = float3x3(1.f, 2.92338f, 59.4188f, 20.3225f, -27.0302f, 222.592f, 121.563f, 626.13f, 316.627f);
    float2x2 M3 = float2x2(0.0365463f, 3.32707f, 9.0632f, -9.04756f);
    float3x3 M4 = float3x3(1.f, 3.59685f, -1.36772f, 9.04401f, -16.3174f, 9.22949f, 5.56589f, 19.7886f, -20.2123f);
    float bias = dot(mul(M1, X.xy), Y.xy) * rcp(dot(mul(M2, X.xyw), Y.xyw));
    float scale = dot(mul(M3, X.xy), Y.xy) * rcp(dot(mul(M4, X.xzw), Y.xyw));
    bias *= saturate(SpecularColor.g * 50);
    return mad(SpecularColor, max(0, scale), max(0, bias));
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) {
        return;
    }
    if ((flags & 1u) != 0u) {
        uint2 hit_size;
        hit_in.GetDimensions(hit_size.x, hit_size.y);
        hit_out[id.xy] = hit_in[min(id.xy * hit_size / uint2(width, height), hit_size - 1)];
    }
    if ((flags & 2u) != 0u) {
        float bias;
        if ((flags & 4u) != 0u) {
            bias = saturate(reactive_in[id.xy]);
        } else {
            float3 c = color_in[id.xy].rgb;
            float3 safe = all(isfinite(c)) ? max(c, 0.0) : float3(0.0, 0.0, 0.0);
            float luma = luminance(safe);
            bias = saturate((luma - 4.0) / 12.0) * 0.85;
            if ((flags & 32u) != 0u && bias > 0.0) {
                bias *= stands_out(int2(id.xy), luma);
            }
        }
        if ((flags & 8u) != 0u) {
            bias = max(bias, saturate(transparency_in[id.xy]));
        }
        reactive_out[id.xy] = bias;
    }
    if ((flags & 16u) != 0u) {
        float4 c = color_in[id.xy];
        color_out[id.xy] = float4(clean(c.rgb), isfinite(c.a) ? c.a : 1.0);
    }
    float4 normal_texel = normals_in[id.xy];
    float4 albedo_texel = albedo_in[id.xy];
    float3 albedo = albedo_texel.rgb;
    float3 specular = specular_in[id.xy].rgb;
#if OCT24
    if (!any(normal_texel) && !any(albedo) && !any(specular)) {
#else
    if (!any(normal_texel.rgb) && !any(albedo) && !any(specular)) {
#endif
        albedo_out[id.xy] = float4(UNWRITTEN, UNWRITTEN, UNWRITTEN, 1.0);
        specular_out[id.xy] = float4(0.0, 0.0, 0.0, 1.0);
        normals_out[id.xy] = float4(0.0, 0.0, 0.0, 0.0);
        return;
    }
#if OCT24
    float3 n = oct24(normal_texel.gba);
#else
    float3 n = normal_texel.rgb;
#endif
    float length_squared = dot(n, n);
    n = length_squared > 1e-12 ? n * rsqrt(length_squared) : float3(0.0, 0.0, 1.0);
    float roughness = saturate(rough_in[id.xy][ROUGH_CHANNEL]);
#if GLOSS
    roughness = 1.0 - roughness;
#endif
#if SPECULAR == 2
    float3 x2 = specular * specular;
    // Match the title's material mask F0 decode: x^2 * (2 - x^2).
    specular = x2 * (2.0 - x2);
    uint mat_id = ((uint)round(saturate(albedo_texel.a) * 255.0)) & 31u;
    if (mat_id == 19u || mat_id == 21u || mat_id == 22u) {
        specular = specular.rrr;
    } else if (mat_id == 6u) {
        specular = (0.0464609563 * max(0.5, saturate(21.5234489 * specular.x))).xxx;
    }
#endif
    float n_dot_v = nov;
    if (camera != 0) {
        float2 ndc = float2(((float)id.x + 0.5) / width * 2.0 - 1.0, 1.0 - ((float)id.y + 0.5) / height * 2.0);
        float3 ray = normalize(ndc.x / scale_x * right + ndc.y / scale_y * up - back);
        n_dot_v = dot(n, -ray);
    }
#if SPECULAR != 0
    specular = EnvBRDFApprox2(specular, roughness * roughness, n_dot_v);
#endif
    albedo_out[id.xy] = float4(albedo, 1.0);
    specular_out[id.xy] = float4(specular, 1.0);
    normals_out[id.xy] = float4(n, roughness);
}
"#;

/// The 32-bit root constants at `b0`.
const CONSTANTS: u32 = 16;
/// The table's shader resource views, `t0..t7`, from its start.
const SRVS: u32 = 8;
/// The table's unordered access views, `u0..u5`, after the SRVs.
const UAVS: u32 = 6;

/// The root table's ranges, in the order [`make_views`] fills a slot.
fn ranges() -> [D3D12_DESCRIPTOR_RANGE; 2] {
    let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: at,
    };
    [
        range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0),
        range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, UAVS, SRVS),
    ]
}

/// Root parameter 0: the constants; 1: the table over `ranges`.
fn params(ranges: &[D3D12_DESCRIPTOR_RANGE; 2]) -> [D3D12_ROOT_PARAMETER; 2] {
    [
        crate::host::root_param_constants(0, CONSTANTS),
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ]
}

fn root_signature(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    let ranges = ranges();
    crate::host::root_signature_from_params(device, &params(&ranges))
}

struct Made {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

unsafe impl Send for Made {}
unsafe impl Sync for Made {}

impl Made {
    fn new(device: &ID3D12Device, kinds: Kinds) -> Result<Made, String> {
        let source = format!("{}{SOURCE}", kinds.defines());
        let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .map_err(|e| format!("HLSL compile: {e}"))?;
        let root = root_signature(device).map_err(|e| format!("root signature: {e}"))?;
        // SAFETY: valid compiled DXBC blob; the root signature is live.
        unsafe {
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("CreateComputePipelineState: {e}"))?;
            Ok(Made { root, pso })
        }
    }
}

/// Something made once on a thread of its own, for callers that must not
/// wait for it. The conversion pass is first asked for on one of the title's
/// threads, and the driver can take longer to make its pipeline than the
/// title's watchdog (30 s) allows.
struct Behind<T> {
    asked: AtomicBool,
    made: OnceLock<Result<T, String>>,
}

impl<T: Send + Sync + 'static> Behind<T> {
    const fn new() -> Behind<T> {
        Behind { asked: AtomicBool::new(false), made: OnceLock::new() }
    }

    /// What `make` made, or why it failed (a panic is a failure too); `None`
    /// until it is done. The first call starts it, and no call waits for it.
    fn get(&'static self, make: impl FnOnce() -> Result<T, String> + Send + 'static) -> Option<&'static Result<T, String>> {
        if let Some(made) = self.made.get() {
            return Some(made);
        }
        if !self.asked.swap(true, Ordering::Relaxed)
            && let Err(e) = crate::pipeline::worker_builder()
                .name("larp-rr-convert".into())
                .spawn(move || {
                    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(make));
                    _ = self.made.set(made.unwrap_or_else(|_| Err("panicked while being made".to_owned())));
                })
        {
            _ = self.made.set(Err(format!("no thread to make it on: {e}")));
        }
        None
    }
}

/// The pass for `kinds`. An error until it is made, so DLSS SR upscales
/// meanwhile ([`super::gather`]).
fn made(device: &ID3D12Device, kinds: Kinds) -> Result<&'static Made, String> {
    static MADE: Behind<(Kinds, Made)> = Behind::new();
    let device = device.clone();
    let entry = MADE.get(move || {
        let res = Made::new(&device, kinds).map(|m| (kinds, m));
        match &res {
            Ok(_) => tracing::info!(?kinds, "Ray Reconstruction: G-buffer conversion pass ready"),
            Err(why) => tracing::warn!("Ray Reconstruction: conversion pass failed: {why}"),
        }
        res
    });
    match entry {
        None => Err("G-buffer conversion pass still being made".to_owned()),
        Some(Ok((k, m))) if *k == kinds => Ok(m),
        Some(Ok((k, _))) => Err(format!("compiled for {k:?}, asked for {kinds:?}")),
        Some(Err(why)) => Err(why.clone()),
    }
}

pub(super) struct Input<'a> {
    pub texture: &'a ID3D12Resource,
    pub view_format: u32,
}

pub(super) fn view_format(input: &Input<'_>) -> DXGI_FORMAT {
    // SAFETY: live D3D12 resource.
    let own = unsafe { input.texture.GetDesc() }.Format;
    if super::typeless(own.0 as u32) { DXGI_FORMAT(input.view_format as i32) } else { own }
}

/// A ring slot holds the entire descriptor table.
const VIEWS: u32 = SRVS + UAVS;
/// The slots of views the ring starts with: a slot is taken each
/// conversion and free again once the list that named it has run, so a
/// slot per frame the card may still be on, with room to spare.
const RING_SLOTS: usize = 6;
/// The most slots a ring grows to; past it a conversion's views take a
/// heap of their own, as each frame's did before the ring.
const RING_MOST: usize = 48;

/// A shader-visible heap of views kept for the run, in slots of [`VIEWS`]:
/// a slot's token is held by the list that names its views
/// ([`HostList::hold`]) until the list has run and is reset, so a slot whose
/// token the ring alone holds is read by nothing on the card and may be
/// written again.
struct Ring<H> {
    heap: H,
    tokens: Vec<Arc<()>>,
    next: usize,
}

impl<H> Ring<H> {
    fn new(heap: H, slots: usize) -> Ring<H> {
        Ring { heap, tokens: (0..slots).map(|_| Arc::new(())).collect(), next: 0 }
    }

    /// The next slot no list holds, in turn from the one after the last
    /// taken, with its token.
    fn take(&mut self) -> Option<(usize, Arc<()>)> {
        let len = self.tokens.len();
        let slot = (0..len).map(|i| (self.next + i) % len).find(|&s| Arc::strong_count(&self.tokens[s]) == 1)?;
        // The list's release of the token (after its run) before our
        // writes to the slot's views.
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        self.next = (slot + 1) % len;
        Some((slot, self.tokens[slot].clone()))
    }
}

/// The descriptors of a ring of `slots` slots.
fn ring_descriptors(slots: usize) -> u32 {
    VIEWS * slots as u32
}

/// Where slot `slot`'s views start in the heap, for descriptors `step`
/// bytes apart.
fn slot_offset(slot: usize, step: usize) -> usize {
    slot * VIEWS as usize * step
}

/// A slot of `ring`: its heap, its index and its token. With every slot
/// held the ring grows to twice its slots in a new heap made by `make`
/// (the lists holding the old heap's slots keep that heap alive); `None`
/// past [`RING_MOST`].
fn ring_slot<H: Clone, E>(
    ring: &mut Option<Ring<H>>,
    make: impl FnOnce(usize) -> Result<H, E>,
) -> Result<Option<(H, usize, Arc<()>)>, E> {
    if let Some(r) = ring.as_mut()
        && let Some((slot, token)) = r.take()
    {
        return Ok(Some((r.heap.clone(), slot, token)));
    }
    let slots = ring.as_ref().map_or(RING_SLOTS, |r| r.tokens.len() * 2);
    if slots > RING_MOST {
        return Ok(None);
    }
    let r = ring.insert(Ring::new(make(slots)?, slots));
    Ok(r.take().map(|(slot, token)| (r.heap.clone(), slot, token)))
}

struct HeldRing(Option<Ring<ID3D12DescriptorHeap>>);
// SAFETY: a D3D12 descriptor heap is free-threaded; reached under `RING`'s lock.
unsafe impl Send for HeldRing {}
static RING: Mutex<HeldRing> = Mutex::new(HeldRing(None));

fn view_heap(device: &ID3D12Device, descriptors: u32) -> windows::core::Result<ID3D12DescriptorHeap> {
    // SAFETY: plain creation of a shader-visible heap.
    unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: descriptors,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            ..Default::default()
        })
    }
}

/// The heap and slot this conversion writes its views to: a slot of the
/// ring, held by `list` until it has run.
fn views_slot(list: &HostList, device: &ID3D12Device) -> windows::core::Result<(ID3D12DescriptorHeap, usize)> {
    let mut ring = RING.lock().unwrap_or_else(|e| e.into_inner());
    let mut grown = None;
    let taken = ring_slot(&mut ring.0, |slots| {
        grown = Some(slots);
        view_heap(device, ring_descriptors(slots))
    })?;
    if let Some(slots) = grown {
        tracing::info!(slots, "Ray Reconstruction: a ring of {} guide views made", ring_descriptors(slots));
    }
    if let Some((heap, slot, token)) = taken {
        list.hold(Box::new(token));
        return Ok((heap, slot));
    }
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!("Ray Reconstruction: all {RING_MOST} guide view slots are held by lists; a heap of their own (said once)");
    }
    Ok((view_heap(device, VIEWS)?, 0))
}

/// The conversion's outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Guide {
    Albedo,
    Specular,
    Normals,
    Hit,
    Reactive,
    Color,
}

impl Guide {
    fn format(self) -> DXGI_FORMAT {
        match self {
            Guide::Albedo | Guide::Specular | Guide::Normals | Guide::Color => FORMAT,
            Guide::Hit => HIT_FORMAT,
            Guide::Reactive => REACTIVE_FORMAT,
        }
    }
}

/// The targets made for one render size: the three guides always, the hit
/// distance, the reactive mask and the clean colour from the first frame that has their
/// input, then kept while the size holds (an input that comes and goes
/// makes nothing again).
struct Targets<T> {
    size: [u32; 2],
    guides: [T; 3],
    hit: Option<T>,
    reactive: Option<T>,
    color: Option<T>,
}

/// A conversion's outputs: the hit distance, the reactive mask and the clean
/// colour only where their input is.
pub(super) struct Outputs<T = ID3D12Resource> {
    pub albedo: T,
    pub specular: T,
    pub normals: T,
    pub hit: Option<T>,
    pub reactive: Option<T>,
    pub color: Option<T>,
}

/// This frame's targets from `held`, made with `make` where the size
/// changed or an output `want`ed (hit distance, reactive mask, clean colour) has none.
fn fill<T: Clone, E>(
    held: &mut Option<Targets<T>>,
    size: [u32; 2],
    want: [bool; 3],
    mut make: impl FnMut(Guide) -> Result<T, E>,
) -> Result<Outputs<T>, E> {
    // The old size's go first: the card need not hold both sizes at once.
    let t = match held.take().filter(|t| t.size == size) {
        Some(t) => held.insert(t),
        None => {
            let guides = [make(Guide::Albedo)?, make(Guide::Specular)?, make(Guide::Normals)?];
            held.insert(Targets { size, guides, hit: None, reactive: None, color: None })
        }
    };
    if want[0] && t.hit.is_none() {
        t.hit = Some(make(Guide::Hit)?);
    }
    if want[1] && t.reactive.is_none() {
        t.reactive = Some(make(Guide::Reactive)?);
    }
    if want[2] && t.color.is_none() {
        t.color = Some(make(Guide::Color)?);
    }
    let [albedo, specular, normals] = t.guides.clone();
    Ok(Outputs {
        albedo,
        specular,
        normals,
        hit: t.hit.clone().filter(|_| want[0]),
        reactive: t.reactive.clone().filter(|_| want[1]),
        color: t.color.clone().filter(|_| want[2]),
    })
}

struct HeldTargets(Option<Targets<ID3D12Resource>>);
// SAFETY: D3D12 resources are free-threaded; reached under `TARGETS`' lock.
unsafe impl Send for HeldTargets {}
static TARGETS: Mutex<HeldTargets> = Mutex::new(HeldTargets(None));

pub(super) fn release_targets() {
    let targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner()).0.take();
    drop(targets);
    // Lists that still name the ring's heap keep it.
    let ring = RING.lock().unwrap_or_else(|e| e.into_inner()).0.take();
    drop(ring);
}

const DEFAULT_HEAP: D3D12_HEAP_PROPERTIES = D3D12_HEAP_PROPERTIES {
    Type: D3D12_HEAP_TYPE_DEFAULT,
    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
    MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
    CreationNodeMask: 0,
    VisibleNodeMask: 0,
};

/// A guide texture, counted in the memory account until it is destroyed.
fn create_texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> windows::core::Result<ID3D12Resource> {
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: committed texture created in `D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE` (`LAYOUT_SHADER_RESOURCE`).
    unsafe {
        device.CreateCommittedResource(
            &DEFAULT_HEAP,
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size[0]),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE,
            None,
            &mut texture,
        )?;
    }
    let texture = texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    crate::hostmem::committed(crate::hostmem::Pool::RayReconstruction, &DEFAULT_HEAP, &texture);
    Ok(texture)
}

fn targets(device: &ID3D12Device, size: [u32; 2], want: [bool; 3]) -> Result<Outputs, String> {
    let mut held = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    fill(&mut held.0, size, want, |guide| {
        let made = create_texture(device, size, guide.format());
        if made.is_ok() {
            tracing::info!(?size, ?guide, "Ray Reconstruction: guide texture made");
        }
        made
    })
    .map_err(|e| format!("failed creating {}x{} RR guide textures: {e}", size[0], size[1]))
}

/// Writes the conversion's views into slot `slot` of `heap`, a null view
/// for an output not made this frame (the shader's writes to it go
/// nowhere); the slot's start for the root table.
fn make_views(
    device: &ID3D12Device,
    heap: &ID3D12DescriptorHeap,
    slot: usize,
    inputs: &[Input<'_>; 4],
    hit: Option<&ID3D12Resource>,
    color: Option<&ID3D12Resource>,
    masks: &crate::dlss::RrMasks,
    outputs: &[Option<&ID3D12Resource>; GUIDES.len()],
) -> D3D12_GPU_DESCRIPTOR_HANDLE {
    let srv = |format: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
    };
    // SAFETY: views of live resources into a slot no list on the card names ([`Ring`]).
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let offset = slot_offset(slot, step);
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr + offset;
        let at = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i * step };
        for (i, input) in inputs.iter().enumerate() {
            device.CreateShaderResourceView(input.texture, Some(&srv(view_format(input))), at(i));
        }
        let hit_format = hit.map_or(DXGI_FORMAT_R32_FLOAT, |h| h.GetDesc().Format);
        device.CreateShaderResourceView(hit, Some(&srv(hit_format)), at(4));
        let color_format = color.map_or(FORMAT, |c| c.GetDesc().Format);
        device.CreateShaderResourceView(color, Some(&srv(color_format)), at(5));
        for (i, mask) in masks.iter().enumerate() {
            let (resource, format) = mask.as_ref().map_or((None, REACTIVE_FORMAT), |(r, f)| (Some(r), *f));
            device.CreateShaderResourceView(resource, Some(&srv(format)), at(6 + i));
        }
        for (i, (output, guide)) in outputs.iter().zip(GUIDES).enumerate() {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: guide.format(),
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV::default() },
            };
            device.CreateUnorderedAccessView(*output, None, Some(&desc), at(SRVS as usize + i));
        }
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: heap.GetGPUDescriptorHandleForHeapStart().ptr + offset as u64 }
    }
}

/// The outputs in the order of the shader's `u0..u5`.
const GUIDES: [Guide; 6] =
    [Guide::Albedo, Guide::Specular, Guide::Normals, Guide::Hit, Guide::Reactive, Guide::Color];

/// `LARP_RR_CLEAN_COLOR` (on unless `0`): Ray Reconstruction reads a copy of the colour without
/// the NaN, infinities and negative light that its history would keep.
fn clean_color() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_RR_CLEAN_COLOR"))
}

/// `LARP_RR_FIREFLY_GUARD` (on unless `0`): a bright pixel is kept out of the history only where
/// it stands out of those around it. Without it every surface in full sunlight is, and stays noisy.
fn firefly_guard() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::enabled_by_default("LARP_RR_FIREFLY_GUARD"))
}

/// What the shader does beside the three guides, its `flags`.
#[derive(Clone, Copy, Default)]
struct Extras {
    hit: bool,
    reactive: bool,
    clean: bool,
    guard: bool,
    /// The title's own reactive and transparency masks (`t6`, `t7`).
    masks: [bool; 2],
}

impl Extras {
    fn flags(self) -> u32 {
        let bit = |on: bool, value: u32| if on { value } else { 0 };
        bit(self.hit, 1)
            | bit(self.reactive, 2)
            | bit(self.reactive && self.masks[0], 4)
            | bit(self.reactive && self.masks[1], 8)
            | bit(self.clean, 16)
            | bit(self.reactive && self.guard, 32)
    }
}

fn constants(render: [u32; 2], view: Option<super::View>, extras: Extras) -> [u32; CONSTANTS as usize] {
    let camera = view.filter(|v| v.scale[0] > 0.0 && v.scale[1] > 0.0);
    let flags = extras.flags();
    let mut words = [render[0], render[1], NOV.to_bits(), u32::from(camera.is_some()), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, flags];
    if let Some(v) = camera {
        for (row, axis) in v.view_to_world.iter().take(3).enumerate() {
            words[4 + row * 4..7 + row * 4].copy_from_slice(&[axis[0], axis[1], axis[2]].map(f32::to_bits));
        }
        (words[7], words[11]) = (v.scale[0].to_bits(), v.scale[1].to_bits());
    }
    words
}

/// The barriers around the dispatch, for the outputs made this frame only.
fn barriers_for(
    outputs: &[Option<&ID3D12Resource>; GUIDES.len()],
) -> (SmallVec<[Texture; GUIDES.len()]>, SmallVec<[Texture; GUIDES.len()]>) {
    outputs.iter().flatten().map(|t| srv_to_uav_around(t)).map(|[to_uav, to_srv]| (to_uav, to_srv)).unzip()
}

pub(super) fn record(
    list: &HostList,
    render: [u32; 2],
    kinds: Kinds,
    inputs: &[Input<'_>; 4],
    hit: Option<&ID3D12Resource>,
    color: Option<&ID3D12Resource>,
    view: Option<super::View>,
) -> Result<Outputs, String> {
    let Some(host) = crate::host::host() else {
        return Err("host device unavailable".to_owned());
    };
    let made = made(&host.device, kinds)?;
    let masks = crate::dlss::take_rr_masks();
    let extras = Extras {
        hit: hit.is_some(),
        reactive: color.is_some(),
        clean: color.is_some() && clean_color(),
        guard: firefly_guard(),
        masks: masks.each_ref().map(Option::is_some),
    };
    let outputs = targets(&host.device, render, [extras.hit, extras.reactive, extras.clean])?;
    let present = [
        Some(&outputs.albedo),
        Some(&outputs.specular),
        Some(&outputs.normals),
        outputs.hit.as_ref(),
        outputs.reactive.as_ref(),
        outputs.color.as_ref(),
    ];
    let (heap, slot) =
        views_slot(list, &host.device).map_err(|e| format!("failed creating RR guide descriptor heap: {e}"))?;
    let table = make_views(&host.device, &heap, slot, inputs, hit, color, &masks, &present);
    let words = constants(render, view, extras);
    for (texture, _) in masks.iter().flatten() {
        list.keep(texture);
    }
    for tex in present.iter().flatten() {
        list.keep(*tex);
    }
    list.keep(&heap);

    let (to_uav, to_srv) = barriers_for(&present);
    list.note_gpu_work();
    // Drain the title masks' transitions before this pass reads them.
    list.flush_pending_barriers();
    record_textures(&list.list, &to_uav);
    // SAFETY: open command list, the ring's shader-visible heap & compiled root signature/PSO.
    unsafe {
        list.list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.list.SetComputeRootSignature(&made.root);
        list.list.SetPipelineState(&made.pso);
        list.list.SetComputeRoot32BitConstants(0, CONSTANTS, words.as_ptr().cast(), 0);
        list.list.SetComputeRootDescriptorTable(1, table);
        list.list.Dispatch(render[0].div_ceil(GROUP), render[1].div_ceil(GROUP), 1);
    }
    record_textures(&list.list, &to_srv);
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_conversion_pass_is_made_behind_and_never_waited_for() {
        use std::sync::mpsc;
        use std::time::Duration;
        static SLOT: Behind<u32> = Behind::new();
        let (release, held) = mpsc::channel::<()>();
        let (done, finished) = mpsc::channel();
        // A driver that answers only once the caller has gone on: a caller
        // that waited for it would time out here.
        let first = SLOT.get(move || {
            done.send(held.recv_timeout(Duration::from_secs(5)).is_ok()).unwrap();
            Ok(7)
        });
        assert!(first.is_none(), "nothing is made yet");
        // Asked again meanwhile: not made twice, not waited for.
        assert!(SLOT.get(|| panic!("made twice")).is_none());
        release.send(()).unwrap();
        assert!(finished.recv().unwrap(), "the first caller waited for the pass");
        assert_eq!(SLOT.made.wait(), &Ok(7));
        assert_eq!(SLOT.get(|| panic!("made twice")), Some(&Ok(7)));

        // A failure is kept, not tried again every frame.
        static FAILED: Behind<u32> = Behind::new();
        assert!(FAILED.get(|| Err("refused".to_owned())).is_none());
        assert_eq!(FAILED.made.wait(), &Err("refused".to_owned()));
        assert_eq!(FAILED.get(|| panic!("made twice")), Some(&Err("refused".to_owned())));

        // A panic is told like a failure, not left "still being made".
        static PANICKED: Behind<u32> = Behind::new();
        assert!(PANICKED.get(|| panic!("on purpose")).is_none());
        assert_eq!(PANICKED.made.wait(), &Err("panicked while being made".to_owned()));
    }

    #[test]
    fn convert_hlsl_compiles_for_default_kinds() {
        let map = Map::parse(super::super::BUILT_IN).unwrap();
        let source = format!("{}{SOURCE}", Kinds::of(&map).defines());
        let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("RR convert HLSL must compile under FXC cs_5_1");
        assert!(!code.is_empty());
    }

    #[test]
    fn root_signature_is_made_in_code_and_matches_the_shader() {
        // Wine's vkd3d-shader compiler drops an embedded root signature, so
        // the shader must not depend on one.
        assert!(!SOURCE.contains("RootSignature"));
        for t in 0..SRVS {
            assert_eq!(SOURCE.matches(&format!("register(t{t})")).count(), 1, "t{t}");
        }
        assert!(!SOURCE.contains(&format!("register(t{SRVS})")));
        for u in 0..UAVS {
            assert_eq!(SOURCE.matches(&format!("register(u{u})")).count(), 1, "u{u}");
        }
        assert!(!SOURCE.contains(&format!("register(u{UAVS})")));
        assert_eq!(GUIDES.len(), UAVS as usize);

        // The table as `make_views` fills a slot: the SRVs, then the UAVs.
        let ranges = ranges();
        let laid = |r: &D3D12_DESCRIPTOR_RANGE| (r.RangeType, r.NumDescriptors, r.OffsetInDescriptorsFromTableStart);
        assert_eq!(laid(&ranges[0]), (D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0));
        assert_eq!(laid(&ranges[1]), (D3D12_DESCRIPTOR_RANGE_TYPE_UAV, UAVS, SRVS));
        assert!(ranges.iter().all(|r| r.BaseShaderRegister == 0 && r.RegisterSpace == 0));

        let params = params(&ranges);
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            ..Default::default()
        };
        let mut blob = None;
        // SAFETY: `desc` points at the live `params` and `ranges`.
        unsafe { D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None) }
            .expect("the RR convert root signature serializes");
        assert!(blob.is_some());
    }

    /// The body of the first block in [`SOURCE`] opened by `header`, braces matched.
    fn block_after(header: &str) -> &'static str {
        let start = SOURCE.find(header).unwrap_or_else(|| panic!("no `{header}` in the shader")) + header.len();
        let mut depth = 1;
        for (i, c) in SOURCE[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' if depth == 1 => return &SOURCE[start..start + i],
                '}' => depth -= 1,
                _ => {}
            }
        }
        panic!("`{header}` block never closes")
    }

    #[test]
    fn optional_guides_are_written_only_when_their_input_is_there() {
        // A frame without the input binds a null view for the optional target:
        // the shader writes it only under its flag.
        for (flag, write) in [
            ("if ((flags & 1u) != 0u) {", "hit_out[id.xy] ="),
            ("if ((flags & 2u) != 0u) {", "reactive_out[id.xy] ="),
            ("if ((flags & 16u) != 0u) {", "color_out[id.xy] ="),
        ] {
            assert_eq!(SOURCE.matches(write).count(), 1, "`{write}` once in the shader");
            assert!(block_after(flag).contains(write), "`{write}` sits under `{flag}`");
        }
    }

    #[test]
    fn mask_combine_uses_independent_inputs_only_with_a_reactive_output() {
        for (masks, flags) in [([false, false], 2), ([true, false], 6), ([false, true], 10), ([true, true], 14)] {
            let with = |hit, reactive| constants([1280, 720], None, Extras { hit, reactive, masks, ..Default::default() })[15];
            assert_eq!(with(false, true), flags);
            assert_eq!(with(true, false), 1);
        }
    }

    #[test]
    fn specular_decode_matches_material_masks() {
        assert!(SOURCE.contains("float3 x2 = specular * specular;"));
        assert!(SOURCE.contains("specular = x2 * (2.0 - x2);"));
    }

    #[test]
    fn mask_combine_uses_luminance_only_without_a_title_mask() {
        let title = block_after("if ((flags & 4u) != 0u) {");
        assert_eq!(title.trim(), "bias = saturate(reactive_in[id.xy]);");
        let fallback = block_after("} else {");
        assert!(fallback.contains("color_in[id.xy]"));
        assert!(fallback.contains("bias = saturate((luma - 4.0) / 12.0) * 0.85;"));
        let glass = block_after("if ((flags & 8u) != 0u) {");
        assert_eq!(glass.trim(), "bias = max(bias, saturate(transparency_in[id.xy]));");
    }

    #[test]
    fn oct24_extracts_x_from_low_12_bits_and_y_from_high_12_bits() {
        assert!(SOURCE.contains("float2((float)(p & 0xfff), (float)((p >> 12) & 0xfff))"));
        let decode = |gba: [u8; 3]| -> [f32; 3] {
            let p = u32::from(gba[0]) | (u32::from(gba[1]) << 8) | (u32::from(gba[2]) << 16);
            let ex = (p & 0xfff) as f32 / 2047.5 - 1.0;
            let ey = ((p >> 12) & 0xfff) as f32 / 2047.5 - 1.0;
            let mut n = [ex, ey, 1.0 - ex.abs() - ey.abs()];
            let t = (-n[2]).clamp(0.0, 1.0);
            n[0] -= if n[0] >= 0.0 { t } else { -t };
            n[1] -= if n[1] >= 0.0 { t } else { -t };
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            [n[0] / len, n[1] / len, n[2] / len]
        };
        let xq = 3071u32; // ~+0.5 in [0, 4095]
        let yq = 1024u32; // ~-0.5 in [0, 4095]
        let p = xq | (yq << 12);
        let gba = [(p & 0xff) as u8, ((p >> 8) & 0xff) as u8, ((p >> 16) & 0xff) as u8];
        let n = decode(gba);
        assert!(n[0] > 0.4 && n[1] < -0.4 && n[2] < 0.1);
    }

    /// A ring slot from `ring`, its heap a count of the heaps `made` so far
    /// with the slots it was made for.
    fn slot(ring: &mut Option<Ring<(u32, usize)>>, made: &mut u32) -> Option<((u32, usize), usize, Arc<()>)> {
        ring_slot(ring, |slots| {
            *made += 1;
            Ok::<_, ()>((*made, slots))
        })
        .unwrap()
    }

    #[test]
    fn ring_holds_fourteen_views_a_slot() {
        assert_eq!(VIEWS, 14);
        assert_eq!(ring_descriptors(RING_SLOTS), 14 * RING_SLOTS as u32);
        assert_eq!(ring_descriptors(2 * RING_SLOTS), 28 * RING_SLOTS as u32);
    }

    #[test]
    fn a_slot_starts_a_whole_slot_of_views_after_the_one_before() {
        let step = 32;
        assert_eq!(slot_offset(0, step), 0);
        assert_eq!(slot_offset(1, step), 14 * 32);
        assert_eq!(slot_offset(RING_SLOTS - 1, step), (RING_SLOTS - 1) * 14 * 32);
    }

    #[test]
    fn one_heap_serves_every_frame_once_each_list_has_run() {
        let (mut ring, mut made) = (None, 0);
        let mut slots = Vec::new();
        for _ in 0..40 {
            let (heap, at, token) = slot(&mut ring, &mut made).expect("a slot");
            assert_eq!(heap, (1, RING_SLOTS), "the ring's one heap, never another");
            slots.push(at);
            // The list ran and was reset: its hold on the slot goes.
            drop(token);
        }
        assert_eq!(made, 1);
        let walk: Vec<usize> = (0..40).map(|i| i % RING_SLOTS).collect();
        assert_eq!(slots, walk, "slots taken in turn, wrapping past the last");
    }

    #[test]
    fn a_slot_a_list_still_holds_is_never_handed_out() {
        let (mut ring, mut made) = (None, 0);
        let mut flying: Vec<(usize, Arc<()>)> = Vec::new();
        for _ in 0..RING_SLOTS * 4 {
            let (_, at, token) = slot(&mut ring, &mut made).expect("a slot");
            assert!(flying.iter().all(|(s, _)| *s != at), "slot {at} handed out while a list holds it");
            flying.push((at, token));
            // Three lists in flight: the oldest finishes as the next records.
            if flying.len() > 3 {
                flying.remove(0);
            }
        }
        assert_eq!(made, 1);
    }

    #[test]
    fn every_slot_held_grows_the_ring_into_a_new_heap() {
        let (mut ring, mut made) = (None, 0);
        let held: Vec<_> = (0..RING_SLOTS).map(|_| slot(&mut ring, &mut made).expect("a slot")).collect();
        assert!(held.iter().all(|(heap, _, _)| *heap == (1, RING_SLOTS)));
        let (heap, at, _token) = slot(&mut ring, &mut made).expect("a slot of a grown ring");
        assert_eq!(heap, (2, 2 * RING_SLOTS));
        assert_eq!(at, 0);
        // The old heap's slots stay held by their lists, untouched.
        assert!(held.iter().all(|(_, _, token)| Arc::strong_count(token) == 1));
    }

    #[test]
    fn the_ring_stops_growing_at_its_most() {
        let (mut ring, mut made) = (None, 0);
        let mut held = Vec::new();
        while let Some(taken) = slot(&mut ring, &mut made) {
            held.push(taken);
            assert!(held.len() <= 2 * RING_MOST, "the ring grows without end");
        }
        let largest = held.iter().map(|((_, slots), _, _)| *slots).max();
        assert_eq!(largest, Some(RING_MOST));
    }

    #[test]
    #[ignore = "requires D3D12; real guide textures and the ring's heap, no title"]
    fn conversions_on_one_list_share_the_ring_heap_until_the_list_is_released() {
        let host = crate::host::host().unwrap();
        let size = [64, 32];
        let textures: Vec<_> = (0..4).map(|_| create_texture(&host.device, size, FORMAT).unwrap()).collect();
        let inputs: [Input<'_>; 4] = std::array::from_fn(|i| Input { texture: &textures[i], view_format: 0 });
        let kinds = Kinds::of(&Map::parse(super::super::BUILT_IN).unwrap());
        wait_for_the_pass(&host.device, kinds);
        let list = host.new_list().unwrap();
        let first = record(&list, size, kinds, &inputs, None, None, None).unwrap();
        let second = record(&list, size, kinds, &inputs, None, Some(&textures[0]), None).unwrap();
        assert!(first.hit.is_none() && first.reactive.is_none());
        assert!(second.reactive.is_some(), "a colour input makes the reactive mask");
        assert_eq!(second.color.is_some(), clean_color(), "and the clean colour");
        assert_eq!(first.albedo, second.albedo, "the guides are kept, not made again");
        let held = |ring: &Ring<ID3D12DescriptorHeap>| ring.tokens.iter().filter(|t| Arc::strong_count(t) > 1).count();
        {
            let ring = RING.lock().unwrap();
            let ring = ring.0.as_ref().expect("the ring is made");
            assert_eq!(ring.tokens.len(), RING_SLOTS, "two conversions fit the first ring");
            assert!(list.kept_for_test(&ring.heap), "the list keeps the ring's heap");
            assert_eq!(held(ring), 2, "each conversion holds its own slot");
        }
        list.close();
        list.release();
        {
            let ring = RING.lock().unwrap();
            assert_eq!(held(ring.0.as_ref().unwrap()), 0, "a released list holds no slot");
        }
        release_targets();
    }

    fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES, size: u64) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        let mut made = None;
        // SAFETY: plain creation of a buffer.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    }

    /// Records a copy between texture `tex` and the rows of `buf`, 256 bytes apart.
    fn copy(list: &HostList, tex: &ID3D12Resource, buf: &ID3D12Resource, up: bool) {
        // SAFETY: an open list and live resources, borrowed for the call.
        unsafe {
            let desc = tex.GetDesc();
            let texture = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let rows = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(buf),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: desc.Format,
                            Width: desc.Width as u32,
                            Height: desc.Height,
                            Depth: 1,
                            RowPitch: 256,
                        },
                    },
                },
            };
            let state = if up { D3D12_RESOURCE_STATE_COPY_DEST } else { D3D12_RESOURCE_STATE_COPY_SOURCE };
            let read = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
            list.list.ResourceBarrier(&[crate::host::transition(tex, read, state)]);
            let (to, from) = if up { (&texture, &rows) } else { (&rows, &texture) };
            list.list.CopyTextureRegion(to, 0, 0, 0, from, None);
            list.list.ResourceBarrier(&[crate::host::transition(tex, state, read)]);
        }
    }

    /// The pass is made behind the first frame that asks for it.
    fn wait_for_the_pass(device: &ID3D12Device, kinds: Kinds) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while made(device, kinds).is_err_and(|why| why.contains("still being made")) {
            assert!(std::time::Instant::now() < deadline, "the conversion pass is never made");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "requires D3D12; the pass on the card over a colour made here, no title"]
    fn the_card_cleans_the_colour_and_keeps_lit_walls_in_the_history() {
        // As half floats: 8, 0.1, 100 and 65504, then what no colour should hold, and 1.
        let [wall, dark, spark, most] = [0x4800u16, 0x2e66, 0x5640, 0x7bff];
        let [nan, infinity, negative, one] = [0x7e00u16, 0x7c00, 0xbc00, 0x3c00];
        let size = [16u32, 8];
        // A lit wall on the left, the dark on the right, with values a frame must not keep.
        let mut texels = [[wall; 16]; 8];
        for row in &mut texels {
            row[8..].fill(dark);
        }
        (texels[2][2], texels[2][4], texels[5][3]) = (nan, negative, infinity);
        (texels[4][12], texels[1][14]) = (spark, most);

        let device = &crate::host::host().unwrap().device;
        let list = crate::host::host().unwrap().new_list().unwrap();
        let bytes = 256 * u64::from(size[1]);
        let upload = buffer(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, bytes);
        let [color_back, mask_back] =
            [(); 2].map(|()| buffer(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, bytes));
        // SAFETY: the mapped upload buffer holds `bytes`; each texel lies within its row.
        unsafe {
            let mut at = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut at)).unwrap();
            for (y, row) in texels.iter().enumerate() {
                for (x, &v) in row.iter().enumerate() {
                    at.cast::<u8>().add(y * 256 + x * 8).cast::<[u16; 4]>().write([v, v, v, one]);
                }
            }
            upload.Unmap(0, None);
        }
        let guides: Vec<_> = (0..4).map(|_| create_texture(device, size, FORMAT).unwrap()).collect();
        let inputs: [Input<'_>; 4] = std::array::from_fn(|i| Input { texture: &guides[i], view_format: 0 });
        let color = create_texture(device, size, FORMAT).unwrap();
        copy(&list, &color, &upload, true);
        let kinds = Kinds::of(&Map::parse(super::super::BUILT_IN).unwrap());
        wait_for_the_pass(device, kinds);
        let made = record(&list, size, kinds, &inputs, None, Some(&color), None).unwrap();
        copy(&list, made.color.as_ref().expect("on by default"), &color_back, false);
        copy(&list, made.reactive.as_ref().unwrap(), &mask_back, false);
        list.close();
        let (mut clean, mut mask) = ([[0u16; 16]; 8], [[0u8; 16]; 8]);
        // SAFETY: a closed list whose resources live past the fence; reads stay in the mapped buffers.
        unsafe {
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&*list.list).unwrap())]);
            queue.Signal(&fence, 1).unwrap();
            // No event: returns once the fence is there.
            fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
            let [mut colors, mut masks] = [std::ptr::null_mut(); 2];
            color_back.Map(0, None, Some(&mut colors)).unwrap();
            mask_back.Map(0, None, Some(&mut masks)).unwrap();
            for (y, x) in (0..8).flat_map(|y| (0..16).map(move |x| (y, x))) {
                let [r, g, b, a] = colors.cast::<u8>().add(y * 256 + x * 8).cast::<[u16; 4]>().read();
                assert_eq!([g, b, a], [r, r, one], "a grey texel stays grey at {x}, {y}");
                clean[y][x] = r;
                mask[y][x] = masks.cast::<u8>().add(y * 256 + x).read();
            }
            color_back.Unmap(0, None);
            mask_back.Unmap(0, None);
        }
        list.release();
        release_targets();

        let mut expected = texels;
        (expected[2][2], expected[2][4], expected[5][3]) = (0, 0, 0);
        expected[1][14] = 0x7bef; // 64992, the last value up to 65000
        assert_eq!(clean, expected);
        let mut kept_out = [[0u8; 16]; 8];
        (kept_out[4][12], kept_out[1][14]) = (217, 217); // 0.85
        assert_eq!(mask, kept_out, "only what stands out of its neighbours leaves the history");
    }

    fn fill_counted(
        held: &mut Option<Targets<(Guide, u32)>>,
        size: [u32; 2],
        want: [bool; 3],
        made: &mut Vec<Guide>,
    ) -> Outputs<(Guide, u32)> {
        fill(held, size, want, |g| {
            made.push(g);
            Ok::<_, ()>((g, made.len() as u32))
        })
        .unwrap()
    }

    #[test]
    fn no_hit_distance_or_colour_makes_only_the_three_guides() {
        let (mut held, mut made) = (None, Vec::new());
        let out = fill_counted(&mut held, [1920, 1080], [false; 3], &mut made);
        assert_eq!(made, [Guide::Albedo, Guide::Specular, Guide::Normals]);
        assert!(out.hit.is_none() && out.reactive.is_none() && out.color.is_none());
    }

    #[test]
    fn an_optional_target_is_made_when_first_asked_and_kept_while_unasked() {
        let (mut held, mut made) = (None, Vec::new());
        fill_counted(&mut held, [1920, 1080], [false; 3], &mut made);
        let asked = fill_counted(&mut held, [1920, 1080], [true; 3], &mut made);
        assert_eq!(made[3..], [Guide::Hit, Guide::Reactive, Guide::Color]);
        let unasked = fill_counted(&mut held, [1920, 1080], [false; 3], &mut made);
        assert!(unasked.hit.is_none() && unasked.reactive.is_none(), "not bound when its input is absent");
        assert!(unasked.color.is_none(), "the title's own colour is read where the clean one is not made");
        let again = fill_counted(&mut held, [1920, 1080], [true, false, false], &mut made);
        assert_eq!(made.len(), 6, "nothing made again for a hit distance that comes back");
        assert_eq!(again.hit, asked.hit);
        assert!(again.reactive.is_none());
    }

    #[test]
    fn a_new_render_size_makes_the_targets_again() {
        let (mut held, mut made) = (None, Vec::new());
        let first = fill_counted(&mut held, [1920, 1080], [true, false, false], &mut made);
        let second = fill_counted(&mut held, [2560, 1440], [false; 3], &mut made);
        assert_eq!(made[4..], [Guide::Albedo, Guide::Specular, Guide::Normals]);
        assert_ne!(first.albedo, second.albedo);
        let third = fill_counted(&mut held, [2560, 1440], [true, false, false], &mut made);
        assert_eq!(made.last(), Some(&Guide::Hit), "the hit target of the old size went with it");
        assert_ne!(third.hit, first.hit);
    }

    #[test]
    fn oct24_unwritten_check_inspects_alpha_and_specular_decodes_material_ids() {
        assert!(SOURCE.contains("if (!any(normal_texel) && !any(albedo) && !any(specular))"));
        assert!(SOURCE.contains("uint mat_id = ((uint)round(saturate(albedo_texel.a) * 255.0)) & 31u;"));
        assert!(SOURCE.contains("if (mat_id == 19u || mat_id == 21u || mat_id == 22u)"));
        assert!(SOURCE.contains("0.0464609563 * max(0.5, saturate(21.5234489 * specular.x))"));
        // Verify non-OCT24 / non-F0Sq variants also compile cleanly.
        let plain = Kinds { oct24: false, rough_channel: 3, gloss: false, specular: 0 };
        let source = format!("{}{SOURCE}", plain.defines());
        let code = crate::host::compile(&source, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("plain RR convert HLSL must compile under FXC cs_5_1");
        assert!(!code.is_empty());
    }
}
