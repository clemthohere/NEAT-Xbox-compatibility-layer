//! Reflections traced at the size that is drawn, while ray reconstruction makes the picture.
//!
//! The engine has a table with a row for each quality of its traced light. Every row a console has traces reflections at half of each side, a
//! quarter of the rays, and makes them larger afterwards. Its own smoothing hides that; ray reconstruction, which gets the rays as they are, can
//! only smear it. So with it every row has the finest one's sizes.
//!
//! The engine reads the row where it makes its pictures anew, and only there may it change ([`anew`]): its pictures and its lists of squares are
//! made for one of the two sizes, and between two frames, or while one is recorded, they are in use. (A change where DLSS was asked for took the
//! lists away from a frame that was being recorded, which ended the program.) So a change of the player's first asks the engine for new pictures,
//! by the request its own settings raise. That is raised on the thread that draws, as it begins a frame ([`begins`]): it looks for the request
//! twice at the frame's end, and at the first time nobody builds the next frame yet.
//!
//! The size that is drawn itself, `upscaler_mode`, changes the same way: the engine asks for it only where it makes its pictures anew, and would go
//! on at the old one. So that is asked for here, too ([`DRAWN`]).
//!
//! What goes with it: at full size there is nothing to enlarge ([`ENLARGE`]); the engine frees two lists twice that are one there
//! ([`freeing`]); and a ray need not be looked for in the picture first, where only what is on the screen can be found ([`PICK`]).
//!
//! (From LarpSandwich's `larp-hle/src/rtultra.rs`: Fidelity and Foxhound's beer 0.13.0 and larp-rt-ultra; GPL-3.0-or-later.)
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};

use larp_game::hooks::Hooks;
use larp_loader::callhook::{Regs, hook_entry, swap_live};

use crate::render::dlss::{drawn, own_rays};

const ROWS: usize = 0x06B4_D760;
const ROW: usize = 0x100;
/// In a row: how often each side of the solid things', the water's and the glass's reflections is halved.
const HALVED: usize = 0x20;
/// The rows of the consoles; the finest one, behind them, is at full size as it is.
const CONSOLES: usize = 3;
/// The row that is in use.
const QUALITY: usize = 0x06B4_DEF4;
/// A byte: the reflections are to be made larger.
const ENLARGE: usize = 0x06B4_DF58;

/// The choice between the solid things' two first passes: `setae al` (the one that looks in the picture first, where that is good enough), and
/// `mov al, 0` (always the other).
const PICK: usize = 0x0359_2879;
const LOOKS_FIRST: [u8; 3] = [0x0F, 0x93, 0xC0];
const TRACES_ALL: [u8; 3] = [0xC6, 0xC0, 0x00];

/// The engine's functions that begin a frame of it, and that free what it has.
const FRAME: (usize, [u8; 6]) = (0x0022_AEE0, [0x56, 0x53, 0x48, 0x83, 0xEC, 0x28]);
const FREE: (usize, [u8; 16]) = (0x0358_D170, [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28]);
/// Three pointers each: the lists before and after the enlarging, and their views.
const LISTS: [(usize, usize); 2] = [(0x0876_E640, 0x0876_E680), (0x0876_E660, 0x0876_E6A0)];

/// Where the program is, once everything here is in place.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// The player wants every ray traced.
static ALL: AtomicBool = AtomicBool::new(true);
/// The rows are at full size.
static FULL: AtomicBool = AtomicBool::new(false);
/// What the engine's pictures were made for ([`drawn`]).
static DRAWN: AtomicU32 = AtomicU32::new(0);
static FREED: AtomicU32 = AtomicU32::new(0);
/// The engine's byte that asks for new pictures.
static REQUEST: AtomicUsize = AtomicUsize::new(0);
/// The engine's functions that begin a frame on the thread that draws, and that set the sizes of what is made anew, as they were.
static BEGINS: AtomicUsize = AtomicUsize::new(0);
static ANEW: AtomicUsize = AtomicUsize::new(0);

/// The engine's reflections are at full size now.
pub(crate) fn full() -> bool {
    FULL.load(Relaxed)
}

/// The player's choice: 0 the engine's way, else every ray traced.
pub(crate) fn ask(which: Option<f64>) {
    ALL.store(which != Some(0.0), Relaxed);
}

fn halved(full: bool) -> [i32; 3] {
    [i32::from(!full); 3]
}

/// Whether the rows are as the engine has them, or as this makes them.
///
/// # Safety
/// The table is at `base` + [`ROWS`].
unsafe fn known(base: usize) -> bool {
    // SAFETY: by contract.
    (0..CONSOLES).all(|row| matches!(unsafe { ((base + ROWS + row * ROW + HALVED) as *const [i32; 3]).read_volatile() }, [0, 0, 0] | [1, 1, 1]))
}

/// # Safety
/// As [`known`], and it is so.
unsafe fn write(base: usize, full: bool) {
    for row in 0..CONSOLES {
        // SAFETY: by contract; the engine's data.
        unsafe { ((base + ROWS + row * ROW + HALVED) as *mut [i32; 3]).write_volatile(halved(full)) };
    }
}

/// The size its reflections have from here on.
///
/// # Safety
/// As [`write`], and the engine is about to make its pictures anew, or has not begun.
unsafe fn size(base: usize, full: bool) {
    // SAFETY: by contract; nobody uses the rows or the lists now, and the engine makes its lists after this.
    unsafe {
        write(base, full);
        if !full {
            apart(base);
        }
    }
    if FULL.swap(full, Relaxed) != full {
        tracing::info!("reflections: {}", if full { "traced at the size that is drawn" } else { "at half of each side, the engine's own" });
    }
}

/// Whether the engine has to be asked for new pictures: they or its reflections are to have another size than those they were made for. Not before
/// it has made any, and not while the card's memory is full of those it gave up.
///
/// # Safety
/// The engine's pointers are at `base` + [`LISTS`].
unsafe fn asks(base: usize, wanted: bool, drawn: u32, given_up: u64) -> bool {
    let other = wanted != FULL.load(Relaxed) || drawn != DRAWN.load(Relaxed);
    // SAFETY: by contract; a pointer the engine sets where it makes the list.
    other && unsafe { ((base + LISTS[0].1) as *const u64).read_volatile() } != 0 && given_up < crate::settings::GIVEN_UP
}

/// The thread that draws begins a frame.
extern "system" fn begins(token: u64) -> u64 {
    let base = BASE.load(Relaxed);
    // SAFETY: the engine's own data, looked at in `install`; the byte is one its settings set to 1.
    unsafe {
        if base != 0 && asks(base, own_rays(), drawn(), crate::render::pictures_given_up()) {
            (REQUEST.load(Relaxed) as *mut u8).write_volatile(1);
        }
        // The engine's function, with its own argument.
        let original: extern "system" fn(u64) -> u64 = std::mem::transmute(BEGINS.load(Relaxed));
        original(token)
    }
}

/// The engine makes its pictures anew, for this or for anything else. This is the first of it that makes something; what reads the rows comes after.
extern "system" fn anew() {
    let base = BASE.load(Relaxed);
    // SAFETY: the engine's own data, looked at in `install`, where nothing is recorded or drawn; its function, as it was.
    unsafe {
        if base != 0 {
            size(base, own_rays());
            // (Before the engine asks for the size: a choice made in between is another change.)
            let now = drawn();
            if DRAWN.swap(now, Relaxed) != now {
                match f32::from_bits(now) {
                    0.0 => tracing::info!("the engine draws at the size of its own upscaler"),
                    scale => tracing::info!("the engine draws at {scale} of each side of the picture"),
                }
            }
        }
        let original: extern "system" fn() = std::mem::transmute(ANEW.load(Relaxed));
        original();
    }
}

/// # Safety
/// The table and what is behind it are at `base`.
unsafe fn enlarges(base: usize) -> bool {
    // SAFETY: by contract; a number the engine has just been using, and a row by it.
    unsafe {
        let row = ((base + QUALITY) as *const i32).read_volatile();
        !(0..=CONSOLES as i32).contains(&row) || ((base + ROWS + row as usize * ROW + HALVED) as *const i32).read_volatile() != 0
    }
}

unsafe extern "C" fn frame(_: *mut Regs) {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: the engine's byte, which only it reads, on the thread that begins its frame.
    unsafe {
        let enlarge = u8::from(enlarges(base));
        if ((base + ENLARGE) as *const u8).read_volatile() != enlarge {
            ((base + ENLARGE) as *mut u8).write_volatile(enlarge);
        }
    }
    static TRACED: AtomicBool = AtomicBool::new(false);
    let all = FULL.load(Relaxed) && ALL.load(Relaxed);
    if TRACED.swap(all, Relaxed) != all {
        let (old, new) = if all { (LOOKS_FIRST, TRACES_ALL) } else { (TRACES_ALL, LOOKS_FIRST) };
        // SAFETY: one instruction for another, stored at once.
        match unsafe { swap_live(base + PICK, &old, &new) } {
            Ok(()) => tracing::info!("reflections: {}", if all { "every ray is traced" } else { "looked for in the picture first" }),
            Err(why) => tracing::warn!("reflections: how rays are found stays as it is: {why:#}"),
        }
    }
}

unsafe extern "C" fn freeing(_: *mut Regs) {
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: the engine's own pointers, on the thread that frees them next.
    let once = unsafe { only_once(base) };
    if once > 0 && FREED.fetch_add(1, Relaxed) == 0 {
        tracing::info!("reflections: {once} of the engine's lists are freed once, not twice");
    }
}

/// The lists of squares before and after the enlarging are two again. At full size they are one, and the engine hands what a list was to whatever
/// makes it anew, which uses it again: they would stay one, each square written down twice in it, for both sizes. (Water was a grid of small
/// squares, black between them, from when ray reconstruction was switched off until the game was started again.)
///
/// # Safety
/// As [`only_once`].
unsafe fn apart(base: usize) {
    // SAFETY: by contract; the second of each pair still has what the first lets go of.
    let parted = unsafe { only_once(base) };
    if parted > 0 {
        tracing::info!("reflections: {parted} of the engine's lists that were one are made anew as two");
    }
}

/// Where both of a pair are the same, the first is nothing from here on.
///
/// # Safety
/// The engine's pointers are at `base` + [`LISTS`], and nobody else uses them now.
unsafe fn only_once(base: usize) -> u32 {
    let mut once = 0;
    for (before, after) in LISTS {
        for i in 0..3 {
            // SAFETY: by contract.
            unsafe {
                let first = (base + before + i * 8) as *mut u64;
                let there = first.read_volatile();
                if there != 0 && there == ((base + after + i * 8) as *const u64).read_volatile() {
                    first.write_volatile(0);
                    once += 1;
                }
            }
        }
    }
    once
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize, hooks: &'static Hooks) -> Result<(), String> {
    let mode = super::known(hooks.upscaler_mode, "where its pictures are made anew")?;
    let token = super::known(hooks.post_frame_token, "where a frame is begun")?;
    REQUEST.store(base + mode.reset_request, Relaxed);
    // SAFETY: by contract; everything is compared before anything is changed.
    unsafe {
        let pick = ((base + PICK) as *const [u8; 3]).read_unaligned();
        let enlarge = ((base + ENLARGE) as *const u8).read();
        if !known(base) || pick != LOOKS_FIRST || enlarge != 1 {
            return Err(format!("the engine: its reflections are others ({pick:02x?}, {enlarge})"));
        }
        hook_entry(base + FREE.0, &FREE.1, freeing).map_err(|e| format!("the engine: what frees its reflections: {e:#}"))?;
        hook_entry(base + FRAME.0, &FRAME.1, frame).map_err(|e| format!("the engine: its reflections' frame: {e:#}"))?;
        super::before(base, &mode.reset_sizes, anew as *const () as usize, &ANEW, "where its pictures are made anew")?;
        super::before(base, &token, begins as *const () as usize, &BEGINS, "where a frame is begun")?;
        size(base, own_rays());
    }
    DRAWN.store(drawn(), Relaxed);
    BASE.store(base, Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of a program's data that is used here, zeroed; the address its beginning would have.
    fn program() -> (Vec<u64>, usize) {
        let from = ROWS;
        let data = vec![0u64; (LISTS[1].1 + 0x40 - from) / 8];
        let base = (data.as_ptr() as usize).wrapping_sub(from);
        (data, base)
    }

    #[test]
    fn at_full_size_nothing_is_made_larger() {
        let (_data, base) = program();
        // SAFETY: all of it is in `_data`.
        unsafe {
            write(base, false);
            assert!(known(base));
            for row in 0..3 {
                ((base + QUALITY) as *mut i32).write(row);
                assert!(enlarges(base), "{row}");
            }
            // The finest row has it by itself.
            ((base + QUALITY) as *mut i32).write(3);
            assert!(!enlarges(base));
            write(base, true);
            assert!(known(base));
            for row in 0..=3 {
                ((base + QUALITY) as *mut i32).write(row);
                assert!(!enlarges(base), "{row}");
            }
            ((base + QUALITY) as *mut i32).write(7);
            assert!(enlarges(base));
            ((base + ROWS + HALVED) as *mut i32).write(2);
            assert!(!known(base));
        }
    }

    #[test]
    fn what_is_one_is_freed_once() {
        let (_data, base) = program();
        // SAFETY: all of it is in `_data`.
        unsafe {
            let put = |at: usize, v: u64| ((base + at) as *mut u64).write(v);
            let get = |at: usize| ((base + at) as *const u64).read();
            put(LISTS[0].0, 5);
            put(LISTS[0].1, 5);
            put(LISTS[1].0 + 8, 6);
            put(LISTS[1].1 + 8, 7);
            assert_eq!(only_once(base), 1);
            assert_eq!((get(LISTS[0].0), get(LISTS[0].1), get(LISTS[1].0 + 8), get(LISTS[1].1 + 8)), (0, 5, 6, 7));
            assert_eq!(only_once(base), 0);
        }
    }

    #[test]
    fn at_half_size_the_lists_are_two_again() {
        let (_data, base) = program();
        // SAFETY: all of it is in `_data`.
        unsafe {
            for (before, after) in LISTS {
                for i in 0..3 {
                    ((base + before + i * 8) as *mut u64).write(9 + i as u64);
                    ((base + after + i * 8) as *mut u64).write(9 + i as u64);
                }
            }
            apart(base);
            for (before, after) in LISTS {
                for i in 0..3 {
                    // (The engine makes a new one where there is nothing; what is behind the enlarging keeps its own.)
                    assert_eq!(((base + before + i * 8) as *const u64).read(), 0);
                    assert_eq!(((base + after + i * 8) as *const u64).read(), 9 + i as u64);
                }
            }
        }
    }

    #[test]
    fn a_change_waits_until_the_pictures_are_made_anew() {
        let (_data, base) = program();
        // SAFETY: all of it is in `_data`.
        unsafe {
            let list = |of: usize| (base + of) as *mut u64;
            size(base, true);
            // Before the engine has made anything there is nothing to ask for.
            let as_drawn = DRAWN.load(Relaxed);
            assert!(!asks(base, false, as_drawn, 0) && !asks(base, true, as_drawn + 1, 0));
            list(LISTS[0].0).write(5);
            list(LISTS[0].1).write(5);
            assert!(!asks(base, true, as_drawn, 0));
            assert!(asks(base, false, as_drawn, 0));
            assert!(!asks(base, false, as_drawn, crate::settings::GIVEN_UP));
            // Another size to draw at is asked for by itself.
            assert!(asks(base, true, as_drawn + 1, 0));
            assert!(!asks(base, true, as_drawn + 1, crate::settings::GIVEN_UP));
            // Asking changes nothing: the frame that is recorded has its lists and its sizes.
            assert_eq!(list(LISTS[0].0).read(), 5);
            assert_eq!(((base + ROWS + HALVED) as *const [i32; 3]).read(), [0; 3]);
            size(base, false);
            assert!(!asks(base, false, as_drawn, 0));
            assert!(asks(base, true, as_drawn, 0));
            assert_eq!((list(LISTS[0].0).read(), list(LISTS[0].1).read()), (0, 5));
            assert_eq!(((base + ROWS + HALVED) as *const [i32; 3]).read(), [1; 3]);
        }
    }

    #[test]
    fn the_players_choice_is_every_ray_unless_it_is_the_games_way() {
        ask(None);
        assert!(ALL.load(Relaxed));
        ask(Some(0.0));
        assert!(!ALL.load(Relaxed));
        ask(Some(1.0));
        assert!(ALL.load(Relaxed));
    }
}
