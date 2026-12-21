//! Two of the title's own pools that stop it with an `int3` when they run out. Title 1.0.2.1 only.
//!
//! - `LARP_POOL_FULL` (on by default; `0` leaves the trap): a take from an element pool (title+0xC32580) that finds
//!   the free list empty, or no storage behind it, runs into an `int3`. The take has another way out, for a key it
//!   does not know: it returns 0, and its four callers check for that. The trap becomes a jump there.
//! - `LARP_JOBPOOL_SCALE` (1 to 64, 4 unless set; `1`, `0` or `off` is the title's own): the frame task graph takes
//!   a context for every batch of a parallel loop and gives it back when the batch's last job is done. With none
//!   left the title stops, which a machine short of CPU gets to when batches start faster than they end. The pool
//!   is made with this many times the contexts. One is 9660h bytes; the pool takes address space for them all at
//!   once, and memory as they are used.
//!
//! Adapted from larp-more-better v0.8.1 (`poolfull.rs`, `jobpool.rs`, GPL-3.0-or-later). Left out: the detour that
//! only counts empty takes, and the thread that reads the pool every 2 ms.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// `xor edi, edi; jmp` to the take's end with nothing, then the trap and the `xor edi, edi` behind it, which only
/// the trap leads to.
const TRAP_AT: usize = 0xC3_263B;
const TRAP: [u8; 10] = [0x31, 0xFF, 0xE9, 0xA6, 0x00, 0x00, 0x00, 0xCC, 0x31, 0xFF];
/// The trap as a jump to the first of those.
const NO_TRAP: [u8; 10] = [0x31, 0xFF, 0xE9, 0xA6, 0x00, 0x00, 0x00, 0xEB, 0xF7, 0xCC];

/// The one call that asks for the context pool's size, in the pool's maker, and the title's look-up of any pool's
/// size, `(table, buckets, hash, default) -> elements`.
const SIZE_AT: usize = 0x5AD_A160;
const SIZE_CALL: [u8; 5] = [0xE8, 0xDB, 0x4D, 0x5F, 0xFF];
const LOOK_UP: usize = 0x50C_EF40;
const CONTEXT_BYTES: u64 = 0x9660;
/// The most contexts asked for: 150 MiB of them.
const MOST: u32 = 4096;

static LOOK_UP_AT: AtomicUsize = AtomicUsize::new(0);
static SCALE: AtomicU32 = AtomicU32::new(1);

/// `LARP_JOBPOOL_SCALE`.
fn scale(value: Option<&str>) -> u32 {
    match value.map(str::trim) {
        None | Some("") => 4,
        Some(v) if v.eq_ignore_ascii_case("off") => 1,
        Some(v) => v.parse::<u32>().map_or_else(
            |_| {
                tracing::warn!("job pool: LARP_JOBPOOL_SCALE={v} is not a number; the title's size is kept");
                1
            },
            |n| n.clamp(1, 64),
        ),
    }
}

/// `count` contexts, `scale` times: at most [`MOST`], and never under the title's.
fn scaled(count: u32, scale: u32) -> u32 {
    count.saturating_mul(scale).min(MOST).max(count)
}

extern "system" fn size(table: usize, buckets: u32, hash: u32, default: u32) -> u32 {
    // SAFETY: the function the call named, with its own arguments.
    let look_up: extern "system" fn(usize, u32, u32, u32) -> u32 =
        unsafe { std::mem::transmute(LOOK_UP_AT.load(Ordering::Relaxed)) };
    let count = look_up(table, buckets, hash, default);
    let made = scaled(count, SCALE.load(Ordering::Relaxed));
    tracing::info!(
        "job pool: {made} contexts, the title's {count} (LARP_JOBPOOL_SCALE), {} KiB each",
        CONTEXT_BYTES >> 10
    );
    made
}

/// Places both in the image at `base`, if it is the build they are for. Call before the title runs.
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
    let scale = scale(std::env::var("LARP_JOBPOOL_SCALE").ok().as_deref());
    if scale > 1 {
        LOOK_UP_AT.store(base + LOOK_UP, Ordering::Relaxed);
        SCALE.store(scale, Ordering::Relaxed);
        // SAFETY: a call of this exact image, compared first, to a function of the hook's signature; no title code
        // runs yet.
        if let Err(e) = unsafe { larp_loader::call_site(base + SIZE_AT, &SIZE_CALL, size as *const () as usize) } {
            tracing::warn!("job pool: the title's size kept: {e}");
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

    #[test]
    fn the_size_call_names_the_look_up() {
        let by = i32::from_le_bytes(SIZE_CALL[1..].try_into().unwrap());
        assert_eq!((SIZE_AT as i64 + 5 + i64::from(by)) as usize, LOOK_UP);
    }

    #[test]
    fn the_scale_is_bounded_and_off_is_the_titles() {
        assert_eq!([None, Some(""), Some("8"), Some("1000")].map(scale), [4, 4, 8, 64]);
        assert_eq!([Some("0"), Some("1"), Some("off"), Some("many")].map(scale), [1; 4]);
        assert_eq!(scaled(64, 4), 256);
        assert_eq!(scaled(64, 1), 64);
        assert_eq!(scaled(2000, 4), MOST);
        assert_eq!(scaled(5000, 4), 5000);
        // The title sizes the pool in 32 bits and links its elements in 17, with 1FFFEh for the end.
        assert!(u64::from(MOST) * CONTEXT_BYTES <= u64::from(u32::MAX) && MOST < 0x1_FFFE);
    }
}
