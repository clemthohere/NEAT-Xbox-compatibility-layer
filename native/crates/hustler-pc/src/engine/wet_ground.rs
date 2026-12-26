//! Rain wets the ground under all of the open sky.
//!
//! How wet the ground is at a place, and how full its puddles are, stands in a map that the engine draws from what its clouds rain. No sky of the game's
//! rains everywhere, so in the middle of a downpour a street could stay dry but for the spots of the drops. The timecycle has a least and a most for
//! both, which every program that draws ground holds the map between. Right before the engine copies the timecycle's numbers for the frame, the two
//! leasts are raised here, by how wet the world is as a whole. The engine keeps count of that itself: the ground is wet after 20 seconds of rain and
//! dry 100 seconds after it, the puddles take 100 seconds either way. Under a roof it stays dry: the programs take away what the rain does not reach.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

use larp_loader::callhook::{self, Regs};

/// The engine's function that copies the timecycle's numbers of now for the frame, and its one call.
const COPY: usize = 0x22_9B00;
const COPY_CALL: usize = 0x22_99C3;
/// How wet the world is and how full its puddles are, 0 to 1 each.
const WORLD: [usize; 2] = [0x0AB4_6228, 0x0AB4_6230];
/// How much rain falls where the camera is, 0 to 1.
const RAIN_HERE: usize = 0x0AB4_6204;
/// The timecycle's least for both, with its most right behind it.
const LEAST: [usize; 2] = [0x0AB4_9F7C, 0x0AB4_9F84];
/// How far behind the numbers of now their copy for the frame is.
const TO_THE_COPY: usize = 0x16C0;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The part of [`WORLD`] that the ground gets everywhere (the bits of floats): strong rain gives all of it, a drizzle some.
static SHARES: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// What the rain that falls now makes of the ground and its puddles, 0 to 1 each. It holds after the rain, until the ground is dry.
pub(super) fn share(of: [f32; 2]) {
    for (share, of) in SHARES.iter().zip(of) {
        share.store(of.to_bits(), Relaxed);
    }
}

/// The least for a frame: the timecycle's own, or our share of how wet the world is if that is more, but never above the timecycle's most.
fn least(own: f32, most: f32, share: f32, world: f32) -> f32 {
    if world > 0.0 { own.max((share * world.min(1.0)).min(most)) } else { own }
}

unsafe extern "C" fn before_the_copy(_: *mut Regs) {
    let base = BASE.load(Acquire);
    for ((share, world), at) in SHARES.iter().zip(WORLD).zip(LEAST) {
        let ours = f32::from_bits(share.load(Relaxed));
        if ours <= 0.0 {
            continue;
        }
        // SAFETY: numbers of the engine's in the program at `base` that belong to this thread until the copy is made: the call this stands before.
        unsafe {
            let world = ((base + world) as *const f32).read_volatile();
            let at = (base + at) as *mut f32;
            let own = at.read_volatile();
            let raised = least(own, at.add(1).read_volatile(), ours, world);
            if raised > own {
                at.write_volatile(raised);
            }
            if world <= 0.0 {
                // (Dry again. While it rains the share is set anew every frame.)
                share.store(0, Relaxed);
            }
        }
    }
}

/// Says in the log every 20 seconds how wet everything is: while a scene holds the weather, for whoever looks at its pictures.
pub(super) fn tell() {
    static SAID: Mutex<Option<Instant>> = Mutex::new(None);
    let base = BASE.load(Acquire);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if base == 0 || said.is_some_and(|at| at.elapsed() < Duration::from_secs(20)) {
        return;
    }
    *said = Some(Instant::now());
    // SAFETY: numbers of the engine's in the program at `base`, only read.
    let number = |at: usize| unsafe { ((base + at) as *const f32).read_volatile() };
    let frame = LEAST.map(|at| [number(at + TO_THE_COPY), number(at + 4 + TO_THE_COPY)]);
    tracing::info!(
        rain = number(RAIN_HERE),
        ground = number(WORLD[0]),
        puddles = number(WORLD[1]),
        "the engine: the wet ground: everywhere at least {:.2} of {:.2}, puddles {:.2} of {:.2}",
        frame[0][0],
        frame[0][1],
        frame[1][0],
        frame[1][1],
    );
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    BASE.store(base, Release);
    // SAFETY: by contract; the call is compared with the function it should lead to.
    unsafe { callhook::redirect_call(base + COPY_CALL, base + COPY, before_the_copy) }.map_err(|e| {
        BASE.store(0, Release);
        format!("the engine: the wet ground at +{COPY_CALL:#x}: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_follows_the_world_and_stays_within_the_most() {
        assert_eq!(least(0.0, 1.0, 1.0, 0.5), 0.5);
        assert_eq!(least(0.0, 1.0, 0.5, 2.0), 0.5);
        // The timecycle's own least counts where it is more, and its most always does.
        assert_eq!(least(0.4, 1.0, 0.5, 0.5), 0.4);
        assert_eq!(least(0.0, 0.3, 1.0, 1.0), 0.3);
        // A dry world, or one with a number that is none.
        assert_eq!(least(0.1, 1.0, 1.0, 0.0), 0.1);
        assert_eq!(least(0.1, 1.0, 1.0, f32::NAN), 0.1);
    }

    #[test]
    fn a_frame_gets_the_leasts_until_the_world_is_dry() {
        let first = WORLD[0];
        let mut numbers = vec![0f32; (LEAST[1] + 8 - first) / 4];
        let base = (numbers.as_mut_ptr() as usize).wrapping_sub(first);
        let at = |rva: usize| (rva - first) / 4;
        BASE.store(base, Release);
        for rva in LEAST {
            numbers[at(rva) + 1] = 1.0;
        }
        numbers[at(WORLD[0])] = 1.0;
        numbers[at(WORLD[1])] = 0.5;
        share([1.0, 0.5]);
        // SAFETY: the numbers above stand in for the program's; the registers are not looked at.
        unsafe { before_the_copy(std::ptr::null_mut()) };
        assert_eq!(LEAST.map(|rva| numbers[at(rva)]), [1.0, 0.25]);
        // The timecycle writes its own again; the rain is over and only the puddles are still there.
        for rva in LEAST {
            numbers[at(rva)] = 0.0;
        }
        numbers[at(WORLD[0])] = 0.0;
        // SAFETY: as above.
        unsafe { before_the_copy(std::ptr::null_mut()) };
        assert_eq!(LEAST.map(|rva| numbers[at(rva)]), [0.0, 0.25]);
        assert_eq!(SHARES.each_ref().map(|s| f32::from_bits(s.load(Relaxed))), [0.0, 0.5]);
        BASE.store(0, Release);
    }

    #[test]
    fn the_call_goes_to_the_copy() {
        assert!(callhook::is_call_to(&[0xE8, 0x38, 0x01, 0x00, 0x00], COPY_CALL, COPY));
        assert_eq!(0x0AB4_A400 - 0x0AB4_8D40, TO_THE_COPY);
    }
}
