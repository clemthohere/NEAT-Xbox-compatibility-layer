//! Leaves in mirrors: how many holes a reflected ray goes through (`shaders/replace/mirror_leaves.hlsli`, which says why).
//!
//! The title lets a ray of its reflections through one hole in the leaves, or a few, and takes the next leaf whole, so that trees in a window
//! are made of blocks. A word of ours in the place of one of the engine's, which these programs do not read, has them look at every leaf.
//!
//! `LARP_MIRROR_LEAVES=0`: as the title has it.
use std::sync::OnceLock;

/// The programs that trace the reflections (`RaytraceVBuffer_ShaderBinning` in its six forms), by hash.
const PROGRAMS: [u64; 6] = [
    0x08e50a381bf0a55d,
    0x0fa0a1fcb90a8d21,
    0x381ef16494cc782d,
    0x41d9434155880e8a,
    0x6d7fe7745ab9c6d8,
    0x8e5d070d8d4793ea,
];

/// `MIRROR_LEAVES_ON` of the shaders.
const ON: u32 = 0x4641_454C;

/// The number of the word and the word for a program that reads it. (Always one for those: what the engine left there is not meant for them.)
#[inline]
pub(crate) fn word(hash: u64) -> Option<(u32, u32)> {
    PROGRAMS.binary_search(&hash).ok()?;
    static WORD: OnceLock<u32> = OnceLock::new();
    Some((0, *WORD.get_or_init(|| if std::env::var("LARP_MIRROR_LEAVES").is_ok_and(|v| v.trim() == "0") { 0 } else { ON })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each program of the list has the shaders' header, the header says the same word, and none of them reads that word of the engine's.
    #[test]
    fn the_programs_read_our_word() {
        assert!(PROGRAMS.is_sorted());
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        let header = std::fs::read_to_string(folder.join("mirror_leaves.hlsli")).unwrap();
        assert!(header.contains(&format!("MIRROR_LEAVES_ON = 0x{ON:X}u;")));
        for hash in PROGRAMS {
            let source = std::fs::read_to_string(folder.join(format!("{hash:016x}.compute.hlsl"))).unwrap();
            assert!(source.contains("#include \"mirror_leaves.hlsli\""), "{hash:016x}");
            assert_eq!(source.matches("_m0[0u]").count(), 2, "{hash:016x}");
        }
        assert_eq!(word(0x03e3_e267_83a5_799b), None);
    }
}
