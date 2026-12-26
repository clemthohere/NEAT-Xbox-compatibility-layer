//! Of which textures the title's processor can read what the card wrote ("What the processor reads" in docs/PC_RENDER.md).
//!
//! What the card writes into a texture that the title lays out row by row goes back to the title's memory at the frame's end
//! ([`super::recorder::Recorder::rows_in_place`]), because there the title's processor reads it: the water's heights, the exposure, the map of
//! tracks. The most of it nobody reads (the working textures of the water's simulation, 6 MiB a frame: the layout is only what the engine chose).
//! Who reads needs the address, and there are three ways to one:
//!
//! * Whoever has the texture made gives the memory. Then he knows it, and the engine writes it down in its texture (+0x18).
//! * The engine takes the memory while it makes the object, and writes it down nowhere: then only the object knows, which is ours, and it hears who
//!   asks for the address ([`super::resources::Way::Address`]: the title's `tex_cpu_address_of_q`, `tex_get_gpu_address` and all that ask by
//!   themselves) and who locks the texture ([`super::resources::Way::Lock`]: `tex_lock`).
//! * The object is another texture's as well: then so is what is known of it.
//!
//! So every object counts as one whose address is known, except where the engine's function for a texture's memory says that it took that itself. This is
//! asked here, behind the two calls of that function which make the engine's own textures.
//!
//! (From Tequila, github.com/recompdev/tequila a1d6b727, GPL-3.0.)
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;

use super::resources;
use crate::title::get;

/// `bool tex_create_resource(texture, from)`: makes the object of a texture. `from`: what it begins with, its memory (+0x10) and how much that is, or
/// nothing at all.
const CREATE: usize = 0x193_DE10;
/// How it begins, up to where it writes the memory it was given into the texture.
const CREATE_CODE: [u8; 60] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x00, 0x00, 0x00, 0x0F, 0xB7, 0x69, 0x0E, 0x48, 0x89, 0xD7, 0x48, 0x89, 0xCE, 0x48, 0x85, 0xD2,
    0x74, 0x3B, 0x48, 0x8B, 0x47, 0x10, 0x48, 0x85, 0xC0, 0x74, 0x0D, 0x48, 0x83, 0x7F, 0x18, 0x00, 0x74, 0x06, 0xF6, 0x46, 0x10, 0x10, 0x75, 0x02, 0x31, 0xC0, 0x48, 0x89, 0x46, 0x18,
];
/// Its calls in the engine's factory of textures and in that of its targets.
const CALLS: [(usize, [u8; 5]); 2] = [(0x34_BFFC, [0xE8, 0x0F, 0x1E, 0x5F, 0x01]), (0x131_A288, [0xE8, 0x83, 0x3B, 0x62, 0x00])];

mod at {
    /// In a texture: its memory, if somebody gave it, and the object of the API.
    pub const MEMORY: usize = 0x18;
    pub const OBJECT: usize = 0x20;
    /// In what it is made from: the memory.
    pub const GIVEN: usize = 0x10;
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// In place of those two calls.
extern "system" fn made(texture: usize, from: usize) -> u64 {
    // SAFETY: the engine's function, which takes what its callers gave, and its texture.
    unsafe {
        let given = from != 0 && get::<u64>(from + at::GIVEN) != 0;
        let create = std::mem::transmute::<usize, extern "system" fn(usize, usize) -> u64>(ORIGINAL.load(Relaxed));
        let done = create(texture, from);
        // (A byte is the answer.)
        if done as u8 != 0 && !given && get::<u64>(texture + at::MEMORY) == 0 {
            resources::nobody_has(get(texture + at::OBJECT));
        }
        done
    }
}

/// From now on it is known which textures' addresses nobody has. Without this, or if it fails, all count as known, and all are copied. For people:
/// `LARP_PC_RENDER_ROWS_ALL=1` has it so.
///
/// # Safety
/// The image at `base` is the build [`crate::title::BUILD`], mapped for good, and none of its code runs yet.
pub(super) unsafe fn install(base: usize) {
    if std::env::var("LARP_PC_RENDER_ROWS_ALL").is_ok_and(|v| v.trim() == "1") {
        tracing::info!("PC renderer: rows for the title's processor: all are copied (LARP_PC_RENDER_ROWS_ALL)");
        return;
    }
    // SAFETY: the caller's.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("PC renderer: rows for the title's processor: only of textures whose address it has"),
        Err(why) => tracing::warn!("PC renderer: rows for the title's processor: all are copied, because it cannot be told which it reads: {why}"),
    }
}

/// # Safety
/// As for [`install`].
unsafe fn place(base: usize) -> Result<(), String> {
    // SAFETY: mapped code of the image.
    let there = |at: usize, code: &[u8]| unsafe { std::slice::from_raw_parts((base + at) as *const u8, code.len()) == code };
    if !there(CREATE, &CREATE_CODE) {
        return Err(format!("the engine's function at {CREATE:#x} is another"));
    }
    if let Some((at, _)) = CALLS.iter().find(|(at, code)| !there(*at, code)) {
        return Err(format!("there is no call of it at {at:#x}"));
    }
    ORIGINAL.store(base + CREATE, Relaxed);
    for (at, code) in CALLS {
        // SAFETY: calls of that function, compared just now; ours takes and gives the same. (One alone does no harm: it says only what is so.)
        unsafe { larp_loader::call_site(base + at, &code, made as *const () as usize) }.map_err(|e| format!("the call at {at:#x}: {e}"))?;
    }
    Ok(())
}

/// The places and what stands there.
#[cfg(test)]
pub(super) fn places() -> Vec<(usize, &'static [u8])> {
    [(CREATE, &CREATE_CODE[..])].into_iter().chain(CALLS.iter().map(|(at, code)| (*at, &code[..]))).collect()
}

#[cfg(test)]
mod tests {
    use super::super::resources::tests::plain;
    use super::super::resources::{Name, Way};
    use super::*;
    use crate::title::put;

    /// Whose memory the engine took itself, nobody knows where it is; whose was given, somebody does; one without an object is nothing.
    #[test]
    fn only_memory_the_engine_took_itself_is_nobodys() {
        const TARGET: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0x100, 4, 0];
        /// The engine's, as far as this goes.
        extern "system" fn create(texture: usize, from: usize) -> u64 {
            // SAFETY: the test's own.
            unsafe {
                let [data, given, bytes, fails] = if from == 0 { [0; 4] } else { [0, 0x10, 0x18, 0x30].map(|at| get::<u64>(from + at)) };
                put(texture + at::MEMORY, if data != 0 { data } else if bytes != 0 { given } else { 0 });
                put(texture + at::OBJECT, if fails == 2 { 0 } else { plain(TARGET, if given != 0 { given } else { 0x5000 }) });
                // (Only the lowest byte counts.)
                if fails == 1 { 0xff00 } else { 0xff01 }
            }
        }
        ORIGINAL.store(create as *const () as usize, Relaxed);
        let way = |from: Option<[u64; 7]>| {
            let texture = [0u64; 8];
            let texture = std::hint::black_box(&texture).as_ptr() as usize;
            let done = made(texture, from.as_ref().map_or(0, |f| f.as_ptr() as usize));
            // SAFETY: as above.
            (done, Name::of(unsafe { get(texture + at::OBJECT) }).asked().map(|(way, _)| way))
        };
        assert_eq!(way(None), (0xff01, Some(Way::NotSoFar)));
        assert_eq!(way(Some([0; 7])), (0xff01, Some(Way::NotSoFar)));
        // Given, with and without its length (then the engine does not write it down, but whoever gave it knows).
        assert_eq!(way(Some([0, 0, 0x7000, 64, 0, 0, 0])), (0xff01, Some(Way::Made)));
        assert_eq!(way(Some([0, 0, 0x7000, 0, 0, 0, 0])), (0xff01, Some(Way::Made)));
        // Written down all the same.
        assert_eq!(way(Some([0x8000, 0, 0, 0, 0, 0, 0])), (0xff01, Some(Way::Made)));
        assert_eq!(way(Some([0, 0, 0, 0, 0, 0, 1])), (0xff00, Some(Way::Made)));
        assert_eq!(way(Some([0, 0, 0, 0, 0, 0, 2])), (0xff01, None));
    }

    /// Against the game's program, which is only read: `HUSTLER_TEST_PROGRAM=<its exe>`.
    #[test]
    #[ignore = "needs the game's program (HUSTLER_TEST_PROGRAM)"]
    fn the_calls_are_where_they_should_be() {
        let file = std::fs::read(std::env::var_os("HUSTLER_TEST_PROGRAM").expect("HUSTLER_TEST_PROGRAM")).unwrap();
        let info = larp_pe::ImageInfo::parse(&file).unwrap();
        for (at, code) in places().into_iter().chain([(super::super::rings::STAMPED, super::super::rings::ENTRY)]) {
            let s = info.sections.iter().find(|s| (s.rva..s.rva + s.file_size).contains(&(at as u32))).expect("in the program");
            let there = (s.file_offset + (at as u32 - s.rva)) as usize;
            assert_eq!(&file[there..there + code.len()], code, "{at:#x}");
        }
        for (at, code) in CALLS {
            let to = i32::from_le_bytes(code[1..].try_into().unwrap());
            assert_eq!((at + 5).wrapping_add_signed(to as isize), CREATE);
        }
    }
}
