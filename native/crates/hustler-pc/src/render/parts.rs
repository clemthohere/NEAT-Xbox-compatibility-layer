//! Dispatches of more groups in a row than a card takes (`docs/PC_RENDER.md`, "Dispatches in parts").
//!
//! Direct3D runs none of a dispatch that has more than 65,535 groups in a direction, or as many of them as the driver pleases. The console has no
//! such limit, and several of the title's programs run a group for every 8 x 8 or 8 x 4 pixels of a list of tiles: at 2560 x 1440 the light that
//! comes back from things takes up to 115,200. So those run in parts, one behind the other, and each part is told the number of its first group.
//! The translated programs add it to their group's number wherever they read that ([`Source::FirstGroupX`]).
//!
//! The numbers of most of them are the card's own, and nobody else knows them in time. A program of ours writes them as [`PARTS`] records, of which
//! those that are not needed are of no groups. (From NEAT's `larp-gpu/src/indirect.rs`, whose list of programs this is, too.)
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::w;

use super::plan::{Plan, Source};
use super::rays::own_buffer;
use super::tape::List;
use crate::d3d::err;

/// The most groups a card takes in a row.
pub(super) const MOST: u32 = D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION;
/// Parts of a dispatch whose numbers the card wrote: enough for eight groups in each tile of 16 x 16 pixels of 3840 x 2176.
pub(super) const PARTS: u32 = 4;
/// Bytes of a record: the numbers of groups in three directions.
pub(super) const RECORD: u64 = size_of::<D3D12_DISPATCH_ARGUMENTS>() as u64;

/// The programs whose numbers, by the arithmetic of what writes them, can be too large for a card at a size a picture has here.
const OVER: [u64; 11] = [
    0x0ea6_fac3_8d09_6770, // DenoiseShadowMaskLDSPacked
    0x1f1f_bd86_759b_3da2, // ProjDecalReduceClassification_Scalarized
    0x2dc3_64df_5d32_78b8, // FinalGather, of what is solid
    0x3499_2f2b_65a7_89a5, // TemporalResolve1_Alpha
    0x559d_9f01_84e1_5fe3, // TraceShadowRays_Checkerboard
    0x7188_3e40_620a_567a, // TemporalResolve2_Opaque_FrameStatistics
    0x940c_2635_dc13_12f4, // FinalGather, of what light goes through
    0xb968_8048_2a17_f632, // ProjDecalReduceClassification_Vectorized
    0xc418_3d3c_bee2_8e8e, // ProjDecalResolve_Vectorized
    0xcad2_edef_5ece_a3ba, // Transmission
    0xe4a9_f58e_3acf_cf7b, // ProjDecalResolve_Scalarized
];

/// The numbers the card writes for a program can be too large.
pub(super) fn can_be_over(hash: u64) -> bool {
    OVER.binary_search(&hash).is_ok()
}

/// A program adds the number of a part's first group to its own.
pub(super) fn knows_of_parts(plan: &Plan) -> bool {
    plan.stages.iter().filter_map(|s| s.words.as_ref()).any(|w| w.from.iter().any(|(_, from)| *from == Source::FirstGroupX))
}

/// How many of `x` groups in a row are part `n`'s; the parts before it have `n * MOST`.
pub(super) fn part(x: u32, n: u32) -> u32 {
    x.saturating_sub(n.saturating_mul(MOST)).min(MOST)
}

/// The first groups of the parts of `x` groups in a row and how many each has, for numbers the processor knows: as many parts as it takes.
pub(super) fn parts_of(x: u32) -> impl Iterator<Item = (u32, u32)> {
    (0..x.div_ceil(MOST)).map(move |n| (n * MOST, part(x, n)))
}

const CODE: &[u8] = include_bytes!("../../shaders/parts.dxil");
/// Bytes of the parts of one dispatch, and how many dispatches there is room for: those of hundreds of frames, so what is written over was read
/// long ago.
const PLACE: u64 = 64;
const PLACES: u32 = 4096;

/// What writes the parts, and where they lie.
pub(crate) struct Parts {
    signature: ID3D12RootSignature,
    program: ID3D12PipelineState,
    buffer: ID3D12Resource,
    va: u64,
    next: AtomicU32,
}

// SAFETY: D3D12 objects are free-threaded; the rest is an atomic.
unsafe impl Send for Parts {}
// SAFETY: as above.
unsafe impl Sync for Parts {}

impl Parts {
    pub(super) fn new(device: &ID3D12Device) -> Result<Parts, String> {
        // SAFETY: plain creations; a program of ours, whose root signature stands in it.
        let (signature, program) = unsafe {
            let signature: ID3D12RootSignature = device.CreateRootSignature(0, CODE).map_err(err("the root signature of dispatches in parts"))?;
            let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::ManuallyDrop::new(Some(signature.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: CODE.as_ptr().cast(), BytecodeLength: CODE.len() },
                ..Default::default()
            };
            let made = device.CreateComputePipelineState::<ID3D12PipelineState>(&desc);
            std::mem::ManuallyDrop::drop(&mut desc.pRootSignature);
            (signature, made.map_err(err("the program of dispatches in parts"))?)
        };
        let buffer = own_buffer(device, PLACE * u64::from(PLACES))?;
        // SAFETY: a name for whoever looks at a capture; a plain query.
        let va = unsafe {
            let _ = buffer.SetName(w!("dispatches in parts"));
            buffer.GetGPUVirtualAddress()
        };
        Ok(Parts { signature, program, buffer, va, next: AtomicU32::new(0) })
    }

    /// Has the numbers of groups at the card's address `asked` written as parts: where the first of [`PARTS`] records is. The list has our root
    /// signature and program afterwards.
    ///
    /// # Safety
    /// An open list, in which whatever wrote the numbers was waited for.
    pub(super) unsafe fn write(&self, list: &List, asked: u64) -> (&ID3D12Resource, u64) {
        let at = u64::from(self.next.fetch_add(1, Relaxed) % PLACES) * PLACE;
        let written = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            SyncAfter: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT,
            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT,
        };
        // SAFETY: the caller's list; objects that live as long as the renderer; the parameters of our root signature.
        unsafe {
            list.SetComputeRootSignature(&self.signature);
            list.SetPipelineState(&self.program);
            // (An address stands on 16 bytes, and what is left of it goes beside it.)
            list.SetComputeRoot32BitConstants(0, &[(asked & 15) as u32, at as u32], 0);
            list.SetComputeRootShaderResourceView(1, asked & !15);
            list.SetComputeRootUnorderedAccessView(2, self.va);
            list.Dispatch(1, 1, 1);
            list.barriers(&[written], &[]);
        }
        (&self.buffer, at)
    }
}

#[cfg(test)]
#[path = "parts_tests.rs"]
mod tests;
