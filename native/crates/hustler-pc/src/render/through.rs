//! What a mesh program hands to its pixel program through the card's memory (`docs/PC_RENDER.md`, "Values through memory").
//!
//! NVIDIA's cards keep room for all that a mesh program declares, for each of its 128 vertices, from the start of a group until its triangles are
//! set up ([`super::meshtrim`]). With 25 values and more that is one to three groups for a pair of texture clusters, each of them waiting for its reads,
//! and the card stands mostly empty: on the street in the evening at 3840x2160 the picture's surfaces took 5.7 ms for 14,200 groups with 1.6 million
//! triangles and 3 million pixels, where the shadows and the depth, which hand on a position alone, took 1.0 ms for 23,900 groups with 2.4 million.
//!
//! So such a pair has another form in the pack (form 8, `larp_shader::emit::translate_through_memory`): the mesh program writes a record for each vertex
//! into the buffer made here, and hands on the position and where the record lies. The pixel program reads the records of its triangle's three
//! corners and weighs them itself. The records follow each other through the buffer, which begins anew when it is full: that is far more than the card
//! has under way between a group and the last pixel of its triangles. Nothing else writes there, so no list waits for it.
//!
//! `LARP_MESH_MEMORY=1` turns it on, for NVIDIA's cards alone.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

use super::meshtrim;
use super::pack::{Code, Pack};
use super::values;
use super::desc::Stage;

/// The register of the records in the programs, in the space of what is read through addresses: the mesh program writes it, the pixel program reads it.
pub(super) const REGISTER: u8 = larp_shader::emit::SLOT_RING;

/// Pipelines made so.
static MADE: AtomicU64 = AtomicU64::new(0);

pub(super) fn line() -> String {
    format!("{} of them with their values in the card's memory", MADE.load(Relaxed))
}

/// One more pipeline was made so.
pub(super) fn made_one() {
    MADE.fetch_add(1, Relaxed);
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| super::card::is_nvidias() && std::env::var("LARP_MESH_MEMORY").is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true")))
}

/// The buffer for the records, for as long as the program runs. (New, it is full of noughts: the count in its first word begins there.)
struct Records {
    _buffer: ID3D12Resource,
    address: u64,
}

static RECORDS: OnceLock<Option<Records>> = OnceLock::new();

/// Where the records lie, for a list that draws with such a pipeline: one was made, so this is there.
pub(super) fn address() -> u64 {
    RECORDS.get().and_then(Option::as_ref).map_or(0, |r| r.address)
}

/// Whether there is a buffer for them, which is made when it is first asked for.
fn ready(device: &ID3D12Device) -> bool {
    let made = || {
        let desc = super::space::buffer_desc(larp_shader::emit::RING_SIZE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation; the descriptions live for the call.
        let done = unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer) };
        let Some(buffer) = done.ok().and(buffer) else {
            tracing::warn!("PC renderer: no memory for what mesh programs hand on: they do it as before");
            return None;
        };
        // SAFETY: a buffer that lives.
        let address = unsafe { buffer.GetGPUVirtualAddress() };
        tracing::info!("PC renderer: mesh programs hand on their values through {} MiB of the card's memory", larp_shader::emit::RING_SIZE >> 20);
        Some(Records { _buffer: buffer, address })
    };
    RECORDS.get_or_init(made).is_some()
}

/// The two programs of a pair in this form, `pixel` being a program of `stage`: where the pack has both and they fit. (Whether it is worth it for the
/// pair is for the caller to ask, [`worth`].)
pub(super) fn pair(device: &ID3D12Device, pack: &Pack, mesh: u64, pixel: u64, stage: Stage) -> Option<(Code, Code)> {
    if !on() {
        return None;
    }
    let (first, second) = (pack.through_memory(mesh, Stage::Mesh)?, pack.through_memory(pixel, stage)?);
    (fits(&first, &second) && ready(device)).then_some((first, second))
}

/// Whether the card holds so few groups of a pair that its values are better off in memory: with eight and more the groups run as fast without.
pub fn worth(mesh: &[u8], pixel: &[u8]) -> bool {
    meshtrim::room(mesh, pixel).is_some_and(|room| room < meshtrim::ENOUGH)
}

/// Whether the pixel program of this form can stand behind the mesh program of this form.
pub fn fits(mesh: &[u8], pixel: &[u8]) -> bool {
    values::handed_on(mesh).is_ok_and(|handed| values::taken(pixel).is_ok_and(|taken| values::misfit(&handed, &taken, true).is_none()))
}
