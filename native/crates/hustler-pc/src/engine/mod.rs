//! What is changed in the engine itself, apart from the functions that reached for the console (those are [`crate::render`]'s, [`crate::system`]'s
//! and the sound's): mistakes of its own that a PC brings out, sizes it has for one screen only, and what the player's settings ask of it.
//!
//! All of it is of one build of the game. Every change compares the bytes it replaces first; one that does not fit stops the start, for then the
//! program is not the one these tables are of.
use std::sync::atomic::AtomicUsize;

use larp_game::hooks::{Function, Hooks};

mod batch_contexts;
mod beside;
pub(crate) mod beside_shared;
pub mod budget;
pub mod crowds;
pub mod effects;
pub mod exit_game;
pub mod first_person;
mod hair;
pub(crate) mod job_trace;
pub(crate) mod jobs;
pub(crate) mod mirror_trees;
mod occlusion;
pub(crate) mod order;
pub mod rain;
mod rain_range;
mod ranges;
pub(crate) mod ray_scene;
mod record_room;
mod record_sets;
pub(crate) mod reflections;
mod small;
mod tables;
mod textures;
pub mod threads;
pub(crate) mod timecycle;
mod title_pools;
pub(crate) mod turns;
pub mod view_angle;
mod water_order;
pub(crate) mod weather;
pub(crate) mod wet_ground;

pub use small::leave_out_levels;

/// Where the engine has its functions and data.
pub fn places() -> Result<&'static Hooks, String> {
    larp_game::hooks::hooks(crate::title::BUILD).ok_or_else(|| "the engine: no table for this build of the game".into())
}

/// What a table must have for this build.
fn known<T>(entry: Option<T>, what: &str) -> Result<T, String> {
    entry.ok_or_else(|| format!("the engine: {what} is not in the table for this build"))
}

/// Puts `ours` before a function of the engine's, which can be called through `original` from then on.
///
/// # Safety
/// `f` is of the program mapped at `base`, of which nothing runs yet, and `ours` has the function's signature.
unsafe fn before(base: usize, f: &Function, ours: usize, original: &AtomicUsize, what: &str) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, original) }.map_err(|e| format!("the engine: {what} at +{:#x}: {e}", f.rva))
}

/// Changes some bytes of the engine's code.
///
/// # Safety
/// `rva` is in the program mapped at `base`, and nobody runs that code now.
unsafe fn change(base: usize, rva: usize, old: &[u8], new: &[u8], what: &str) -> Result<(), String> {
    // SAFETY: by contract; the bytes are compared.
    unsafe { larp_loader::patch(base + rva, old, new) }.map_err(|e| format!("the engine: {what} at +{rva:#x}: {e}"))
}

/// Whether a switch is on: it is unless the environment says `0`, `off`, `false` or `no`.
fn on_unless_off(name: &str) -> bool {
    !std::env::var(name).is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

/// How many bytes the program mapped at `base` takes, by its own headers.
///
/// # Safety
/// A program is mapped at `base`.
unsafe fn image_bytes(base: usize) -> usize {
    use crate::title::get;
    // SAFETY: the headers of a mapped program: where its second one begins, and in that one the size of the whole.
    unsafe { get::<u32>(base + get::<u32>(base + 0x3C) as usize + 0x50) as usize }
}

/// The calling thread's block of the program's thread-local data (nought: it has none).
pub(crate) fn thread_block() -> usize {
    let array: usize;
    // SAFETY: the thread's own pointer to its array of blocks.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    match larp_loader::title_tls_index() {
        // SAFETY: the array has a place for every module with such data.
        Some(slot) if array != 0 => unsafe { ((array + slot as usize * 8) as *const usize).read() },
        _ => 0,
    }
}

/// Puts all of them in place.
///
/// # Safety
/// The program of this build ([`crate::title::BUILD`]) is mapped at `base` and nothing of it runs yet; the settings are loaded.
pub unsafe fn install(base: usize) -> Result<(), String> {
    let hooks = places()?;
    // SAFETY: by contract.
    unsafe {
        ranges::install(base, hooks)?;
        tables::install(base, hooks)?;
        textures::install(base)?;
        small::install(base, hooks)?;
        reflections::install(base, hooks)?;
        turns::install();
        jobs::install(base)?;
        job_trace::install(base)?;
        order::install(base, hooks)?;
        ray_scene::install(base)?;
        effects::install(base)?;
        first_person::install(base, hooks)?;
        view_angle::install(base)?;
        crowds::install(base, hooks)?;
        rain_range::install(base, hooks)?;
        // (Exit Game. Optional and on unless asked off in the settings: it steps aside for its standalone mod when that mod, loaded from
        // bin\mods first, has already done the same change, and it does not stop the start when this build's code is not as expected.)
        exit_game::install(base)?;
        // (From the layer's own side of NEAT: mistakes of the engine's that crash it or show in the picture, and its test of what is hidden in wider
        // instructions. Each has a switch, and none stops the start: where the code is not as expected the engine's own stays, and the log says so.)
        record_room::install(base);
        record_sets::install(base);
        batch_contexts::install(base);
        title_pools::install(base);
        hair::install(base);
        mirror_trees::install(base);
        beside::install(base);
        occlusion::install(base);
        water_order::install(base, image_bytes(base));
    }
    // (Both are on unless `LARP_WEATHER_FIX=0`, `LARP_RAIN_FIX=0` or the setting `rain_fix` say otherwise.)
    weather::install(base);
    rain::install(base, weather::installed());
    tracing::info!("the engine: every change is in place");
    Ok(())
}
