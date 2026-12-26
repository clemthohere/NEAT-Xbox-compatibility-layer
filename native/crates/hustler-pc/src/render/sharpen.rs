//! Sharpening of what DLSS makes, before the title goes on with it (`upscaler_sharpening`, `upscaler_sharpener`): AMD's RCAS, or its CAS.
//!
//! The upscaler writes into a texture of ours ([`instead`]), and from there the filter writes into the title's ([`record`]). So no picture is
//! copied. Until a filter's program is made, or where none can be, the upscaler writes where the title wants it and nothing is sharpened.
//!
//! (From NEAT's `larp-gpu/src/sharpen.rs`; the filters are in `shaders/sharpen.hlsl`.)
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface as _;

use super::dlss::{srv_turn, turn, uav_turn};
use super::{frames, hlsl};
use crate::d3d::err;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    /// Holds itself back where it would ring, and at single noisy pixels.
    Rcas,
    /// Goes by the contrast of all eight neighbours.
    Cas,
}

/// A side of the square of pixels a thread group works on.
const GROUP: u32 = 8;
/// Pairs of views, in turn: more than there are frames under way.
const PAIRS: u32 = 16;
/// Frames after which a texture of ours that nobody asked for goes.
const KEPT: u64 = 16;
/// Its strength where the player says nothing.
const USUAL: f64 = 0.2;

/// 0 (off) to 1, an `f32`'s bits.
static STRENGTH: AtomicU32 = AtomicU32::new(0);
static CAS: AtomicBool = AtomicBool::new(false);

/// The player's strength (`None`: nothing is said of it), from the next picture on.
pub(crate) fn ask(strength: Option<f64>) {
    STRENGTH.store((strength.unwrap_or(USUAL).clamp(0.0, 1.0) as f32).to_bits(), Relaxed);
}
/// The player's filter: 1 is CAS.
pub(crate) fn ask_filter(value: Option<f64>) {
    CAS.store(value == Some(1.0), Relaxed);
}

/// A filter's program for one kind of picture.
struct Pass {
    root: ID3D12RootSignature,
    program: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    next: AtomicU32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// The names of their entries: a compiled program is known by that ([`hlsl::compile`]).
const NAMES: [&str; 4] = ["sharpen_rcas", "sharpen_rcas_linear", "sharpen_cas", "sharpen_cas_linear"];

const fn number(filter: Filter, linear: bool) -> usize {
    2 * filter as usize + linear as usize
}

/// The program for a kind of picture, if it is made. The first call has a thread make it.
fn pass(filter: Filter, linear: bool) -> Option<&'static Pass> {
    static MADE: [OnceLock<Option<Pass>>; 4] = [const { OnceLock::new() }; 4];
    static BEGUN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    let n = number(filter, linear);
    if !BEGUN[n].load(Relaxed) && !BEGUN[n].swap(true, Relaxed) {
        let make = move || {
            let made = super::card::get().ok_or("there is no device".to_owned()).and_then(|card| Pass::new(&card.device, filter, linear));
            let _ = MADE[n].set(made.inspect_err(|why| tracing::warn!(why, "PC renderer: {filter:?} sharpens nothing in this run")).ok());
        };
        let _ = std::thread::Builder::new().name("sharpening".into()).spawn(make);
    }
    MADE[n].get()?.as_ref()
}

fn source(filter: Filter, linear: bool) -> String {
    let body = include_str!("../../shaders/sharpen.hlsl");
    format!("#define SHARPEN_CAS {}\n#define SHARPEN_HDR {}\n#define main {}\n{body}", filter as u8, u8::from(linear), NAMES[number(filter, linear)])
}

impl Pass {
    fn new(device: &ID3D12Device, filter: Filter, linear: bool) -> Result<Pass, String> {
        let code = hlsl::compile(&source(filter, linear), NAMES[number(filter, linear)], "cs_5_1")?;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE { RangeType: kind, NumDescriptors: 1, OffsetInDescriptorsFromTableStart: at, ..Default::default() };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let parameters = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 3, ..Default::default() } },
                ..Default::default()
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: ranges.len() as u32, pDescriptorRanges: ranges.as_ptr() },
                },
                ..Default::default()
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: parameters.len() as u32, pParameters: parameters.as_ptr(), ..Default::default() };
        // SAFETY: descriptions that live for the calls, a program of ours.
        unsafe {
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).map_err(err("the sharpening's root signature"))?;
            let blob = blob.ok_or("the sharpening's root signature: nothing came")?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).map_err(err("the sharpening's root signature"))?;
            let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            let program = device.CreateComputePipelineState(&desc).map_err(err("the sharpening's program"));
            std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
            let heap = D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2 * PAIRS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            };
            let views = device.CreateDescriptorHeap(&heap).map_err(err("the sharpening's views"))?;
            Ok(Pass { root, program: program?, views, next: AtomicU32::new(0) })
        }
    }

    /// Records it: from `from`, which shaders read by now, into `to`, which they write.
    ///
    /// # Safety
    /// An open list; textures of this size that have views of this format and live until it has run.
    unsafe fn dispatch(&self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, from: &ID3D12Resource, to: &ID3D12Resource, format: DXGI_FORMAT, size: [u32; 2], strength: f32) {
        // SAFETY: the caller's; a pair of views that no frame under way reads.
        unsafe {
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let at = self.next.fetch_add(1, Relaxed) % PAIRS * 2 * step;
            let cpu = |n: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.views.GetCPUDescriptorHandleForHeapStart().ptr + (at + n * step) as usize };
            let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
            };
            let written = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
            device.CreateShaderResourceView(from, Some(&read), cpu(0));
            device.CreateUnorderedAccessView(to, None::<&ID3D12Resource>, Some(&written), cpu(1));
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.program);
            let words = [size[0], size[1], strength.to_bits()];
            list.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
            list.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.views.GetGPUDescriptorHandleForHeapStart().ptr + u64::from(at) });
            list.Dispatch(size[0].div_ceil(GROUP), size[1].div_ceil(GROUP), 1);
        }
    }
}

/// A texture of ours that the upscaler writes, and the frame it was last asked for in.
struct Kept {
    size: [u32; 2],
    format: DXGI_FORMAT,
    texture: ID3D12Resource,
    asked: u64,
}
// SAFETY: a D3D12 object is free-threaded.
unsafe impl Send for Kept {}

static TEXTURES: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// `None`: there is no memory for it. It is at home in `COMMON`, as the recorder's textures are.
fn texture(device: &ID3D12Device, size: [u32; 2], format: DXGI_FORMAT) -> Option<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: size[0].into(),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    let done = unsafe {
        device.cast::<ID3D12Device10>().and_then(|d| d.CreateCommittedResource3(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_BARRIER_LAYOUT_COMMON, None, None, None, &mut made))
    };
    if let Err(e) = done {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!("PC renderer: no texture of {}x{} (format {}) to sharpen from: {e}", size[0], size[1], format.0);
        }
    }
    made
}

/// A picture that is to be sharpened.
pub(crate) struct Instead {
    /// What the upscaler writes, at home in `COMMON`.
    pub(crate) texture: ID3D12Resource,
    pass: &'static Pass,
    size: [u32; 2],
    format: DXGI_FORMAT,
    strength: f32,
}

/// What the upscaler is to write in the place of the title's output of this size, for a view of this `format`. `linear`: it is light, not a finished
/// picture. `None`: the output itself, for nothing is sharpened.
pub(crate) fn instead(size: [u32; 2], format: u32, linear: bool) -> Option<Instead> {
    let (now, strength) = (frames::now(), f32::from_bits(STRENGTH.load(Relaxed)));
    let mut all = TEXTURES.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|t| t.asked + KEPT > now);
    if strength <= 0.0 {
        return None;
    }
    let filter = if CAS.load(Relaxed) { Filter::Cas } else { Filter::Rcas };
    let pass = pass(filter, linear)?;
    let format = DXGI_FORMAT(format as i32);
    let at = match all.iter().position(|t| (t.size, t.format) == (size, format)) {
        Some(at) => at,
        None => {
            all.push(Kept { size, format, texture: texture(&super::card::get()?.device, size, format)?, asked: now });
            tracing::info!("PC renderer: {filter:?} sharpens a picture of {}x{} (format {}, linear {linear}) by {strength}", size[0], size[1], format.0);
            all.len() - 1
        }
    };
    all[at].asked = now;
    Some(Instead { texture: all[at].texture.clone(), pass, size, format, strength })
}

/// Sharpens what the upscaler wrote into `output`. Both are at home before and after; the list's heap, root signature and program are ours then.
pub(crate) fn record(list: &ID3D12GraphicsCommandList7, from: &Instead, output: &ID3D12Resource) {
    let Some(card) = super::card::get() else { return };
    from.record(&card.device, list, output);
}

impl Instead {
    fn record(&self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList7, output: &ID3D12Resource) {
        let (ours, theirs) = (self.texture.as_raw(), output.as_raw());
        turn(list, &[srv_turn(ours, true), uav_turn(theirs, true)]);
        // SAFETY: an open list of ours; the title's output lives as long as the frame, ours for some frames more.
        unsafe { self.pass.dispatch(device, list, &self.texture, output, self.format, self.size, self.strength) };
        turn(list, &[srv_turn(ours, false), uav_turn(theirs, false)]);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testgpu::{Gpu, committed};
    use super::*;

    const WIDE: usize = 64;
    const HIGH: usize = 16;

    /// A picture on the card, its left half `dark` and its right half `bright`, through a filter.
    fn sharpened(gpu: &Gpu, filter: Filter, linear: bool, strength: f32, [dark, bright]: [f32; 2]) -> Vec<[f32; 4]> {
        let device = &gpu.device;
        let picture: Vec<[f32; 4]> = (0..WIDE * HIGH).map(|n| if n % WIDE < WIDE / 2 { [dark, dark, dark, 0.5] } else { [bright, bright, bright, 0.5] }).collect();
        let bytes = size_of_val(&picture[..]) as u64;
        let buffer = committed(device, D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_FLAG_NONE);
        // SAFETY: plain numbers.
        gpu.write_buffer(&buffer, 0, unsafe { std::slice::from_raw_parts(picture.as_ptr().cast(), bytes as usize) });
        let (size, format) = ([WIDE as u32, HIGH as u32], DXGI_FORMAT_R32G32B32A32_FLOAT);
        let [from, to] = [0; 2].map(|_| texture(device, size, format).expect("a texture"));
        let pass: &'static Pass = Box::leak(Box::new(Pass::new(device, filter, linear).unwrap()));
        let whole = |t: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(t.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            ..Default::default()
        };
        let rows = |b: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(b.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: size[0], Height: size[1], Depth: 1, RowPitch: 16 * size[0] },
                },
            },
        };
        // (Copies take textures in `COMMON` as they are.)
        // SAFETY: an open list, live resources of these sizes.
        gpu.run(|l| unsafe { l.CopyTextureRegion(&whole(&from), 0, 0, 0, &rows(&buffer), None) });
        gpu.run(|l| Instead { texture: from.clone(), pass, size, format, strength }.record(device, l, &to));
        // SAFETY: as above.
        gpu.run(|l| unsafe { l.CopyTextureRegion(&rows(&buffer), 0, 0, 0, &whole(&to), None) });
        assert_eq!(gpu.complaints(), Vec::<String>::new());
        gpu.read_buffer(&buffer, 0, bytes).chunks_exact(16).map(|p| std::array::from_fn(|i| f32::from_le_bytes(p[4 * i..][..4].try_into().unwrap()))).collect()
    }

    #[test]
    fn an_edge_gets_sharper_and_nothing_else_changes() {
        let Some(gpu) = Gpu::get() else { return };
        for filter in [Filter::Rcas, Filter::Cas] {
            for (linear, sides) in [(false, [0.3, 0.6]), (true, [0.3, 0.6]), (true, [2.0, 40.0])] {
                let made = sharpened(&gpu, filter, linear, 1.0, sides);
                let at = |x: usize| made[WIDE * (HIGH / 2) + x];
                let what = format!("{filter:?}, linear {linear}, {sides:?}: {:?}", (28..36).map(|x| at(x)[0]).collect::<Vec<_>>());
                let [dark, bright] = sides;
                let near = |a: f32, b: f32| (a - b).abs() < 1e-3 * b;
                assert!([0, 10, 29].iter().all(|&x| near(at(x)[0], dark)) && [34, 50, 63].iter().all(|&x| near(at(x)[0], bright)), "{what}");
                assert!(at(31)[0] < 0.99 * dark && at(32)[0] > 1.01 * bright && at(32)[0] <= 1.25 * bright + 0.26, "{what}");
                assert!(made.iter().all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 0.5), "{what}");
                // Half as strong is between the two.
                let less = sharpened(&gpu, filter, linear, 0.3, sides)[WIDE * (HIGH / 2) + 31][0];
                assert!(at(31)[0] < less && less < dark, "{what}, {less}");
            }
        }
    }

    #[test]
    fn all_four_programs_compile() {
        for (filter, linear) in [(Filter::Rcas, false), (Filter::Rcas, true), (Filter::Cas, false), (Filter::Cas, true)] {
            if let Err(why) = hlsl::compile(&source(filter, linear), NAMES[number(filter, linear)], "cs_5_1") {
                assert!(why.contains("d3dcompiler_47"), "{filter:?}, linear {linear}: {why}");
            }
        }
    }

    #[test]
    fn what_the_player_says_counts() {
        let strength = || f32::from_bits(STRENGTH.load(Relaxed));
        for (said, want) in [(None, 0.2), (Some(0.0), 0.0), (Some(0.7), 0.7), (Some(9.0), 1.0), (Some(-1.0), 0.0)] {
            ask(said);
            assert_eq!(strength(), want);
        }
        ask_filter(Some(1.0));
        assert!(CAS.load(Relaxed));
        ask_filter(None);
        assert!(!CAS.load(Relaxed));
        let all = [(Filter::Rcas, false), (Filter::Rcas, true), (Filter::Cas, false), (Filter::Cas, true)];
        assert_eq!(all.map(|(f, linear)| number(f, linear)), [0, 1, 2, 3]);
        assert!(source(Filter::Cas, true).starts_with("#define SHARPEN_CAS 1\n#define SHARPEN_HDR 1\n#define main sharpen_cas_linear\n"));
    }
}
