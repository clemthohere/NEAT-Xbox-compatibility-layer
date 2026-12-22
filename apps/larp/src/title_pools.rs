//! A pool of the title's own that stops it with an `int3` when it runs out. Title 1.0.2.1 only.
//!
//! - `LARP_POOL_FULL` (on by default; `0` leaves the trap): a take from an element pool (title+0xC32580) that finds
//!   the free list empty, or no storage behind it, runs into an `int3`. The take has another way out, for a key it
//!   does not know: it returns 0, and its four callers check for that. The trap becomes a jump there.
//!
//! The frame task graph's pool, the other one that stops the title, is `batch_contexts`'s.
//!
//! Adapted from larp-more-better v0.8.1 (`poolfull.rs`, GPL-3.0-or-later). Left out: the detour that only
//! counts empty takes.

/// `xor edi, edi; jmp` to the take's end with nothing, then the trap and the `xor edi, edi` behind it, which only
/// the trap leads to.
const TRAP_AT: usize = 0xC3_263B;
const TRAP: [u8; 10] = [0x31, 0xFF, 0xE9, 0xA6, 0x00, 0x00, 0x00, 0xCC, 0x31, 0xFF];
/// The trap as a jump to the first of those.
const NO_TRAP: [u8; 10] = [0x31, 0xFF, 0xE9, 0xA6, 0x00, 0x00, 0x00, 0xEB, 0xF7, 0xCC];

/// Places it in the image at `base`, if it is the build this is for. Call before the title runs.
pub fn install(hash: &str, base: usize) {
    if hash != larp_hle::native_actions::BUILD {
        return;
    }
    if crate::on_by_default("LARP_POOL_FULL") {
        // SAFETY: whole instructions of this exact image, compared first; no branch leads to the bytes behind the
        // trap, and no title code runs yet.
        match unsafe { larp_loader::patch(base + TRAP_AT, &TRAP, &NO_TRAP) } {
            Ok(()) => tracing::info!("pool take: a full pool gives nothing, no trap (LARP_POOL_FULL)"),
            Err(e) => tracing::warn!("pool take: the title's trap kept: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trap_becomes_a_jump_to_the_way_out() {
        let trap = TRAP.iter().position(|&b| b == 0xCC).unwrap();
        assert_eq!((&NO_TRAP[..trap], NO_TRAP[trap]), (&TRAP[..trap], 0xEB));
        assert_eq!(trap as i64 + 2 + i64::from(NO_TRAP[trap + 1] as i8), 0);
    }
}
