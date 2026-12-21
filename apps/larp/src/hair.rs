//! Hair takes the sun's hair shadows at the title's Low ray-traced shadow setting too (`LARP_HAIR_TILE_SHADOWS`, on
//! by default; `0` leaves the title as it is). Title 1.0.2.1 only.
//!
//! The sun's tiled shadows send a tile to the hair programs (`CS_ShadowRenderTiledMiscHair*`) only where the title
//! listed a box of type 4, and it lists one around a character's hair (title+0x3b14b9) only with bit 28 of the
//! hair's draw flags. That bit comes from three bytes set at boot, and only where `rt_local_shadows` is above Low,
//! which is what the layer holds it at. Without the box the hair's tiles go through the plain alpha program, and hair
//! lit from behind or from the side glows through its whole volume.
//!
//! Here the bit is always set. The three bytes stay, so the lamps' own ray-traced shadows do not change, and the
//! list of boxes drops what it has no room for (title+0x516e2d0).
//!
//! Adapted from larp-more-better v0.8.1 (`hair.rs`, GPL-3.0-or-later).

/// `cmp byte [..], 0; je +1Ah; mov cl, [..]`, then the rest of the bit's making, `mov eax, [rbp-10h]; ..; shl ecx,
/// 1Ch; jmp +5`. Both ways meet at title+0x3b10cd with the flags in `eax` and the bit in `ecx`.
const AT: usize = 0x3B_10A5;
const TITLE: [u8; 35] = [
    0x80, 0x3D, 0x34, 0x9A, 0x9C, 0x08, 0x00, 0x74, 0x1A, 0x8A, 0x0D, 0x75, 0x8B, 0x9A, 0x08, 0x0A, 0x0D, 0x6E, 0x8B,
    0x9A, 0x08, 0x8B, 0x45, 0xF0, 0x0F, 0xB6, 0xC9, 0x83, 0xE1, 0x01, 0xC1, 0xE1, 0x1C, 0xEB, 0x05,
];
/// `mov eax, [rbp-10h]; mov ecx, 10000000h; jmp +1Eh; nop` over the first three of those instructions.
const ALWAYS: [u8; 15] = [0x8B, 0x45, 0xF0, 0xB9, 0x00, 0x00, 0x00, 0x10, 0xEB, 0x1E, 0x0F, 0x1F, 0x44, 0x00, 0x00];

/// Sets the bit in the image at `base`, if it is the build this is for. Call before the title runs.
pub fn install(hash: &str, base: usize) {
    if hash != larp_hle::native_actions::BUILD || !crate::on_by_default("LARP_HAIR_TILE_SHADOWS") {
        return;
    }
    let mut new = TITLE;
    new[..ALWAYS.len()].copy_from_slice(&ALWAYS);
    // SAFETY: whole instructions of this exact image, compared first, entered only at their first; the new ones
    // leave in `eax` and `ecx` what the old did and jump to where those end; no title code runs yet.
    match unsafe { larp_loader::patch(base + AT, &TITLE, &new) } {
        Ok(()) => tracing::info!("hair: the sun's hair shadows at every shadow setting (LARP_HAIR_TILE_SHADOWS)"),
        Err(e) => tracing::warn!("hair: the title's shadows kept: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_code_covers_whole_instructions_and_ends_where_the_old_did() {
        // cmp (7), je (2), mov cl (6).
        assert_eq!((TITLE[0], TITLE[7], TITLE[9]), (0x80, 0x74, 0x8A));
        assert_eq!(ALWAYS.len(), 7 + 2 + 6);
        assert_eq!(u32::from_le_bytes(ALWAYS[4..8].try_into().unwrap()), 1 << 28);
        assert_eq!((ALWAYS[8], TITLE[33]), (0xEB, 0xEB));
        let end = 10 + usize::from(ALWAYS[9]);
        assert_eq!(end, TITLE.len() + usize::from(TITLE[34]));
        assert_eq!(AT + end, 0x3B_10CD);
    }
}
