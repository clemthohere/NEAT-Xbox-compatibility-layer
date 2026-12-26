//! What the card writes into a buffer and the engine's processor reads ("What the processor reads" in docs/PC_RENDER.md).
//!
//! The engine keeps such a buffer several times over, in a ring: the card writes one, the engine notes the frame when the card's work on it is all
//! recorded ([`stamped`]), and looks into it some frames later. On the console both see the same memory, and so they do here where the title's own
//! memory is shown to the card in place. A buffer that has memory of the card's instead (it lies beside such memory, or is one of [`alone`]) comes
//! back here: a copy in the engine's list right behind the note, and its bytes go to the engine's memory when the card is through with that list.
//!
//! Atomics over the bus are slow. The bounds of the particles' emitters (3 of 512 with 28 bytes) are seven of them for each particle, and the program
//! that moves the particles (660814153af43185) took 0.30 to 0.55 ms with them in the title's memory in a storm, and 0.033 to 0.043 with them in the card's.
//! (Measured by Tequila, whose module this is: github.com/recompdev/tequila 252087f5, GPL-3.0.)
//!
//! `LARP_PC_RENDER_RINGS=0`: they stay in the title's memory, as before there was this.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;

use super::{hooks, sheet};
use crate::title::get;

/// Bytes of a place for one copy, and how many there are: a few rings, three or four frames each until the card is through with them.
const PLACE: usize = 64 << 10;
const PLACES: usize = 64;

/// Whether a buffer both use is better off in the card's memory: the bounds of the particles' emitters.
pub(super) fn alone(count: u32, stride: u16, bind: u16) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    (count, stride & 0xfff, bind) == (512, 28, 0x88) && *ON.get_or_init(|| !std::env::var("LARP_PC_RENDER_RINGS").is_ok_and(|v| v.trim() == "0"))
}

/// One copy on its way: the list it is in, its place, whose bytes they are and where they go.
struct Going {
    list: usize,
    place: usize,
    object: usize,
    to: usize,
    len: usize,
}

struct Places {
    free: Vec<usize>,
    going: Vec<Going>,
}

pub(super) struct Rings {
    /// Memory the card copies into and the processor reads.
    buffer: Option<ID3D12Resource>,
    seen: usize,
    places: Mutex<Places>,
    back: AtomicU64,
    /// Those that had no place, or do not fit in one: the engine keeps what it had.
    left_out: AtomicU64,
}

impl Rings {
    fn over(buffer: Option<ID3D12Resource>, seen: usize) -> Self {
        let places = Mutex::new(Places { free: (0..PLACES).rev().collect(), going: Vec::new() });
        Self { buffer, seen, places, back: AtomicU64::new(0), left_out: AtomicU64::new(0) }
    }

    fn new(device: &ID3D12Device) -> Result<Self, String> {
        let buffer = sheet::buffer(device, (PLACE * PLACES) as u64, D3D12_HEAP_TYPE_READBACK)?;
        let mut seen = std::ptr::null_mut();
        // SAFETY: a buffer of ours in memory the processor reads; it stays mapped as long as it lives.
        unsafe { buffer.Map(0, None, Some(&mut seen)) }.map_err(crate::d3d::err("what the card wrote, for the processor"))?;
        Ok(Self::over(Some(buffer), seen as usize))
    }

    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for the bytes of `object` that list number `list` copies, as an offset. (An older copy of the same memory in the same list goes.)
    fn take(&self, list: usize, object: usize, to: usize, len: usize) -> Option<usize> {
        let mut p = self.places();
        let place = if len <= PLACE { p.free.pop() } else { None };
        let Some(place) = place else {
            self.left_out.fetch_add(1, Relaxed);
            return None;
        };
        if let Some(n) = p.going.iter().position(|g| g.list == list && g.to == to) {
            let old = p.going.swap_remove(n);
            p.free.push(old.place);
        }
        p.going.push(Going { list, place, object, to, len });
        Some(place * PLACE)
    }

    /// Those of a list, or of an object, are over; `ran`: the card has written them.
    fn over_with(&self, which: impl Fn(&Going) -> bool, ran: bool) {
        let mut p = self.places();
        while let Some(n) = p.going.iter().position(&which) {
            let g = p.going.remove(n);
            if ran {
                // SAFETY: the place's bytes, which the card is through with; the memory of an object that still lives ([`gone`]).
                unsafe { std::ptr::copy_nonoverlapping((self.seen + g.place * PLACE) as *const u8, g.to as *mut u8, g.len) };
                self.back.fetch_add(1, Relaxed);
            }
            p.free.push(g.place);
        }
    }
}

static RINGS: OnceLock<Option<Rings>> = OnceLock::new();

fn rings() -> Option<&'static Rings> {
    RINGS.get().and_then(Option::as_ref)
}

/// Where a list copies the `len` bytes to that the engine's processor finds at `to` once the card is through with it. `None`: there is no room.
pub(super) fn place(device: &ID3D12Device, list: usize, object: usize, to: u64, len: u64) -> Option<(&'static ID3D12Resource, u64)> {
    let all = RINGS.get_or_init(|| Rings::new(device).inspect_err(|why| tracing::warn!(why, "PC renderer: nothing comes back from the card's buffers")).ok());
    let r = all.as_ref()?;
    let at = r.take(list, object, to as usize, len as usize)?;
    Some((r.buffer.as_ref()?, at as u64))
}

/// The card is through with a list of ours.
pub(super) fn landed(list: usize) {
    if let Some(r) = rings() {
        r.over_with(|g| g.list == list, true);
    }
}

/// A list of ours never ran.
pub(super) fn wasted(list: usize) {
    if let Some(r) = rings() {
        r.over_with(|g| g.list == list, false);
    }
}

/// A buffer object is gone, or gets other memory: nothing is written there any more.
pub(super) fn gone(object: usize) {
    if let Some(r) = rings() {
        r.over_with(|g| g.object == object, false);
    }
}

/// For the log: how many came back, and how many found no room.
pub(super) fn line() -> String {
    rings().map_or_else(String::new, |r| format!("; {} came back from the card for the processor, {} had no room", r.back.load(Relaxed), r.left_out.load(Relaxed)))
}

mod at {
    /// In a ring: its buffers, and the number of the one in use, with more in the upper bits.
    pub const BUFFERS: usize = 0;
    pub const NOW: usize = 0x50;
}

/// The engine's function [`stamped`] watches, and how it begins: whole instructions, none relative to where it lies.
pub(super) const STAMPED: usize = 0x53F_1950;
pub(super) const ENTRY: &[u8] = &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28];

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The engine's: the card's work on the buffer of the ring in use is recorded, all of it.
extern "system" fn stamped(ring: usize, ctx: usize) -> usize {
    // SAFETY: what the detour left of the engine's function, called with what it was called with.
    let done = unsafe { std::mem::transmute::<usize, extern "system" fn(usize, usize) -> usize>(ORIGINAL.load(Acquire))(ring, ctx) };
    // SAFETY: the engine's ring, alive for the call; it holds four at the most.
    let object = unsafe { get::<usize>(ring + at::BUFFERS + 8 * (get::<u32>(ring + at::NOW) & 3) as usize) };
    if object != 0 {
        hooks::ring_written(ctx, object);
    }
    done
}

/// # Safety
/// `base` is where the game's program is mapped, of the build this is for, and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    // SAFETY: the engine's function, compared with how it begins.
    unsafe { larp_loader::detour(base + STAMPED, ENTRY, &[], stamped as *const () as usize, &ORIGINAL) }.map_err(|e| format!("the end of what the card writes for the processor: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bounds_of_the_particles_are_the_cards_alone() {
        assert!(alone(512, 28, 0x88));
        // (The engine keeps other things in the upper bits of a stride.)
        assert!(alone(512, 0x1000 | 28, 0x88));
        for (count, stride, bind) in [(3584, 4, 0x88), (512, 28, 0x188), (511, 28, 0x88), (512, 32, 0x88)] {
            assert!(!alone(count, stride, bind), "{count} of {stride}, {bind:#x}");
        }
    }

    #[test]
    fn bytes_come_back_when_their_list_is_through_and_only_then() {
        let card = vec![0u8; PLACE * PLACES];
        let r = Rings::over(None, card.as_ptr() as usize);
        let write = |at: usize, value: u8| unsafe { std::ptr::write_bytes((r.seen + at) as *mut u8, value, 16) };
        let mut memory = [[0u8; 16]; 4];
        let to = memory.each_mut().map(|m| m.as_mut_ptr() as usize);
        let read = |n: usize| unsafe { *(to[n] as *const [u8; 16]) };
        // Two lists are on their way at once, and one of them ends.
        write(r.take(7, 1, to[0], 16).unwrap(), 1);
        write(r.take(8, 2, to[1], 16).unwrap(), 2);
        r.over_with(|g| g.list == 7, true);
        assert_eq!((read(0), read(1)), ([1; 16], [0; 16]));
        // A list that never ran, and a buffer that went before the card was through: nothing is written.
        write(r.take(9, 3, to[2], 16).unwrap(), 3);
        write(r.take(10, 4, to[3], 16).unwrap(), 4);
        r.over_with(|g| g.list == 9, false);
        r.over_with(|g| g.object == 4, false);
        (8..=10).for_each(|list| r.over_with(|g| g.list == list, true));
        assert_eq!([1, 2, 3].map(read), [[2; 16], [0; 16], [0; 16]]);
        // The same buffer twice in a list: the later one counts.
        write(r.take(7, 1, to[0], 16).unwrap(), 5);
        write(r.take(7, 1, to[0], 16).unwrap(), 6);
        r.over_with(|g| g.list == 7, true);
        assert_eq!((read(0), r.back.load(Relaxed)), ([6; 16], 3));
        // Every place is free again. What finds none, or is too large, is left out.
        assert_eq!(r.places().free.len(), PLACES);
        assert_eq!(r.take(1, 1, to[0], PLACE + 1), None);
        for n in 0..PLACES {
            assert!(r.take(n, 1, to[0], PLACE).is_some());
        }
        assert_eq!((r.take(PLACES, 1, to[0], 16), r.left_out.load(Relaxed)), (None, 2));
    }
}
