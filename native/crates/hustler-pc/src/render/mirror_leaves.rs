//! Leaves in mirrors: how many holes a reflected ray goes through, and how fine it reads their pictures (`shaders/replace/mirror_leaves.hlsli`,
//! which says why).
//!
//! The title lets a ray of its reflections through one hole in the leaves, or a few, takes the next leaf whole, and reads the pictures as
//! coarse as suits a console's screen: trees in a window are made of whole cards, others in mirrors of clumps. Two words of ours in the place of two of the engine's, which
//! these programs do not read, have them look at every leaf, as fine as the finished picture shows it.
//!
//! `LARP_MIRROR_LEAVES=0`: as the title has it. `test<sum>`, there or as `set mirror_leaves test<sum>` in a scene: ways to find out what a mirror
//! shows, which the shaders' header names.
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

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

/// Where these programs' constants are: the entry of the table word 4 names, and the bytes in it that say how wide a ray gets with its way (of
/// solid things, water, glass), which kinds look at leaves, and how many triangles one looks at.
pub(crate) const CONSTANTS: (u32, [u32; 5]) = (129, [10 * 16 + 12, 23 * 16, 39 * 16 + 8, 38 * 16 + 8, 26 * 16 + 12]);

/// Whether a program is one of these, by its hash.
pub(crate) fn traces(hash: u64) -> bool {
    PROGRAMS.binary_search(&hash).is_ok()
}

/// What the lowest bits of that word can ask for in a test: any sum below this.
const TESTS: u32 = 64;

/// The first of the words.
static WORD: AtomicU32 = AtomicU32::new(ON);

/// The angle of a pixel of the finished picture, an `f32`'s bits. 0: not known.
static PIXEL: AtomicU32 = AtomicU32::new(0);

/// The numbers of the words and the words for a program that reads them. (Always for those: what the engine left there is not meant for them.)
#[inline]
pub(crate) fn words(hash: u64) -> Option<[(u32, u32); 2]> {
    if !traces(hash) {
        return None;
    }
    Some(match word() {
        0 => [(0, 0), (1, 0)],
        word => [(0, word), (1, if super::rrhit::raw() { PIXEL.load(Relaxed) } else { 0 })],
    })
}

/// The first word: from the environment at first, then as a scene wants it.
fn word() -> u32 {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        if let Some(word) = std::env::var("LARP_MIRROR_LEAVES").ok().and_then(|v| said(&v)) {
            WORD.store(word, Relaxed);
        }
    });
    WORD.load(Relaxed)
}

/// The word a value stands for: `0`, `1` or `test<sum>`.
pub(crate) fn said(value: &str) -> Option<u32> {
    match value.trim() {
        "0" => Some(0),
        "1" => Some(ON),
        value => value.strip_prefix("test")?.parse().ok().filter(|sum| *sum < TESTS).map(|sum: u32| ON ^ sum),
    }
}

/// A scene's `set mirror_leaves`.
pub(crate) fn try_out(value: &str) -> Result<(), String> {
    let wanted = said(value).ok_or("it is 0, 1 or test<sum>")?;
    let before = word();
    WORD.store(wanted, Relaxed);
    tracing::info!("mirrors: leaves by {wanted:#x} instead of {before:#x} ({value})");
    Ok(())
}

/// A finished picture is `height` pixels high and shows `angle` (radians) from its lower to its upper edge.
pub(crate) fn finished(height: u32, angle: f32) {
    PIXEL.store(pixel(height, angle).to_bits(), Relaxed);
}

/// How wide one of `height` pixels is at a distance of 1, in the middle of the picture. 0 for what no picture is.
fn pixel(height: u32, angle: f32) -> f32 {
    if height == 0 || !(0.01..3.0).contains(&angle) { 0.0 } else { 2.0 * (angle / 2.0).tan() / height as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each program of the list has the shaders' header, the header says the same word, and none of them reads those words of the engine's.
    #[test]
    fn the_programs_read_our_words() {
        assert!(PROGRAMS.is_sorted());
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        let header = std::fs::read_to_string(folder.join("mirror_leaves.hlsli")).unwrap();
        assert!(header.contains(&format!("MIRROR_LEAVES_ON = 0x{ON:X}u;")));
        for hash in PROGRAMS {
            let source = std::fs::read_to_string(folder.join(format!("{hash:016x}.compute.hlsl"))).unwrap();
            assert!(source.contains("#include \"mirror_leaves.hlsli\""), "{hash:016x}");
            assert_eq!(source.matches("_m0[0u]").count(), 1, "{hash:016x}");
            // Every look at a leaf's picture is ours: those of solid things and water, and as many of glass.
            let looks = source.matches("7.0f + log2(").count();
            assert_eq!(source.matches("7.0f + log2(mirror_leaves_width(").count(), looks, "{hash:016x}");
            assert_eq!(source.matches("mirror_leaves_least(").count() * 2, looks, "{hash:016x}");
        }
        assert_eq!(words(0x03e3_e267_83a5_799b), None);
    }

    #[test]
    fn a_value_is_a_word() {
        assert_eq!(["0", "1", "test0", "test8", "test63"].map(said), [Some(0), Some(ON), Some(ON), Some(ON ^ 8), Some(ON ^ 63)]);
        assert_eq!(["", "test", "test64", "test-1", "on"].map(said), [None; 5]);
    }

    #[test]
    fn a_pixel_is_as_wide_as_the_picture_has_it() {
        assert!((pixel(2160, std::f32::consts::FRAC_PI_2) - 2.0 / 2160.0).abs() < 1e-9);
        for (height, angle) in [(0, 1.0), (2160, 0.0), (2160, -1.0), (2160, f32::NAN), (2160, 60.0)] {
            assert_eq!(pixel(height, angle), 0.0);
        }
    }
}
