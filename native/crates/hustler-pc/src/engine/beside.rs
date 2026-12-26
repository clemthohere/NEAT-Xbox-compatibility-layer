//! What the engine computes beside its drawing, on the card's compute queues.
//!
//! The title has a pass or two for each of sixteen bits, and one number says which of them go to the compute queues: `0xDE4F`, all but
//! `0x20`, `0x80`, `0x100` and `0x2000` (`0x10` belongs to none). The passes of those four know the way there, with their waits, and only the number leaves
//! them out. It was found for the console's card, whose shader units have less to spare than an RTX card's while that sets up small triangles.
//!
//! It counts only while there are contexts for this work: with the title's own five recording threads, or if more of them share some
//! ([`super::beside_shared`]).
//!
//! `LARP_PC_BESIDE=<number>` (`0xFFFF`: all; `0`: none) is what holds instead. `beside=off` in `LARP_PC_TURNS` has none of them there for as long as a
//! turn lasts ([`super::turns`]).
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};

use crate::title::{get, put};

/// `mov eax, 0DE4Fh`, in the initializer that puts it down for the passes to ask.
const WHICH: usize = 0x01CA_31F0;
const TITLES: u16 = 0xDE4F;

/// Where the passes find it.
const ASKED: usize = 0x76B_8FE0;
/// Once a frame the engine puts down for the threads that draw it what it is then: the call of what does that, and what it calls.
const NOTES: (usize, [u8; 5]) = (0x3D9_5E49, [0xE8, 0xE2, 0x36, 0x89, 0xFE]);
const NOTES_TO: usize = 0x262_9530;

static BASE: AtomicUsize = AtomicUsize::new(0);
static OFF: AtomicBool = AtomicBool::new(false);
/// What it was before it was none.
static KEPT: AtomicU32 = AtomicU32::new(0);

/// Whether all of them are in the drawing's lists from the next frame on.
pub(super) fn turn_off(off: bool) {
    OFF.store(off, Relaxed);
}

/// What there is to be asked for, and what is kept of it, when all is to be off or not and the first is `asked`.
fn turned(off: bool, asked: u32, kept: u32) -> (u32, u32) {
    match (off, asked, kept) {
        (true, 0, _) | (false, _, 0) => (asked, kept),
        (true, ..) => (0, asked),
        (false, ..) => (kept, 0),
    }
}

/// In place of the engine's call: it changes only here, so that a frame is one or the other.
extern "system" fn notes() {
    let base = BASE.load(Acquire);
    // SAFETY: a number of the engine's, which this thread's code asks for and nobody else changes; and the function the call was to.
    unsafe {
        let (asked, kept) = turned(OFF.load(Relaxed), get(base + ASKED), KEPT.load(Relaxed));
        put(base + ASKED, asked);
        KEPT.store(kept, Relaxed);
        std::mem::transmute::<usize, extern "system" fn()>(base + NOTES_TO)();
    }
}

/// The instruction with this number.
fn takes(which: u16) -> [u8; 5] {
    let [low, high] = which.to_le_bytes();
    [0xB8, low, high, 0, 0]
}

/// A number as somebody wrote it, with `0x` or without.
fn number(text: &str) -> Option<u16> {
    let text = text.trim();
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(digits) => u16::from_str_radix(digits, 16).ok(),
        None => text.parse().ok(),
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) {
    if super::turns::turns_off_beside() {
        BASE.store(base, Release);
        // SAFETY: by contract; one call, compared first.
        if let Err(why) = unsafe { super::beside_shared::call(base, &NOTES, notes as *const () as usize) } {
            tracing::warn!("{why}; `beside=off` does nothing");
        }
    }
    let Ok(text) = std::env::var("LARP_PC_BESIDE") else { return };
    let Some(which) = number(&text) else {
        return tracing::warn!("the engine: LARP_PC_BESIDE={text} is not a number up to 0xFFFF; what is computed beside the drawing stays the title's");
    };
    // SAFETY: by contract; one whole instruction, compared first.
    match unsafe { super::change(base, WHICH, &takes(TITLES), &takes(which), "what is computed beside the drawing") } {
        Ok(()) => tracing::info!("the engine: computed beside the drawing, if there are contexts for it: {which:#06x} (LARP_PC_BESIDE; the title's is {TITLES:#06x})"),
        Err(why) => tracing::warn!("{why}; it stays the title's"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_asked_for_comes_back() {
        assert_eq!(turned(false, 0xDE4F, 0), (0xDE4F, 0));
        assert_eq!(turned(true, 0xDE4F, 0), (0, 0xDE4F));
        assert_eq!(turned(true, 0, 0xDE4F), (0, 0xDE4F));
        assert_eq!(turned(false, 0, 0xDE4F), (0xDE4F, 0));
    }

    #[test]
    fn a_number_goes_into_the_instruction_as_it_is_written() {
        assert_eq!(takes(TITLES), [0xB8, 0x4F, 0xDE, 0x00, 0x00]);
        assert_eq!(["0xFFFF", " 0Xde6f ", "0", "65535"].map(number), [Some(0xFFFF), Some(0xDE6F), Some(0), Some(0xFFFF)]);
        assert_eq!(["", "0x", "all", "0x10000", "-1"].map(number), [None; 5]);
    }
}
