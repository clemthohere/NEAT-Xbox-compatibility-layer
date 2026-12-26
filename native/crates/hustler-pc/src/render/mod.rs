//! The renderer: what draws the game's frame (`docs/PC_RENDER.md`).
//!
//! The engine's own graphics functions are replaced as a whole: what they would have written as console commands is read from the
//! engine's state and recorded into D3D12 command lists of ours. No console command, table or descriptor is made or read on the way.
//!
//! * [`desc`]: a pipeline as the engine describes it (programs by hash, fixed-function state).
//! * [`plan`]: what a pipeline of ours wants set before a draw or dispatch, in root parameter order.
//! * [`pack`]: the finished PC programs and their binding data ([`bindings`]). [`rootsig`]: a pipeline's root signature and its plan, made
//!   of that data. [`pipelines`]: all of it for a description, and the pipeline state from a thread of its own ([`values`] and [`joined`]: which
//!   programs fit each other; [`formats`]: the engine's formats as the card has them). [`programs`]: the engine's pipeline objects.
//! * [`card`]: which card, and its device. [`space`]: the title's memory on the card, [`buffers`]: what the engine puts into it. [`textures`], [`targets`], [`views`]: what is
//!   drawn into and read from. [`files`]: the textures of the game's files. [`rays`]: the structures rays are traced through.
//! * [`device`]: what the engine takes for the console's device; [`objects`], [`resources`], [`samplers`]: what that gives it; [`sizes`], [`pace`],
//!   [`met`]: what it answers and hears.
//! * [`engine`]: what is read of the engine's state. [`recorder`]: draws, dispatches, clears, copies and queries, made of it; [`layouts`]: the
//!   barriers between them. [`submit`]: the lists on the card's queues. [`present`]: the end of a frame. [`screen`]: the window.
//! * [`hooks`]: the engine's functions that all this takes the place of, [`asked`]: what its processor can read of what the card wrote, [`on256`]: numbers changed in others; [`start`]: how it gets there. [`sheet`]: what is in our textures,
//!   [`listing`]: what was drawn, [`crash`]: what the card was at when it stopped, [`driver`]: what the driver does about pipelines.
//! * [`ngx`]: NVIDIA's NGX loaded, and asked whether DLSS Super Resolution is there. [`dlss`]: DLSS in the title's FidelityFX pass.
//!   [`hlsl`]: HLSL compiled at run time, for DLSS Ray Reconstruction's guide decode ([`rrdecode`]) and mask combine
//!   ([`rrmask`]) passes, which have no precompiled program beside them.
//! * [`reflex`]: NVIDIA Reflex (the driver's low latency mode) through NVAPI, where the driver has it. [`skodar`]: DLSS frame
//!   generation through NVIDIA Streamline and its proxy swap chain, where the player asked for it at the start.
mod ahead;
mod asked;
pub mod bindings;
pub(crate) mod buffers;
mod cached;
mod card;
pub(crate) mod clock;
pub(crate) mod compiled;
mod copies;
mod crash;
mod driver;
mod driver_profile;
pub(crate) mod created;
pub mod desc;
mod device;
pub mod formats;
pub mod joined;
pub mod pack;
mod parts;
pub(crate) mod paths;
pub mod pipelines;
pub mod plan;
pub(crate) mod pool;
pub mod rootsig;
pub mod values;
pub(crate) mod decode;
pub(crate) mod dlss;
pub(crate) mod hlsl;
pub(crate) mod rrdecode;
pub(crate) mod rrhit;
pub(crate) mod rrmask;
mod ends;
pub(crate) mod engine;
mod fast;
mod field;
mod finished;
mod given_back;
pub(crate) mod files;
mod files_card;
mod files_tiles;
pub mod frames;
pub(crate) mod handles;
pub mod hdr;
mod hooks;
pub(crate) mod kept;
pub(crate) mod labels;
mod layouts;
pub(crate) mod libraries;
pub(crate) mod mapper;
pub mod meshtrim;
mod met;
mod micromaps;
mod micromaps_bake;
mod micromaps_work;
pub(crate) mod mirror_leaves;
pub(crate) mod ngx;
mod objects;
mod overlap;
mod on256;
mod pace;
pub mod pictures;
mod present;
mod listing;
mod looks;
mod screen;
mod sheet;
pub(crate) mod places;
mod prepare;
mod queued;
pub(crate) mod programs;
pub(crate) mod rays;
pub(crate) mod read_back;
pub(crate) mod recorder;
pub(crate) mod reflex;
mod raw_shadows;
mod rectangles;
pub(crate) mod records;
pub(crate) mod resources;
mod rings;
mod sampler_places;
mod samplers;
mod sizes;
pub(crate) mod sharpen;
pub(crate) mod skodar;
pub(crate) mod xess;
pub(crate) mod slow;
pub(crate) mod space;
mod start;
mod stock;
pub(crate) mod submit;
pub(crate) mod targets;
pub(crate) mod textures;
mod tape;
pub mod through;
mod tickpace;
mod tokens;
mod trial;
mod turns;
mod written;
pub(crate) mod views;
mod waits;
#[cfg(test)]
pub(crate) mod testgpu;
#[cfg(test)]
mod barriers_cost;

pub(crate) use files::Landing;
pub(crate) use layouts::{wait, wait_by};
pub(crate) use waits::{go_old, old_by};
pub use driver_profile::{Room, room_for};
pub use prepare::{compile_everything, only_compiles};
pub use start::{Places, install};

/// Makes the device this renderer draws with. An error says what the PC's cards lack. Call once, before anything else asks for a device.
pub fn card() -> Result<(), String> {
    card::make().map_err(|e| format!("PC renderer: {e}"))
}

/// Wants pictures of everything this renderer draws into, at the end of the next frame: files whose names begin with `path`.
pub fn contact_sheet(path: &std::path::Path) {
    sheet::ask(path);
}

/// Whether a contact sheet that was asked for is not written yet.
pub(crate) fn contact_sheet_under_way() -> bool {
    sheet::under_way()
}

/// What the picture's detail comes from, for the log: the last pictures as DLSS got them, and how fine the textures are read.
pub(crate) fn detail() -> String {
    format!("{}; the engine's samplers by what is added to their level: {}", dlss::lately(), samplers::added())
}

/// How many of the engine's pipelines are asked for and not made yet.
pub fn pipelines_waiting() -> u64 {
    hooks::pipelines_waiting()
}

/// Whether the title is held at its frontend until the queued pipelines are made (`hooks`): it gets
/// no input meanwhile, and its tick waits. Off with `LARP_PIPELINE_DEMAND_ONLY=1`.
pub(crate) fn holding_input() -> bool {
    hooks::holding_input()
}

/// How many bytes of the card's memory are in pictures that the engine gave up and that are not gone yet.
pub(crate) fn pictures_given_up() -> u64 {
    hooks::pictures_given_up()
}

/// How many bytes of memory the card has (0: there is no card yet).
pub(crate) fn card_memory() -> u64 {
    card::get().map_or(0, |card| card.memory)
}

/// What the game has of the card's memory, and what Windows gives it.
pub(crate) fn card_memory_used() -> Option<[u64; 2]> {
    card::memory_used()
}

/// How busy the card is, in percent, if its driver says so.
pub(crate) fn card_busy() -> Option<f32> {
    driver_profile::busy()
}

/// Where so many bytes of the game's files go that somebody wants at this address.
pub(crate) fn landing(at: usize, bytes: usize) -> Landing {
    handles::files().map_or(Landing::There, |files| files.landing(at, bytes))
}

/// They are there, or (`ok`) will not come.
pub(crate) fn landed(landing: Landing, bytes: usize, ok: bool) {
    if let (Landing::Texture(buffer, from), Some(files)) = (landing, handles::files()) {
        files.bytes_landed(&buffer, from, bytes, ok);
    }
}

/// Streamed memory goes back to its pool, and others get it: nothing of it may be seen any more.
pub(crate) fn memory_goes(address: usize, bytes: usize) {
    hooks::streamed_out(address, bytes);
}
