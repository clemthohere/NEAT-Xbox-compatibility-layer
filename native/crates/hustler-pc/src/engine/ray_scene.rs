//! What the engine reads of every object for the scene that rays see is on its way to the processor before it is asked for.
//!
//! The recording job that brings that scene up to date is the longest one next to the lighting's (9.2 ms in the city). Its first step goes through
//! some thousand objects, one after the other, and follows four pointers from most of them to see what they are made of. Each is somewhere else in memory, and the
//! processor stands still for each: more than a millisecond, for a few bytes. So before that function runs, ours goes through the same objects and only asks for the
//! lines it is going to read, many at a time, which takes a fraction of it. Nothing is written and nothing decided here.
//!
//! `LARP_RAY_SCENE_AHEAD=0`: the engine's function alone. (The log's line "recording" says how long the job takes: job 78.)
use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
use std::sync::atomic::{AtomicUsize, Ordering::*};

/// The function, whose one argument is the scene.
const AT: usize = 0x0326_1FD0;
/// push r15, r14, r13, r12, rsi, rdi
const ENTRY: [u8; 10] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57];

/// The scene has two lists of objects: where it keeps how many, and where they are. An entry is 24 bytes and begins with the object's address.
const LISTS: [(usize, usize); 2] = [(0xac, 0xb0), (0x9c, 0xa0)];
const ENTRY_BYTES: usize = 24;
/// What is read of each object.
const READ: [usize; 6] = [0x10, 0xc0, 0xe4, 0x125, 0x138, 0xb18];
/// Its kind, those kinds of which the engine reads no more than that, and the word that says that it is not there.
const KIND: usize = 0x138;
const OTHERS: [u8; 5] = [0, 1, 8, 0x15, 0x19];
const NUMBER: usize = 0xc0;
/// From an object to the word about what it is made of: the place in each that has the address of the next.
const WAY: [usize; 4] = [8, 0x50, 0, 0];
const LAST: usize = 0x31;
/// So many objects are between two steps for the same one: about as many as a line from memory takes.
const APART: usize = 12;

static ENGINES: AtomicUsize = AtomicUsize::new(0);

fn want(address: usize) {
    // SAFETY: this reads nothing and does not fault, wherever it points.
    unsafe { _mm_prefetch::<_MM_HINT_T0>(address as *const i8) };
}

/// Whether something of the engine's can be there.
fn somewhere(address: usize) -> bool {
    (0x1_0000..0x7fff_ffff_0000).contains(&address) && address.is_multiple_of(8)
}

/// Asks for what the engine reads of `count` objects from `list` on. How many of them it followed to the end.
///
/// # Safety
/// A list of the engine's that it is going to go through itself, on this thread.
unsafe fn ahead(list: usize, count: usize) -> usize {
    // SAFETY: the caller's: what the engine reads next itself.
    let word = |at: usize| unsafe { (at as *const usize).read() };
    // How far the way of each of the last ones goes: the address of the next word on it, or 0.
    let mut on_the_way = [[0usize; APART]; WAY.len() + 1];
    let mut followed = 0;
    for i in 0..count + (WAY.len() + 1) * APART {
        // The farthest go on first, so that each place is free before the one behind it comes there.
        for step in (0..on_the_way.len()).rev() {
            let at = std::mem::take(&mut on_the_way[step][i % APART]);
            if at == 0 {
                continue;
            }
            let next = if step == 0 {
                // SAFETY: an object in the list; the engine reads these of each.
                let (kind, number) = unsafe { (((at + KIND) as *const u8).read(), ((at + NUMBER) as *const u32).read()) };
                if number == u32::MAX || OTHERS.contains(&kind) {
                    continue;
                }
                at + WAY[0]
            } else {
                let there = word(at);
                if !somewhere(there) {
                    continue;
                }
                there + WAY.get(step).copied().unwrap_or(LAST)
            };
            want(next);
            match on_the_way.get_mut(step + 1) {
                Some(place) => place[i % APART] = next,
                None => followed += 1,
            }
        }
        if i < count {
            let object = word(list + ENTRY_BYTES * i);
            if somewhere(object) {
                READ.iter().for_each(|at| want(object + at));
                on_the_way[0][i % APART] = object;
            }
        }
    }
    followed
}

extern "system" fn update(scene: usize) -> usize {
    for (count, list) in LISTS {
        // SAFETY: the engine's scene, which its own function reads the same way.
        unsafe {
            let (count, list) = (((scene + count) as *const u32).read(), ((scene + list) as *const usize).read());
            if count != 0 && somewhere(list) {
                ahead(list, count as usize);
            }
        }
    }
    // SAFETY: the function whose place this took.
    let engines: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(ENGINES.load(Acquire)) };
    engines(scene)
}

/// # Safety
/// The program of this build is mapped at `base` and nothing of it runs yet.
pub(super) unsafe fn install(base: usize) {
    if !super::on_unless_off("LARP_RAY_SCENE_AHEAD") {
        return;
    }
    // SAFETY: whole instructions at the beginning of a function with this signature; the bytes are compared.
    match unsafe { larp_loader::detour(base + AT, &ENTRY, &[], update as *const () as usize, &ENGINES) } {
        Ok(()) => tracing::info!("the engine: what it reads for the scene of the rays is asked for ahead (LARP_RAY_SCENE_AHEAD)"),
        Err(e) => tracing::warn!("the engine: what it reads for the scene of the rays comes when it is asked for: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory of the test's, at places that stay.
    fn block(words: &[(usize, usize)]) -> usize {
        let all: &'static mut [usize] = vec![0usize; 0xc00 / 8].leak();
        words.iter().for_each(|&(at, word)| all[at / 8] = word);
        all.as_ptr() as usize
    }

    #[test]
    fn every_object_is_followed_as_far_as_the_engine_would() {
        let object = |kind: u8, number: u32, model: usize| block(&[(8, model), (NUMBER, number as usize), (KIND, kind.into())]);
        let whole = || block(&[(0x50, block(&[(0, block(&[(0, block(&[]))]))]))]);
        // (Models that lead nowhere, a kind the engine does not follow, one that is not there, none at all.)
        let ends = [0, block(&[]), block(&[(0x50, block(&[]))]), block(&[(0x50, block(&[(0, 3)]))])];
        for count in [0, 1, APART - 1, APART, 5 * APART + 3, 1000] {
            let mut list = Vec::new();
            for i in 0..count {
                let of = match i % 8 {
                    n @ 0..4 => object(5, 7, ends[n]),
                    4 => object(OTHERS[i / 8 % 5], 7, whole()),
                    5 => object(5, u32::MAX, whole()),
                    6 => 0,
                    _ => object(5, 7, whole()),
                };
                list.extend([of, 0, 0]);
            }
            // SAFETY: a list of the test's.
            assert_eq!(unsafe { ahead(list.as_ptr() as usize, count) }, count / 8, "{count}");
        }
    }
}
