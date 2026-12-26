//! Leaves in mirrors: how many holes a reflected ray goes through, and how fine it reads their pictures (`shaders/replace/mirror_leaves.hlsli`,
//! which says why).
//!
//! The title lets a ray of its reflections through one hole in the leaves, or a few, takes the next leaf whole, and reads the pictures as
//! coarse as suits a console's screen: trees in a window are made of whole cards, others in mirrors of clumps. Two words of ours in the place of
//! two of the engine's, which these programs do not read, have them look at every leaf, as fine as the finished picture shows it.
//!
//! `LARP_MIRROR_LEAVES=0`: as the title has it.
//!
//! And the pictures on everything else in a mirror ([`narrower`]): the programs that shade what the rays hit read them as coarse as suits a ray twice as
//! wide as a pixel that is drawn, which is four pixels of a finished picture of twice the size. They have the width from constants of theirs. While
//! Ray Reconstruction makes the picture these are given to them once more with a narrower ray, so that letters in a window are as sharp as beside it.
//!
//! `LARP_MIRROR_LEVELS=<0 to 4>`: so many levels finer than the title's instead, always; 0 is as the title has it.
use std::sync::OnceLock;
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

/// So many levels finer at the most.
const FINEST: u32 = 4;

/// How many levels finer than the title's a scene wants the pictures in mirrors; [`BY_PIXEL`]: what holds in play.
static FINER: AtomicU32 = AtomicU32::new(BY_PIXEL);
/// As fine as the finished picture shows them.
const BY_PIXEL: u32 = u32::MAX;
/// How wide the engine has a ray get with its way (of solid things, water, glass), `f32`s' bits, by the last program that traced some.
static WIDTHS: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

/// The angle of a pixel of the finished picture, an `f32`'s bits. 0: not known.
static PIXEL: AtomicU32 = AtomicU32::new(0);

/// The numbers of the words and the words for a program that reads them. (Always for those: what the engine left there is not meant for them.)
#[inline]
pub(crate) fn words(hash: u64) -> Option<[(u32, u32); 2]> {
    if !traces(hash) {
        return None;
    }
    static WANTED: OnceLock<bool> = OnceLock::new();
    if !*WANTED.get_or_init(|| std::env::var("LARP_MIRROR_LEAVES").map_or(true, |v| v.trim() != "0")) {
        return Some([(0, 0), (1, 0)]);
    }
    Some([(0, ON), (1, if super::rrhit::raw() { PIXEL.load(Relaxed) } else { 0 })])
}

/// The levels that hold now: a scene's, or what the environment says, or by the pixel.
#[inline]
fn wanted() -> u32 {
    static ASKED: OnceLock<u32> = OnceLock::new();
    match FINER.load(Relaxed) {
        BY_PIXEL => *ASKED.get_or_init(|| match std::env::var("LARP_MIRROR_LEVELS").map(|value| levels(&value)) {
            Ok(Ok(levels)) => levels,
            Ok(Err(why)) => {
                tracing::warn!("mirrors: LARP_MIRROR_LEVELS: {why}");
                BY_PIXEL
            }
            Err(_) => BY_PIXEL,
        }),
        levels => levels,
    }
}

/// Whether pictures in mirrors are to be finer than the title's.
#[inline]
pub(crate) fn finer() -> bool {
    match wanted() {
        BY_PIXEL => super::rrhit::raw() && PIXEL.load(Relaxed) != 0,
        levels => levels != 0,
    }
}

/// So many levels, or `default` for what holds in play.
pub(crate) fn levels(value: &str) -> Result<u32, String> {
    match value.trim() {
        "default" => Ok(BY_PIXEL),
        value => value.parse().ok().filter(|n| *n <= FINEST).ok_or_else(|| format!("it is a number up to {FINEST}, or default")),
    }
}

/// A scene's `set mirror_levels`.
pub(crate) fn try_out(value: &str) -> Result<(), String> {
    let levels = levels(value)?;
    FINER.store(levels, Relaxed);
    match levels {
        BY_PIXEL => tracing::info!("mirrors: pictures as in play"),
        _ => tracing::info!("mirrors: pictures {levels} levels finer than the title's"),
    }
    Ok(())
}

/// The widths of the program that traces now.
pub(crate) fn as_wide_as(widths: [f32; 3]) {
    widths.iter().zip(&WIDTHS).for_each(|(width, to)| to.store(width.to_bits(), Relaxed));
}

/// A number of a program's constants, at [`WIDTH_AT`]: ours for it, if it is a width of the rays in mirrors.
pub(crate) fn narrower(number: f32) -> Option<f32> {
    let is = number > 0.0 && WIDTHS.iter().any(|width| width.load(Relaxed) == number.to_bits());
    is.then(|| match wanted() {
        // (The programs double it.)
        BY_PIXEL => number.min(f32::from_bits(PIXEL.load(Relaxed)) / 2.0),
        levels => number / (1u32 << levels.min(FINEST)) as f32,
    })
}

/// The entries of the programs' tables that had such a number. Every entry is looked at only for the first frames that have mirrors ([`LOOKS`]):
/// thousands of programs a frame have one, and it lies where reading is slow.
static ENTRIES: [AtomicU32; 4] = [const { AtomicU32::new(u32::MAX) }; 4];
static LOOKED: AtomicU32 = AtomicU32::new(0);
const LOOKS: u32 = 500_000;

/// Whether an entry may have such a number.
pub(crate) fn may_have(entry: u32) -> bool {
    if ENTRIES.iter().any(|e| e.load(Relaxed) == entry) {
        return true;
    }
    LOOKED.load(Relaxed) < LOOKS && WIDTHS.iter().any(|width| width.load(Relaxed) != 0) && LOOKED.fetch_add(1, Relaxed) < LOOKS
}

/// An entry had one. Whether that is news.
pub(crate) fn has(entry: u32) -> bool {
    for e in &ENTRIES {
        match e.compare_exchange(u32::MAX, entry, Relaxed, Relaxed) {
            Ok(_) => return true,
            Err(there) if there == entry => return false,
            Err(_) => {}
        }
    }
    false
}

/// Where the programs that shade have it, in bytes.
pub(crate) const WIDTH_AT: usize = 0x10;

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
    fn only_a_width_gets_narrower() {
        // (Nobody knows a width yet.)
        assert!(!may_have(7));
        as_wide_as([0.0006, 0.0, 0.0012]);
        FINER.store(levels("2").unwrap(), Relaxed);
        assert_eq!([0.0006, 0.0, 0.0012, 0.0024].map(narrower), [Some(0.0006 / 4.0), None, Some(0.0003), None]);
        // In play no wider than half a pixel of the finished picture, and never wider than the title's.
        FINER.store(levels("default").unwrap(), Relaxed);
        finished(2160, std::f32::consts::FRAC_PI_2);
        assert_eq!([0.0006, 0.0012, 0.0024].map(narrower), [Some(1.0 / 2160.0), Some(1.0 / 2160.0), None]);
        finished(1080, std::f32::consts::FRAC_PI_2);
        assert_eq!(narrower(0.0006), Some(0.0006));
        assert!(["", "5", "-1", "on"].iter().all(|value| levels(value).is_err()));
        // Every entry is looked at for a while, and then those that had one.
        assert!(may_have(7) && has(7) && !has(7));
        LOOKED.store(LOOKS, Relaxed);
        assert!(may_have(7) && !may_have(8));
    }

    #[test]
    fn a_pixel_is_as_wide_as_the_picture_has_it() {
        assert!((pixel(2160, std::f32::consts::FRAC_PI_2) - 2.0 / 2160.0).abs() < 1e-9);
        for (height, angle) in [(0, 1.0), (2160, 0.0), (2160, -1.0), (2160, f32::NAN), (2160, 60.0)] {
            assert_eq!(pixel(height, angle), 0.0);
        }
    }
}
