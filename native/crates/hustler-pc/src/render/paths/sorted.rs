//! The shading of path traced hits on cards that put threads in order by themselves (shader execution reordering: RTX 40 and later).
//!
//! What rays meet is of many materials, and a card that has to run them all by turns is slow. The compute programs put 256 rays at a time in order;
//! here the card does it over all it has at once, as ray generation programs (`shadeSorted` of `shaders/paths/stages.hlsl`). Everything else is the
//! same: the same lists before and behind them. `LARP_PATH_SORT=0` leaves it to the compute programs, `=turns` in every other frame: then the card's
//! clock has the light's passes twice, those of such frames with `(unsorted)` behind their names, and both ways can be compared in one run.
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{BOOL, Interface, w};

use super::{Size, World};
use crate::d3d::err;
use crate::render::frames;
use crate::render::tape::List;

/// Where the descriptions of the two runs lie in the numbers of groups, and where their widths, which `tally` and `tallyMore` write
/// (`SORTED_SHADE`, `SORTED_HEAVY`).
const DESCRIBED: [u64; 2] = [128, 256];
const WIDTH: usize = std::mem::offset_of!(D3D12_DISPATCH_RAYS_DESC, Width);
/// Bytes of the buffer with all of that.
pub(super) const ORDERS: u64 = 512;

pub(super) struct Sorted {
    /// The first passes over the hits, and those over the heavy ones.
    objects: [ID3D12StateObject; 2],
    /// The two shader records, then the two descriptions but for their widths.
    table: ID3D12Resource,
    command: ID3D12CommandSignature,
}

fn asked() -> &'static str {
    static ASKED: OnceLock<String> = OnceLock::new();
    ASKED.get_or_init(|| std::env::var("LARP_PATH_SORT").map_or_else(|_| String::new(), |v| v.trim().to_ascii_lowercase()))
}

/// The compute programs have their turn in this frame, though the card can sort.
pub(crate) fn others_turn() -> bool {
    asked() == "turns" && frames::now() & 1 != 0
}

/// Whether this card really does it, and its driver takes such programs.
pub(super) fn sorts(device: &ID3D12Device) -> bool {
    /// `D3D12_FEATURE_D3D12_OPTIONS22`
    #[repr(C)]
    #[derive(Default)]
    struct Options22 {
        reorders: BOOL,
        offset_views: BOOL,
        most_groups: u32,
        most_mesh_groups: u32,
    }
    const OPTIONS22: D3D12_FEATURE = D3D12_FEATURE(65);
    if asked() == "0" {
        return false;
    }
    let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_9 };
    let mut options = Options22::default();
    // SAFETY: each query with its own structure and that one's size.
    unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut model).cast(), size_of_val(&model) as u32).is_ok()
            && model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_9.0
            && device.CheckFeatureSupport(OPTIONS22, (&raw mut options).cast(), size_of_val(&options) as u32).is_ok()
            && options.reorders.as_bool()
    }
}

fn library(size: Size, heavy: bool) -> &'static [u8] {
    match (size, heavy) {
        (Size::Usual, false) => include_bytes!("../../../shaders/paths/usual/shadeSorted.dxil"),
        (Size::Usual, true) => include_bytes!("../../../shaders/paths/usual/heavySorted.dxil"),
        (Size::Large, false) => include_bytes!("../../../shaders/paths/large/shadeSorted.dxil"),
        (Size::Large, true) => include_bytes!("../../../shaders/paths/large/heavySorted.dxil"),
    }
}

/// A pipeline with the one program of a library.
fn object(device: &ID3D12Device5, root: &ID3D12RootSignature, code: &[u8]) -> Result<ID3D12StateObject, String> {
    let library = D3D12_DXIL_LIBRARY_DESC {
        DXILLibrary: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
        ..Default::default()
    };
    let shader = D3D12_RAYTRACING_SHADER_CONFIG { MaxPayloadSizeInBytes: 4, MaxAttributeSizeInBytes: 8 };
    let pipeline = D3D12_RAYTRACING_PIPELINE_CONFIG { MaxTraceRecursionDepth: 1 };
    let mut global = D3D12_GLOBAL_ROOT_SIGNATURE { pGlobalRootSignature: ManuallyDrop::new(Some(root.clone())) };
    let parts = [
        D3D12_STATE_SUBOBJECT { Type: D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, pDesc: (&raw const library).cast() },
        D3D12_STATE_SUBOBJECT { Type: D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_SHADER_CONFIG, pDesc: (&raw const shader).cast() },
        D3D12_STATE_SUBOBJECT { Type: D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_PIPELINE_CONFIG, pDesc: (&raw const pipeline).cast() },
        D3D12_STATE_SUBOBJECT { Type: D3D12_STATE_SUBOBJECT_TYPE_GLOBAL_ROOT_SIGNATURE, pDesc: (&raw const global).cast() },
    ];
    let desc = D3D12_STATE_OBJECT_DESC { Type: D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, NumSubobjects: parts.len() as u32, pSubobjects: parts.as_ptr() };
    // SAFETY: descriptions on our stack, which live for the call.
    let made = unsafe { device.CreateStateObject(&desc) }.map_err(err("a sorted program"));
    // SAFETY: the object took its own reference; ours is given back.
    unsafe { ManuallyDrop::drop(&mut global.pGlobalRootSignature) };
    made
}

impl Sorted {
    /// None: this card does not put threads in order.
    pub(super) fn new(device: &ID3D12Device, root: &ID3D12RootSignature, size: Size) -> Option<Sorted> {
        if !sorts(device) {
            return None;
        }
        Sorted::made(device, root, size).inspect_err(|why| tracing::warn!(why, "path tracing: the card sorts, but not our rays")).ok()
    }

    pub(super) fn made(device: &ID3D12Device, root: &ID3D12RootSignature, size: Size) -> Result<Sorted, String> {
        const RECORD: usize = D3D12_RAYTRACING_SHADER_TABLE_BYTE_ALIGNMENT as usize;
        let rays: ID3D12Device5 = device.cast().map_err(err("the device is no ID3D12Device5"))?;
        let objects = [object(&rays, root, library(size, false))?, object(&rays, root, library(size, true))?];
        let table = upload(device, (2 * RECORD + 2 * WIDTH) as u64)?;
        let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_RAYS, ..Default::default() };
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: size_of::<D3D12_DISPATCH_RAYS_DESC>() as u32,
            NumArgumentDescs: 1,
            pArgumentDescs: &argument,
            NodeMask: 0,
        };
        let mut command: Option<ID3D12CommandSignature> = None;
        // SAFETY: a description on our stack; then writes inside of a buffer of ours that nobody reads yet.
        unsafe {
            device.CreateCommandSignature(&desc, None, &mut command).map_err(err("a command for rays"))?;
            let va = table.GetGPUVirtualAddress();
            let mut at = std::ptr::null_mut();
            table.Map(0, None, Some(&mut at)).map_err(err("the table of the sorted programs"))?;
            let at = at.cast::<u8>();
            for (i, object) in objects.iter().enumerate() {
                let properties: ID3D12StateObjectProperties = object.cast().map_err(err("a sorted program's properties"))?;
                let name = properties.GetShaderIdentifier(w!("shadeSorted")).cast::<u8>();
                if name.is_null() {
                    return Err("a sorted program without a name".into());
                }
                let name_bytes = D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES as usize;
                at.add(i * RECORD).copy_from_nonoverlapping(name, name_bytes);
                let whole = D3D12_DISPATCH_RAYS_DESC {
                    RayGenerationShaderRecord: D3D12_GPU_VIRTUAL_ADDRESS_RANGE { StartAddress: va + (i * RECORD) as u64, SizeInBytes: name_bytes as u64 },
                    ..Default::default()
                };
                at.add(2 * RECORD + i * WIDTH).copy_from_nonoverlapping((&raw const whole).cast::<u8>(), WIDTH);
            }
            table.Unmap(0, None);
        }
        Ok(Sorted { objects, table, command: command.ok_or("no command for rays")? })
    }

    /// Writes what is always the same of the two descriptions into the numbers of groups of this frame.
    ///
    /// # Safety
    /// The list is open, and nothing in it is at work with them.
    pub(super) unsafe fn describe(&self, list: &List, world: &World) {
        const COPIES: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
            SyncBefore: super::passes::OURS,
            SyncAfter: D3D12_BARRIER_SYNC_COPY,
            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_COPY_DEST,
        };
        const BACK: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COPY,
            SyncAfter: super::passes::OURS,
            AccessBefore: D3D12_BARRIER_ACCESS_COPY_DEST,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        };
        super::passes::put(list, &[COPIES]);
        for (i, to) in DESCRIBED.into_iter().enumerate() {
            let from = 2 * u64::from(D3D12_RAYTRACING_SHADER_TABLE_BYTE_ALIGNMENT) + (i * WIDTH) as u64;
            // SAFETY: the caller's; both ranges are inside of their buffers.
            unsafe { list.CopyBufferRegion(&world.orders[0].0, to, &self.table, from, WIDTH as u64) };
        }
        super::passes::put(list, &[BACK]);
    }

    /// Shades the hits, or the heavy ones: as many as were counted.
    ///
    /// # Safety
    /// The rays' root signature is set, and the widths were written in this list.
    pub(super) unsafe fn run(&self, list: &List, world: &World, heavy: bool) {
        // SAFETY: the caller's.
        unsafe {
            list.SetPipelineState1(&self.objects[usize::from(heavy)]);
            list.ExecuteIndirect(&self.command, 1, &world.orders[0].0, DESCRIBED[usize::from(heavy)]);
        }
    }
}

fn upload(device: &ID3D12Device, bytes: u64) -> Result<ID3D12Resource, String> {
    let properties = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a plain creation.
    unsafe { device.CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut made) }
        .map_err(err("the table of the sorted programs"))?;
    made.ok_or_else(|| "no table for the sorted programs".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_widths_are_where_the_programs_write_them() {
        assert_eq!((WIDTH, size_of::<D3D12_DISPATCH_RAYS_DESC>()), (88, 104));
        let text = include_str!("../../../shaders/paths/stages.hlsl");
        for (name, at) in [("SORTED_SHADE", DESCRIBED[0]), ("SORTED_HEAVY", DESCRIBED[1])] {
            assert!(text.contains(&format!("#define {name} ({at}u + {WIDTH}u)")), "{name}");
            assert!(at + size_of::<D3D12_DISPATCH_RAYS_DESC>() as u64 <= ORDERS);
        }
    }
}
