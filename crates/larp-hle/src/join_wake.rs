//! Wakes the title's sleeping job workers when its main thread starts to wait
//! for them (`LARP_JOIN_WAKE`).
//!
//! When the title queues jobs it wakes one worker for every sixteen, which
//! suits the console's seven cores: the woken ones work the queue down. On a
//! PC most workers then sleep on while the main thread waits for the graph.
//! Before that wait (the title's 0x5098940, and an event wait at 0x5DF640) the
//! jobs still queued in the two pools the frame's graphs use are counted, and
//! as many workers are woken with the title's own function, up to all of a
//! pool. What the first pool cannot take goes to the pool it is linked to, as
//! the title does it.
//!
//! Only the main thread's waits count. It is known by the wait for the world's
//! graph (the call that returns to 0x67B779).
//!
//! Adapted from larp-more-better v0.8.1 (GPL-3.0-or-later,
//! <https://github.com/larp-more-better/larp-more-better>),
//! `crates/larp-hle/src/joinwake.rs`. Left out are its statistics, which it
//! times on every wait by default, and the rise of the main thread's priority
//! that came with them.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

use larp_loader::callhook::{self, Regs};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

/// The wait for a task graph: `rcx` the graph.
const WAIT: usize = 0x509_8940;
const WAIT_ENTRY: [u8; 5] = [0x56, 0x48, 0x83, 0xEC, 0x20];
/// Where the main thread's wait for the world's graph returns to.
const WORLD_WAIT_RETURN: usize = 0x67_B779;
/// In a graph: jobs not done yet, and its nodes.
const GRAPH_LEFT: usize = 0x48;
const GRAPH_NODES: usize = 0xB0;

/// `call 1784D0h`, the title's way to an infinite `WaitForSingleObject`.
const EVENT_WAIT: usize = 0x5D_F640;
const EVENT_WAIT_CALL: [u8; 5] = [0xE8, 0x8B, 0x8E, 0xB9, 0xFF];
const EVENT_WAIT_TO: usize = 0x17_84D0;

/// `wake(pool, workers)`: sees to it that so many of the pool's workers are
/// awake.
const WAKE: usize = 0x4DA_4240;
const WAKE_ENTRY: [u8; 33] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0x71, 0x14, 0x48, 0x85, 0xF6, 0x74, 0x79, 0x48,
    0x8B, 0x01, 0x39, 0xF2, 0x49, 0x89, 0xF0, 0x0F, 0x4D, 0xD6, 0x49, 0xC1, 0xE0, 0x06,
];
/// The pop of a pool, whose code has the queues' layout.
const POP: usize = 0x4D9_D9F0;
const POP_ENTRY: [u8; 33] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x63, 0x79, 0x18, 0x48, 0x85, 0xFF, 0x78, 0x44, 0x48, 0x69, 0xDF,
    0x08, 0x60, 0x00, 0x00, 0x48, 0x89, 0xCE, 0x48, 0xFF, 0xC7, 0x48, 0x8B, 0x4E, 0x08,
];

/// The title's four job pools.
const POOLS: usize = 0x71B_FD00;
const POOL_STRIDE: usize = 0x40;
/// In a pool: its workers, its queues (one a priority), its number, how many
/// workers it has, its last queue's number, and the pool that takes its
/// overflow.
const WORKERS: usize = 0x00;
const QUEUES: usize = 0x08;
const NUMBER: usize = 0x10;
const WORKER_COUNT: usize = 0x14;
const LAST_QUEUE: usize = 0x18;
const LINK: usize = 0x28;
/// A worker's bytes, and in them whether it is awake.
const WORKER_STRIDE: usize = 0x40;
const AWAKE: usize = 0x10;
/// A queue's bytes, which start with its push and pop counts, and its jobs.
const QUEUE_STRIDE: usize = 0x6008;
const QUEUE_JOBS: u32 = 2048;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The main thread's id, once it is known.
static MAIN: AtomicU32 = AtomicU32::new(0);

/// A pool's workers and the jobs queued for them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pool {
    workers: u32,
    awake: u32,
    queued: u32,
}

/// How many workers to have awake in a pool, `None` where that wakes none,
/// and how many jobs are left for the pool it is linked to.
fn plan(pool: Pool) -> (Option<u32>, u32) {
    let wanted = pool.awake + pool.queued;
    let ask = wanted.min(pool.workers);
    ((ask > pool.awake).then_some(ask), wanted - ask)
}

/// Jobs in a queue. The counts are read apart, so a pop seen before its push
/// gives a difference no queue can hold.
fn queued(push: u32, pop: u32) -> u32 {
    Some(push.wrapping_sub(pop)).filter(|&jobs| jobs <= QUEUE_JOBS).unwrap_or(0)
}

/// # Safety
/// `at` is a mapped, aligned `u32` of the title's.
unsafe fn live(at: usize) -> u32 {
    // SAFETY: the caller's address; the title writes it from other threads.
    unsafe { AtomicU32::from_ptr(at as *mut u32) }.load(Relaxed)
}

/// The pool at `pool`, `None` until the title has made it.
///
/// # Safety
/// `pool` is one of the title's four.
unsafe fn read(pool: usize, number: usize) -> Option<Pool> {
    // SAFETY: a pool object of the image's, whose arrays the title makes with
    // it, before its threads, and keeps.
    unsafe {
        let pointer = |at: usize| ((pool + at) as *const usize).read_volatile();
        let (workers, queues) = (pointer(WORKERS), pointer(QUEUES));
        let (count, last) = (live(pool + WORKER_COUNT), live(pool + LAST_QUEUE));
        if workers == 0 || queues == 0 || live(pool + NUMBER) as usize != number || count > 64 || last > 15 {
            return None;
        }
        Some(Pool {
            workers: count,
            awake: (0..count as usize).map(|i| live(workers + i * WORKER_STRIDE + AWAKE).min(1)).sum(),
            queued: (0..=last as usize)
                .map(|i| queues + i * QUEUE_STRIDE)
                .map(|queue| queued(live(queue), live(queue + 4)))
                .sum(),
        })
    }
}

/// Wake a worker for each job queued in the first two pools.
fn wake() {
    let base = BASE.load(Relaxed);
    let at = |number: usize| base + POOLS + number * POOL_STRIDE;
    // SAFETY: `wake` of the build `install` checked, called as the title does.
    let wake = |number: usize, workers: u32| unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, u32)>(base + WAKE)(at(number), workers)
    };
    let mut over = [0; 4];
    for number in 0..2 {
        // SAFETY: one of the four pools.
        let Some(mut pool) = (unsafe { read(at(number), number) }) else { continue };
        pool.queued += over[number];
        let (ask, left) = plan(pool);
        if let Some(workers) = ask {
            wake(number, workers);
        }
        if number != 0 || left == 0 {
            continue;
        }
        // SAFETY: the pool's link: none, or another of the four.
        let link = unsafe { ((at(0) + LINK) as *const usize).read_volatile() };
        match (1..4).find(|&other| at(other) == link) {
            Some(1) => over[1] = left,
            Some(other) => {
                // SAFETY: one of the four pools.
                let pool = unsafe { read(link, other) }.map(|pool| Pool { queued: left, ..pool });
                if let Some(workers) = pool.and_then(|pool| plan(pool).0) {
                    wake(other, workers);
                }
            }
            None => {}
        }
    }
}

fn is_main() -> bool {
    // SAFETY: always safe to ask.
    MAIN.load(Relaxed) == unsafe { GetCurrentThreadId() }
}

unsafe extern "C" fn waits(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let (graph, ret) = unsafe { ((*regs).rcx as usize, (*regs).ret as usize) };
    if ret == BASE.load(Relaxed) + WORLD_WAIT_RETURN && MAIN.load(Relaxed) == 0 {
        // SAFETY: always safe to ask.
        MAIN.store(unsafe { GetCurrentThreadId() }, Relaxed);
    }
    if graph == 0 || !is_main() {
        return;
    }
    // SAFETY: the title's graph, which its own function reads next.
    if unsafe { live(graph + GRAPH_LEFT) != 0 && live(graph + GRAPH_NODES) != 0 } {
        wake();
    }
}

unsafe extern "system" fn event_wait(event: usize) -> u32 {
    if is_main() {
        wake();
    }
    // SAFETY: the function this stands in for, with its argument.
    unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> u32>(BASE.load(Relaxed) + EVENT_WAIT_TO)(event)
    }
}

/// Hook the main thread's waits of build 1.0.2.1, before the title's threads
/// start.
pub fn install_for(blake3_hex: &str, base: usize) {
    if blake3_hex != crate::native_actions::BUILD {
        return;
    }
    // SAFETY: the mapped title image of the build the addresses are of.
    let is = |rva: usize, bytes: &[u8]| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) } == bytes;
    if !is(WAKE, &WAKE_ENTRY) || !is(POP, &POP_ENTRY) {
        tracing::warn!("join wake: the title's job pools are not as expected, its workers are left alone");
        return;
    }
    BASE.store(base, Relaxed);
    // SAFETY: as above, before the title's threads run; both check the bytes
    // they replace.
    let placed = unsafe {
        callhook::hook_entry(base + WAIT, &WAIT_ENTRY, waits).map_err(|e| e.to_string()).and_then(|()| {
            larp_loader::call_site(base + EVENT_WAIT, &EVENT_WAIT_CALL, event_wait as *const () as usize)
                .map_err(|e| e.to_string())
        })
    };
    match placed {
        Ok(()) => tracing::info!("join wake: workers are woken for what the main thread waits for"),
        Err(e) => tracing::warn!("join wake: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_is_woken_for_each_queued_job() {
        let pool = |awake, queued| Pool { workers: 6, awake, queued };
        assert_eq!(plan(pool(1, 0)), (None, 0));
        assert_eq!(plan(pool(1, 2)), (Some(3), 0));
        assert_eq!(plan(pool(0, 6)), (Some(6), 0));
        // All awake, or more jobs than workers: the rest is for the link.
        assert_eq!(plan(pool(6, 3)), (None, 3));
        assert_eq!(plan(pool(2, 9)), (Some(6), 5));
    }

    #[test]
    fn a_queue_holds_what_was_pushed_and_not_popped() {
        assert_eq!(queued(10, 4), 6);
        assert_eq!(queued(1, u32::MAX), 2);
        assert_eq!(queued(QUEUE_JOBS, 0), QUEUE_JOBS);
        assert_eq!(queued(3, 4), 0);
    }

    #[test]
    fn the_event_waits_call_names_the_function_it_ends_in() {
        let rel = i32::from_le_bytes(EVENT_WAIT_CALL[1..].try_into().unwrap());
        assert_eq!((EVENT_WAIT as i64 + 5 + rel as i64) as usize, EVENT_WAIT_TO);
    }

    /// A pool made as the title makes it.
    #[test]
    fn a_pool_is_read_from_the_titles_layout() {
        let workers = [[1u32, 0], [0, 0], [1, 0]].map(|[awake, _]| {
            let mut worker = [0u32; WORKER_STRIDE / 4];
            worker[AWAKE / 4] = awake;
            worker
        });
        let mut queues = vec![0u32; 2 * QUEUE_STRIDE / 4];
        (queues[0], queues[1]) = (7, 5);
        (queues[QUEUE_STRIDE / 4], queues[QUEUE_STRIDE / 4 + 1]) = (4, 1);
        let mut pool = [0usize; POOL_STRIDE / 8];
        pool[WORKERS / 8] = workers.as_ptr() as usize;
        pool[QUEUES / 8] = queues.as_ptr() as usize;
        pool[NUMBER / 8] = 1 | 3 << 32;
        pool[LAST_QUEUE / 8] = 1;
        let at = pool.as_mut_ptr();
        // SAFETY: the pool above.
        unsafe {
            assert_eq!(read(at as usize, 1), Some(Pool { workers: 3, awake: 2, queued: 5 }));
            assert_eq!(read(at as usize, 0), None, "another pool's number");
            at.add(WORKERS / 8).write(0);
            assert_eq!(read(at as usize, 1), None, "not made yet");
        }
    }
}
