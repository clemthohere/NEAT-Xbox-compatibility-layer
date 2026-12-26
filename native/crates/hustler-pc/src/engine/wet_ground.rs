//! Rain wets the ground under all of the open sky, and soon.
//!
//! How wet the ground is at a place, and how full its puddles are, stands in a map that the engine draws from what its clouds rain. No sky of the game's
//! rains everywhere, so in the middle of a downpour a street could stay dry but for the spots of the drops. The timecycle has a least and a most for
//! both, which every program that draws ground holds the map between. The two leasts are raised here, by how wet the world is as a whole. The engine
//! keeps count of that itself, but it takes its time: 200 seconds of rain until the ground is wet, 400 until the puddles are full. A street that is
//! half as wet as it can be looks almost dry. So a quarter of that count is wet here: after 50 seconds, and the puddles after 100. When the rain is
//! over, the ground stays wet for a while and then dries. Under a roof it is always dry: the programs take away what the rain does not reach.
//!
//! The map is one of the pictures that the engine makes anew when path tracing or the size of the picture changes. It began dry then: it takes 5
//! seconds of rain to fill, nothing fills it after the rain or while the world stands still, and the street was dry in between. But the map has the
//! same size whatever the settings are, so the one that is there stays ([`keeps`]).
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use super::timecycle::TO_THE_COPY;

/// How wet the world is and how full its puddles are, 0 to 1 each.
const WORLD: [usize; 2] = [0x0AB4_6228, 0x0AB4_6230];
/// How much rain falls where the camera is, 0 to 1.
const RAIN_HERE: usize = 0x0AB4_6204;
/// The timecycle's least for both, with its most right behind it.
const LEAST: [usize; 2] = [0x0AB4_9F7C, 0x0AB4_9F84];
/// So many times sooner than the engine's count the ground is wet.
const SOONER: f32 = 4.0;

/// The part of a wet world that the ground and the puddles get everywhere (the bits of floats): strong rain gives all of it, a drizzle some.
static SHARES: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// What the rain that falls now makes of the ground and its puddles, 0 to 1 each. It holds after the rain, until the ground is dry.
pub(super) fn share(of: [f32; 2]) {
    for (share, of) in SHARES.iter().zip(of) {
        share.store(of.to_bits(), Relaxed);
    }
}

/// The least for a frame: the timecycle's own, or our share of how wet the world is if that is more, but never above the timecycle's most.
fn least(own: f32, most: f32, share: f32, world: f32) -> f32 {
    if world > 0.0 { own.max((share * (world * SOONER).min(1.0)).min(most)) } else { own }
}

/// Raises the two leasts for this frame, if there is rain or was a while ago.
///
/// # Safety
/// The program is mapped at `base`, and the timecycle's numbers belong to the calling thread.
pub(super) unsafe fn raise(base: usize) {
    for ((share, world), at) in SHARES.iter().zip(WORLD).zip(LEAST) {
        let ours = f32::from_bits(share.load(Relaxed));
        if ours <= 0.0 {
            continue;
        }
        // SAFETY: by contract.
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
///
/// # Safety
/// The program is mapped at `base`.
pub(super) unsafe fn tell(base: usize) {
    static SAID: Mutex<Option<Instant>> = Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.is_some_and(|at| at.elapsed() < Duration::from_secs(20)) {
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

/// The engine's function that makes a texture, and its two calls for the map: this frame's and that of the frame before.
const MAKES: usize = 0x0164_7940;
const CALLS: [(usize, [u8; 5]); 2] = [(0x01EF_157D, [0xE8, 0xBE, 0x63, 0x75, 0xFF]), (0x01EF_178F, [0xE8, 0xAC, 0x61, 0x75, 0xFF])];
/// In the engine's object of a texture: the console's texture, and in that: its width, height, depth, kind and format.
const TEXTURE: usize = 0x08;
const IS: usize = 0x38;

type Makes = extern "system" fn(u32, usize, usize, *const u64, usize, u64, u64, u64) -> usize;
static MAKER: AtomicUsize = AtomicUsize::new(0);

/// Whether the engine's object at `old` already has a texture as it is wanted.
///
/// # Safety
/// `old` is nothing or an object of a texture, and `wanted` says what one is to be.
unsafe fn is_there(old: usize, wanted: *const u64) -> bool {
    // SAFETY: by contract; both are looked at only where they are something.
    unsafe {
        let texture = if old == 0 { 0 } else { ((old + TEXTURE) as *const usize).read() };
        texture != 0 && ((texture + IS) as *const u64).read_unaligned() == wanted.read_unaligned()
    }
}

/// In place of the engine's function where it makes the map anew. That would empty the old one and return it, too.
extern "system" fn keeps(name: u32, names: usize, old: usize, wanted: *const u64, clear: usize, a: u64, flags: u64, b: u64) -> usize {
    // SAFETY: the engine's own arguments, and its function with them.
    unsafe {
        if is_there(old, wanted) {
            tracing::info!("the engine: the map of what is wet stays, while its pictures are made anew");
            return old;
        }
        std::mem::transmute::<usize, Makes>(MAKER.load(Relaxed))(name, names, old, wanted, clear, a, flags, b)
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    MAKER.store(base + MAKES, Relaxed);
    for (at, is) in CALLS {
        // SAFETY: by contract; the call is compared with what it should be, and `keeps` has its function's signature.
        unsafe { larp_loader::call_site(base + at, &is, keeps as *const () as usize) }.map_err(|e| format!("the engine: the map of what is wet at +{at:#x}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_follows_the_world_and_stays_within_the_most() {
        assert_eq!(least(0.0, 1.0, 1.0, 0.125), 0.5);
        assert_eq!(least(0.0, 1.0, 1.0, 0.25), 1.0);
        assert_eq!(least(0.0, 1.0, 0.5, 2.0), 0.5);
        // The timecycle's own least counts where it is more, and its most always does.
        assert_eq!(least(0.4, 1.0, 0.5, 0.125), 0.4);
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
        for rva in LEAST {
            numbers[at(rva) + 1] = 1.0;
        }
        numbers[at(WORLD[0])] = 0.25;
        numbers[at(WORLD[1])] = 0.125;
        share([1.0, 0.5]);
        // SAFETY: the numbers above stand in for the program's.
        unsafe { raise(base) };
        assert_eq!(LEAST.map(|rva| numbers[at(rva)]), [1.0, 0.25]);
        // The timecycle writes its own again; the rain is over and only the puddles are still there.
        for rva in LEAST {
            numbers[at(rva)] = 0.0;
        }
        numbers[at(WORLD[0])] = 0.0;
        // SAFETY: as above.
        unsafe { raise(base) };
        assert_eq!(LEAST.map(|rva| numbers[at(rva)]), [0.0, 0.25]);
        assert_eq!(SHARES.each_ref().map(|s| f32::from_bits(s.load(Relaxed))), [0.0, 0.5]);
    }

    #[test]
    fn the_calls_make_a_texture() {
        for (at, is) in CALLS {
            assert!(larp_loader::callhook::is_call_to(&is, at, MAKES));
        }
    }

    #[test]
    fn the_map_stays_if_it_is_as_it_should_be() {
        extern "system" fn makes(name: u32, names: usize, old: usize, _: *const u64, clear: usize, a: u64, flags: u64, b: u64) -> usize {
            assert_eq!([u64::from(name), names as u64, clear as u64, a, flags, b], [0, 1, 2, 3, 0x88, 5]);
            old + 1
        }
        MAKER.store(makes as *const () as usize, Relaxed);
        let mut texture = [0u64; 9];
        let mut object = [0usize; 4];
        texture[IS / 8] = 0x0023_0001_0080_0080;
        let at = &raw mut object as usize;
        let make = |old: usize, wanted: u64| keeps(0, 1, old, &wanted, 2, 3, 0x88, 5);
        // There is none, or its object is empty; it is there; it is to be another.
        assert_eq!(make(0, texture[IS / 8]), 1);
        assert_eq!(make(at, texture[IS / 8]), at + 1);
        // SAFETY: the array above.
        unsafe { ((at + TEXTURE) as *mut usize).write_volatile(texture.as_ptr() as usize) };
        assert_eq!(make(at, texture[IS / 8]), at);
        assert_eq!(make(at, 0x0023_0001_0100_0100), at + 1);
    }
}
