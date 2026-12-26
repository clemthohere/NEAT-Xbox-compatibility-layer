//! What the engine computes beside its drawing, on the card's compute queues.
//!
//! The title has a pass or two for each of sixteen bits, and one number says which of them go to the compute queues: `0xDE4F`, all but
//! `0x20`, `0x80`, `0x100` and `0x2000` (`0x10` belongs to none). The passes of those four know the way there, with their waits, and only the number leaves
//! them out. It was found for the console's card, whose shader units have less to spare than an RTX card's while that sets up small triangles.
//!
//! It counts only while there are contexts for this work: with the title's own five recording threads, or if more of them share some
//! ([`super::beside_shared`]).
//!
//! `LARP_PC_BESIDE=<number>` (`0xFFFF`: all; `0`: none) is what holds instead.

/// `mov eax, 0DE4Fh`, in the initializer that puts it down for the passes to ask.
const WHICH: usize = 0x01CA_31F0;
const TITLES: u16 = 0xDE4F;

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
    fn a_number_goes_into_the_instruction_as_it_is_written() {
        assert_eq!(takes(TITLES), [0xB8, 0x4F, 0xDE, 0x00, 0x00]);
        assert_eq!(["0xFFFF", " 0Xde6f ", "0", "65535"].map(number), [Some(0xFFFF), Some(0xDE6F), Some(0), Some(0xFFFF)]);
        assert_eq!(["", "0x", "all", "0x10000", "-1"].map(number), [None; 5]);
    }
}
