//! Copies of title memory that a title thread leaves to threads of ours, so
//! that it goes on at once: the bytes of a big unlock (`crate::shadow`,
//! `LARP_UNLOCK_COPY_BEHIND`) and the transient pages a batch releases
//! (`crate::heapfeed`, `LARP_HEAP_PAGES_BEHIND`).
//!
//! Each is done by the first of [`THREADS`] kept threads to come, or by the
//! thread that needs it done ([`help`]), which takes what is still queued
//! before it waits: no submission waits for a thread that has not woken.
//! Who leaves a copy also keeps count of it and says when it must be done.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};

/// The title leaves copies on one or two threads at once.
const THREADS: usize = 2;

type Job = Box<dyn FnOnce() + Send>;

struct Line {
    jobs: VecDeque<Job>,
    /// Threads of ours that wait for one.
    idle: usize,
}

static LINE: Mutex<Line> = Mutex::new(Line { jobs: VecDeque::new(), idle: 0 });
static MORE: Condvar = Condvar::new();

thread_local! {
    static OURS: Cell<bool> = const { Cell::new(false) };
}

/// Whether this is one of the threads copies are left to, and not one that
/// helps itself to a copy it waits for.
pub(crate) fn on_ours() -> bool {
    OURS.get()
}

fn line() -> std::sync::MutexGuard<'static, Line> {
    LINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the threads, once. Whether copies are left to them at all: only
/// where the layer's threads have processors of their own, since elsewhere
/// they would run in the title's way.
pub(crate) fn ready() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::host::layer_cores_apart();
        if on {
            for i in 0..THREADS {
                if let Err(e) = std::thread::Builder::new().name(format!("larp-copy-{i}")).spawn(serve) {
                    tracing::warn!(error = %e, "copies of title memory: a thread less to make them");
                }
            }
        }
        on
    })
}

fn serve() {
    OURS.set(true);
    loop {
        let job = {
            let mut line = line();
            loop {
                if let Some(job) = line.jobs.pop_front() {
                    break job;
                }
                let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
                line.idle += 1;
                line = MORE.wait(line).unwrap_or_else(|e| e.into_inner());
                line.idle -= 1;
            }
        };
        job();
    }
}

/// Leaves `job` to our threads.
pub(crate) fn leave(job: impl FnOnce() + Send + 'static) {
    // What the title stored past the cache is in memory before another
    // thread is told of it.
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a fence, in every x86-64 processor.
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
    let mut line = line();
    line.jobs.push_back(Box::new(job));
    let wake = line.idle != 0;
    drop(line);
    if wake {
        MORE.notify_one();
    }
}

/// Runs the oldest copy no thread has begun, if there is one, on this thread.
pub(crate) fn help_one() -> bool {
    let job = line().jobs.pop_front();
    job.map(|job| job()).is_some()
}

/// Runs every copy no thread has begun on this thread.
pub(crate) fn help() {
    while help_one() {}
}
