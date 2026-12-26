//! How far trees are real ones for rays.
//!
//! The scene that rays go through has a tree twice: its model, and from some way off a stand-in, a card for the sun and a solid body of 576 triangles that
//! mirrors show ("Leaves in mirrors" in `docs/PC_RENDER.md`). The function that makes the list ([`super::ray_scene`]) chooses by two tests, both by the
//! distance from the camera, and none of the player's settings is in them:
//!
//! * a batch of trees as a whole: stand-ins where it looks smaller than 10 degrees, `way * tan(10°) > size`, so past 5.7 times its size;
//! * each tree: a stand-in past `far * max(1, scale)`, where `far` is a number of its kind. Drawing takes the same number, up to twice as far by the
//!   player's setting for trees; rays do not.
//!
//! So in a mirror a tree some 60 m away is a heap of flat pieces, though the picture itself may still have a real one there. Both tests read a constant.
//! Here they read two numbers of ours in its place, and a tree stays real so many times as far ([`TIMES`]).
//!
//! Nothing is in the scene past 38 times its size (`bvh_quality` medium and up), stand-in or not, so from 6.7 times on there are no stand-ins any more.
//! Real trees within some 150 m go through a grid of the engine's that keeps the largest of each 5 m by 5 m, and stand-ins do not: where trees stand
//! close, a small one can be gone that had a stand-in. Grass and bushes have none and are listed by the size alone, as before.
//!
//! `LARP_MIRROR_TREES=<times>`: 1 is the title's own. A scene's `set mirror_trees <times>` tries others while the game runs.
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};

use crate::title::get;

/// `vmulss xmm0, xmm0, [rsp+24Ch]`: the way to a batch, times the tangent of the 10 degrees.
const BATCH: usize = 0x0326_5CDA;
const BATCH_IS: [u8; 9] = [0xC5, 0xFA, 0x59, 0x84, 0x24, 0x4C, 0x02, 0x00, 0x00];
/// `vmovss xmm2, [rip+..]`: the least a tree's scale counts for, 1.
const TREE: usize = 0x0326_49B9;
const TREE_IS: [u8; 8] = [0xC5, 0xFA, 0x10, 0x15, 0x17, 0x25, 0xD6, 0x02];
/// Both as we have them, up to where their number is: `vmulss xmm0, xmm0, [rip+..]` and `vmovss xmm2, [rip+..]`.
const BATCH_OURS: [u8; 4] = [0xC5, 0xFA, 0x59, 0x05];
const TREE_OURS: [u8; 4] = [0xC5, 0xFA, 0x10, 0x15];
const NOP: u8 = 0x90;

/// The kinds of trees that have stand-ins: how many, where they are, the size of one, and in it how far its trees are real.
const KINDS: (usize, usize) = (0x0767_65A4, 0x0767_65A8);
const KIND: usize = 0xE0;
const FAR: usize = 0x58;
/// More are no such list.
const MOST: u32 = 1 << 12;

/// So many times as far as in the title. (In a window of the motel twice left one flat piece of a stand-in; four times and eight had real trees only, and looked
/// the same. No frame got slower: the card worked 32.0 ms as the title has it, then 30.2, 28.9 and 28.8.)
const TIMES: f32 = 4.0;
const FARTHEST: f32 = 16.0;

/// The two numbers the engine's code reads: for a batch, for a tree. 0: they are not in place.
static NUMBERS: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);
/// What holds outside of scenes, an `f32`'s bits.
static ASKED: AtomicU32 = AtomicU32::new(0);

/// `8` bytes of an instruction at `at` that reads its number `to`.
fn reads(ours: [u8; 4], at: usize, to: usize) -> Option<[u8; 8]> {
    let away = i32::try_from(to as i64 - (at as i64 + 8)).ok()?;
    let mut new = [0; 8];
    new[..4].copy_from_slice(&ours);
    new[4..].copy_from_slice(&away.to_le_bytes());
    Some(new)
}

/// The two numbers for so many times as far.
fn numbers(times: f32) -> [f32; 2] {
    [10f32.to_radians().tan() / times, times]
}

/// So many times, as somebody wrote it.
pub(crate) fn times(value: &str) -> Result<f32, String> {
    value.trim().parse().ok().filter(|n| (1.0..=FARTHEST).contains(n)).ok_or_else(|| format!("it is a number from 1 to {FARTHEST}"))
}

fn take(times: f32) {
    let at = NUMBERS.load(Acquire);
    if at != 0 {
        for (i, number) in numbers(times).into_iter().enumerate() {
            // SAFETY: two numbers of ours that nobody frees; the engine's threads read each whole.
            unsafe { &*((at + 4 * i) as *const AtomicU32) }.store(number.to_bits(), Release);
        }
    }
}

/// A scene's `set mirror_trees`; `default` is what holds in play.
pub(crate) fn try_out(value: &str) -> Result<(), String> {
    let asked = f32::from_bits(ASKED.load(Relaxed));
    let times = if value.trim() == "default" { asked } else { times(value)? };
    if NUMBERS.load(Acquire) == 0 {
        return Err("the engine has its own".into());
    }
    take(times);
    tracing::info!("mirrors: trees are real {times} times as far as in the title");
    Ok(())
}

/// How far the title has them real, for the log: once, as soon as its list is there.
pub(crate) fn line() -> Option<String> {
    static SAID: AtomicBool = AtomicBool::new(false);
    let base = BASE.load(Acquire);
    if base == 0 || SAID.load(Relaxed) {
        return None;
    }
    // SAFETY: two of the engine's variables, and its list as long as it says, made while the game loads and kept.
    let mut far: Vec<f32> = unsafe {
        let (count, kinds) = (get::<u32>(base + KINDS.0), get::<usize>(base + KINDS.1));
        if count == 0 || count > MOST || kinds == 0 {
            return None;
        }
        (0..count as usize).map(|i| get(kinds + KIND * i + FAR)).collect()
    };
    SAID.store(true, Relaxed);
    far.sort_by(f32::total_cmp);
    let at = |part: usize| far[(far.len() - 1) * part / 4];
    Some(format!(
        "mirrors: {} kinds of trees have stand-ins, in the title from {:.0} m on at the least, {:.0}, {:.0} and {:.0} m for a quarter, half and three quarters of them, {:.0} at the most",
        far.len(),
        at(0),
        at(1),
        at(2),
        at(3),
        at(4)
    ))
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) {
    let asked = match std::env::var("LARP_MIRROR_TREES").map(|v| times(&v)) {
        Ok(Ok(times)) => times,
        Ok(Err(why)) => {
            tracing::warn!("mirrors: LARP_MIRROR_TREES: {why}");
            TIMES
        }
        Err(_) => TIMES,
    };
    ASKED.store(asked.to_bits(), Relaxed);
    // SAFETY: by contract; both are whole instructions, compared first, and ours have the same registers and flags.
    match unsafe { put(base) } {
        Ok(at) => {
            NUMBERS.store(at, Release);
            BASE.store(base, Release);
            tracing::info!("mirrors: trees are real {asked} times as far as in the title (LARP_MIRROR_TREES)");
        }
        Err(why) => tracing::warn!("mirrors: far trees stay as the title has them: {why}"),
    }
}

/// Has the engine read numbers of ours. Where they are.
///
/// # Safety
/// As [`install`]; what holds is known.
unsafe fn put(base: usize) -> Result<usize, String> {
    // SAFETY: by contract.
    let (batch, tree) = unsafe { (get::<[u8; 9]>(base + BATCH), get::<[u8; 8]>(base + TREE)) };
    if batch != BATCH_IS || tree != TREE_IS {
        return Err(format!("its code is another ({batch:02x?}, {tree:02x?})"));
    }
    let at = larp_loader::near_data(base + TREE, 8).map_err(|e| e.to_string())?;
    let too_far = || "no room near its code".to_string();
    let for_a_batch = reads(BATCH_OURS, base + BATCH, at).ok_or_else(too_far)?;
    let for_a_tree = reads(TREE_OURS, base + TREE, at + 4).ok_or_else(too_far)?;
    let mut nine = [NOP; 9];
    nine[..8].copy_from_slice(&for_a_batch);
    // SAFETY: by contract; the numbers are there before anything reads them. (Should the second fail, the first alone reads what the title's does.)
    unsafe {
        for (i, number) in numbers(f32::from_bits(ASKED.load(Relaxed))).into_iter().enumerate() {
            ((at + 4 * i) as *mut f32).write(number);
        }
        larp_loader::patch(base + TREE, &TREE_IS, &for_a_tree).map_err(|e| e.to_string())?;
        larp_loader::patch(base + BATCH, &BATCH_IS, &nine).map_err(|e| e.to_string())?;
    }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instruction_reads_the_number_it_is_given() {
        // The title's own, made by the same rule from where its 1 is.
        assert_eq!(reads(TREE_OURS, TREE, 0x05FC_6ED8), Some(TREE_IS));
        assert_eq!(reads(BATCH_OURS, 0x1000, 0x1000), Some([0xC5, 0xFA, 0x59, 0x05, 0xF8, 0xFF, 0xFF, 0xFF]));
        assert_eq!(reads(BATCH_OURS, 0, 1 << 32), None);
    }

    #[test]
    fn once_as_far_is_the_titles_own() {
        let [batch, tree] = numbers(1.0);
        assert!((batch - 0.176_327).abs() < 1e-6 && tree == 1.0);
        let [twice, _] = numbers(2.0);
        assert!((1.0 / twice - 11.3426).abs() < 1e-3);
    }

    #[test]
    fn what_somebody_wrote() {
        assert_eq!(times(" 2.5 "), Ok(2.5));
        for no in ["", "0", "0.5", "17", "NaN", "far"] {
            assert!(times(no).is_err(), "{no}");
        }
    }
}
