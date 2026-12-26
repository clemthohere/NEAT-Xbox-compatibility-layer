//! The contexts for the compute queues, which the recording threads share.
//!
//! The engine computes some passes beside its drawing, on the card's compute queues ([`super::beside`]). Whoever records one needs a second context for
//! it, and every context has one of twelve places in the record the engine keeps of each texture's state, in some five hundred instructions. Its own
//! five recording threads have two contexts each, which makes eleven with the render thread's. With eight threads there are three places left, so until
//! now such a pass went into the drawing's list there.
//!
//! But few jobs have such a pass, and a job is whole: what it computes is in a list of its own when it ends, whoever records the next. So those threads
//! have three such contexts between them ([`contexts_for`]), and a job that needs one has it as long as it is recorded.
//!
//! Which ones need one is found out ([`Use`]): a kind of job has one until it was recorded [`TRIES`] times without a use for it, and always once it had
//! one. Should another turn out to need one after all, it gets it then and there ([`late`]): before the engine's question whether a pass is computed
//! beside the drawing is answered ([`asks`]), or, where a pass knows that without asking, when it begins ([`LAST_PLACES`]).
//!
//! The first job of a frame that is not done must never wait for later ones, for those may wait for it ([`super::order`]). So the contexts go out in the
//! order in which the jobs were taken ([`Pool::lines_up`]), and whoever has one out of that order leaves the last for those in it ([`Pool::spares`]).
//!
//! `LARP_PC_BESIDE_SHARED=1` turns it on. It is of use with more than five recording threads only; with five every thread has its own.
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::render::engine::{COMPUTE_BLOCK, block};
use crate::title::{get, put};

/// So many contexts have a place in a texture's record.
const PLACES: usize = 12;
/// The engine numbers its kinds of jobs; there are fewer than so many.
const KINDS: usize = 256;
/// So often a kind of job is recorded with a context before it is believed that it does not need one.
const TRIES: u32 = 16;
/// What stands for a kind that does.
const NEEDS: u32 = u32::MAX;
/// How long a job that turned out to need a context waits for one. (Nobody promises it that those who have them do not wait for it.)
const PATIENCE: Duration = Duration::from_millis(100);

/// `mov cl, [the switch]` follows this call, which makes a recording thread's second context.
const MAKES: (usize, [u8; 5]) = (0x43C_39A3, [0xE8, 0x38, 0x50, 0x55, 0x01]);
const MAKES_TO: usize = 0x591_89E0;
/// `jne`, which goes on with the thread that has one; without, the thread is not begun and those after it neither. A jump from now on.
const GOES_ON: (usize, [u8; 2], [u8; 2]) = (0x43C_3930, [0x75, 0x09], [0xEB, 0x09]);
/// The call of what a recording thread does with a job: `(job, graphics context, compute context or null)`.
const RECORDS: (usize, [u8; 5]) = (0x43C_430F, [0xE8, 0x5C, 0, 0, 0]);
const RECORDS_TO: usize = 0x43C_4370;
/// `(bit) -> bool`: whether the pass of this bit is computed beside the drawing. All who ask end up here.
const ASKS: (usize, &[u8]) = (0x522_DDA0, &[0x56, 0x48, 0x83, 0xEC, 0x20]);
/// The switch for all of it, which the engine turned on when it began.
const SWITCH: usize = 0xA94_3959;

/// In a job, the kind's number. The name for the marks behind it.
const KIND_AT: usize = 8;
const NAME_AT: usize = 0x28;
/// Where a thread's block of data has the job's compute context.
const CONTEXT_AT: usize = 0x1108;
/// In a context: what it calls before a draw or dispatch, and with what.
const CALLS_AT: usize = 0x122C0;

/// What the engine does with a compute context when a job begins: this thread's state of it is unknown, and so is that of all (`-1`); it has a function
/// to call before a dispatch, if one was put down; and it begins with the job's name. And what ends its list.
const UNKNOWN: usize = 0x4FA_9340;
const UNKNOWN_ALL: usize = 0x4FA_8650;
const CALLS: usize = 0x9C3_B790;
const BEGINS: usize = 0x4E8_9C50;
const ENDS: usize = 0x4FB_3AB0;

/// The engine's functions that begin work in a compute context, and ours in front of them. The passes that do not ask come to one of them first.
type Begins = extern "system" fn(usize, usize, usize, usize) -> usize;
const LAST_PLACES: [(usize, &[u8], Begins); 3] = [
    (0x520_7E20, &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0, 0, 0], starts),
    (0x53D_5DB0, &[0x56, 0x57, 0x48, 0x81, 0xEC, 0x88, 0, 0, 0], starts_other),
    (0x4E6_B090, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], helper_of),
];

/// How many compute contexts there is room for beside the render thread's context and those of `threads` recording threads. (A single one cannot be
/// shared: it would always be the last.)
fn contexts_for(threads: usize) -> usize {
    match PLACES.saturating_sub(1 + threads).min(threads) {
        1 => 0,
        n => n,
    }
}

/// What is known of a kind of job.
#[derive(Default)]
struct Use {
    /// How often it was recorded without a use for a context, or [`NEEDS`].
    without: AtomicU32,
    /// Since the last line in the log: how often it was, how often it asked for one, and how often there was a list in it at its end.
    recorded: AtomicU32,
    asked: AtomicU32,
    listed: AtomicU32,
}

impl Use {
    fn needs(&self) -> bool {
        let n = self.without.load(Relaxed);
        n == NEEDS || n < TRIES
    }

    fn learns(&self, asked: bool, listed: bool) {
        self.recorded.fetch_add(1, Relaxed);
        self.asked.fetch_add(asked.into(), Relaxed);
        self.listed.fetch_add(listed.into(), Relaxed);
        if asked || listed {
            self.without.store(NEEDS, Relaxed);
        } else {
            // (Another thread's reading may come first: then this one is left out.)
            let n = self.without.load(Relaxed);
            if n < TRIES {
                let _ = self.without.compare_exchange(n, n + 1, Relaxed, Relaxed);
            }
        }
    }
}

#[derive(Default)]
struct Free {
    contexts: Vec<usize>,
    /// Whose turn it is among those that lined up.
    turn: u64,
}

struct Pool {
    free: Mutex<Free>,
    came: Condvar,
    /// How many there are, and how many are left when all who lined up have one (below nought: so many wait).
    made: AtomicUsize,
    left: AtomicIsize,
    /// How many lined up.
    lined: AtomicU64,
    kinds: [Use; KINDS],
    /// Since the last line in the log: how long jobs waited for a context, all together and the longest (microseconds); and how many got one late, and
    /// how many of those none.
    waited: AtomicU64,
    longest: AtomicU64,
    late: AtomicU32,
    refused: AtomicU32,
}

impl Pool {
    const fn new() -> Pool {
        Pool {
            free: Mutex::new(Free { contexts: Vec::new(), turn: 0 }),
            came: Condvar::new(),
            made: AtomicUsize::new(0),
            left: AtomicIsize::new(0),
            lined: AtomicU64::new(0),
            kinds: [const { Use { without: AtomicU32::new(0), recorded: AtomicU32::new(0), asked: AtomicU32::new(0), listed: AtomicU32::new(0) } }; KINDS],
            waited: AtomicU64::new(0),
            longest: AtomicU64::new(0),
            late: AtomicU32::new(0),
            refused: AtomicU32::new(0),
        }
    }

    fn free(&self) -> MutexGuard<'_, Free> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has(&self, context: usize) {
        self.free().contexts.push(context);
        self.made.fetch_add(1, Relaxed);
        self.left.fetch_add(1, Relaxed);
    }

    fn needs(&self, kind: usize) -> bool {
        self.made.load(Relaxed) != 0 && self.kinds.get(kind).is_some_and(Use::needs)
    }

    /// A job that needs a context was taken: its number in the line. (Whoever takes one has the ring of the jobs locked, so the numbers go up with them.)
    /// None if it is taken ahead of its turn and no context can be spared for that.
    fn lines_up(&self, ahead: bool) -> Option<u64> {
        if !ahead {
            self.left.fetch_sub(1, Relaxed);
        } else if !self.spares() {
            return None;
        }
        Some(self.lined.fetch_add(1, Relaxed))
    }

    /// Puts one aside for a job out of the order, unless it is the last: an earlier job may need that, and this one may have to wait for the earlier.
    fn spares(&self) -> bool {
        let mut left = self.left.load(Relaxed);
        while left > 1 {
            match self.left.compare_exchange_weak(left, left - 1, Relaxed, Relaxed) {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
        false
    }

    /// The context for a job that lined up, and how long that took (microseconds).
    fn wait(&self, number: u64) -> (usize, u32) {
        let began = Instant::now();
        let mut free = self.free();
        let context = loop {
            if free.turn == number
                && let Some(context) = free.contexts.pop()
            {
                break context;
            }
            free = self.came.wait(free).unwrap_or_else(PoisonError::into_inner);
        };
        free.turn += 1;
        // (The next in line may find another.)
        let more = !free.contexts.is_empty();
        drop(free);
        if more {
            self.came.notify_all();
        }
        (context, self.stood(began))
    }

    /// One for a job that did not line up.
    fn at_once(&self, patience: Duration) -> Option<usize> {
        let began = Instant::now();
        let (mut free, gone) = self.came.wait_timeout_while(self.free(), patience, |_| !self.spares()).unwrap_or_else(PoisonError::into_inner);
        // (One that was put aside is there: `left` goes up after a context came back.)
        let context = if gone.timed_out() { None } else { free.contexts.pop() };
        drop(free);
        self.stood(began);
        let which = if context.is_some() { &self.late } else { &self.refused };
        which.fetch_add(1, Relaxed);
        context
    }

    fn gives_back(&self, context: usize) {
        self.free().contexts.push(context);
        self.left.fetch_add(1, Relaxed);
        self.came.notify_all();
    }

    fn stood(&self, since: Instant) -> u32 {
        let us = since.elapsed().as_micros() as u64;
        self.waited.fetch_add(us, Relaxed);
        self.longest.fetch_max(us, Relaxed);
        us.min(u32::MAX.into()) as u32
    }

    fn line(&self, name: impl Fn(usize) -> String) -> Option<String> {
        let (mut jobs, mut with, mut kinds) = (0, 0, Vec::new());
        for (n, k) in self.kinds.iter().enumerate() {
            let [recorded, asked, listed] = [&k.recorded, &k.asked, &k.listed].map(|c| c.swap(0, Relaxed));
            jobs += recorded;
            if k.needs() && recorded != 0 {
                with += recorded;
                kinds.push((recorded, format!("{} {recorded}/{asked}/{listed}", name(n))));
            }
        }
        if jobs == 0 {
            return None;
        }
        kinds.sort_by_key(|k| std::cmp::Reverse(k.0));
        let ms = |us: &AtomicU64| us.swap(0, Relaxed) as f64 / 1000.0;
        Some(format!(
            "computed beside the drawing: {} contexts for all recording threads; {with} of {jobs} jobs had one (and asked for it, and used it: {}); they waited {:.1} ms, the longest {:.2} ms; \
             {} got one late, {} none",
            self.made.load(Relaxed),
            kinds.into_iter().map(|k| k.1).collect::<Vec<_>>().join(", "),
            ms(&self.waited),
            ms(&self.longest),
            self.late.swap(0, Relaxed),
            self.refused.swap(0, Relaxed),
        ))
    }
}

static POOL: Pool = Pool::new();
/// Where the program is, once all of it is in place; and how many contexts there may be.
static BASE: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
/// How often the engine wanted to make one.
static WANTED: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicUsize = AtomicUsize::new(0);
static STARTS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
static NAMES: OnceLock<&'static [(u32, &'static str)]> = OnceLock::new();

/// The job a recording thread is in.
#[derive(Clone, Copy)]
struct Job {
    at: usize,
    kind: usize,
    /// Its context, if it has one, and whether it got that when it had begun: then its list is ours to end, and whether it has.
    context: usize,
    late: bool,
    ended: bool,
    /// It asked for one. And there was none to be had.
    asked: bool,
    refused: bool,
    /// How long it waited for its context before it began, in microseconds.
    stood: u32,
}

thread_local! {
    /// The number in the line of the job this thread took; none if that does not need a context. (`None`: nobody said that it took one.)
    static NUMBER: Cell<Option<Option<u64>>> = const { Cell::new(None) };
    static JOB: Cell<Option<Job>> = const { Cell::new(None) };
}

fn base() -> usize {
    BASE.load(Acquire)
}

/// A function of the engine's.
fn function(rva: usize) -> usize {
    base() + rva
}

/// Whether a job of this kind would have to wait for a context now.
pub(super) fn waits(kind: usize) -> bool {
    POOL.needs(kind) && POOL.left.load(Relaxed) <= 0
}

/// The calling thread, which has the ring locked, takes a job of this kind out of it, ahead of its turn or not. Whether it may: not ahead if there is no
/// context to spare for it.
pub(super) fn takes(kind: usize, ahead: bool) -> bool {
    let number = POOL.needs(kind).then(|| POOL.lines_up(ahead));
    if number == Some(None) {
        return false;
    }
    NUMBER.set(Some(number.flatten()));
    true
}

/// How long the calling thread's job waited for a context before it began, in microseconds.
pub(super) fn stood() -> u32 {
    JOB.get().map_or(0, |j| j.stood)
}

/// How the contexts were used since the last time, for the log.
pub(crate) fn line() -> Option<String> {
    POOL.line(|kind| {
        let names = NAMES.get().copied().unwrap_or_default();
        names.iter().find(|(id, _)| *id as usize == kind).map_or_else(|| format!("job {kind}"), |(_, name)| name.to_string())
    })
}

/// In place of the engine's call that makes a recording thread's compute context: null for all but the first few.
extern "system" fn makes(what: usize) -> usize {
    let n = WANTED.fetch_add(1, Relaxed);
    if n >= MOST.load(Relaxed) {
        return 0;
    }
    // SAFETY: the function the call was to, with its argument.
    let context = unsafe { std::mem::transmute::<usize, extern "system" fn(usize) -> usize>(function(MAKES_TO))(what) };
    if context != 0 {
        POOL.has(context);
    } else if POOL.made.load(Relaxed) == 0 {
        tracing::warn!("the engine: no context for its compute queues: nothing is computed beside the drawing");
        // SAFETY: the engine's switch, a byte.
        unsafe { put(function(SWITCH), 0u8) };
    }
    context
}

/// In place of a recording thread's call for a job.
extern "system" fn records(job: usize, graphics: usize, own: usize) {
    // SAFETY: the function the call was to, with its arguments, or another context of the same sort, which this thread has alone.
    let engines = |context: usize| unsafe {
        std::mem::transmute::<usize, extern "system" fn(usize, usize, usize)>(function(RECORDS_TO))(job, graphics, context);
    };
    if POOL.made.load(Relaxed) == 0 {
        return engines(own);
    }
    // SAFETY: a job of the engine's, which has its kind's number there.
    let kind = unsafe { get::<u32>(job + KIND_AT) } as usize;
    let number = NUMBER.take().unwrap_or_else(|| POOL.needs(kind).then(|| POOL.lines_up(false)).flatten());
    let (context, stood) = number.map_or((0, 0), |n| POOL.wait(n));
    JOB.set(Some(Job { at: job, kind, context, late: false, ended: false, asked: false, refused: false, stood }));
    engines(context);
    ends();
    let Some(done) = JOB.take() else { return };
    if done.context != 0 {
        // SAFETY: this thread's own field, which the engine sets for each job; a field of the context's, which the engine clears for those it gave out.
        unsafe {
            put(super::thread_block() + CONTEXT_AT, 0usize);
            if done.late {
                put(done.context + CALLS_AT, [0u64; 2]);
            }
        }
        POOL.gives_back(done.context);
    }
}

/// What the calling thread records of its job is all recorded: the engine is about to end its lists.
pub(super) fn ends() {
    let Some(mut job) = JOB.get().filter(|j| !j.ended) else { return };
    job.ended = true;
    let mut listed = false;
    if job.context != 0 {
        // SAFETY: a context of the engine's this thread has.
        listed = unsafe { get::<usize>(job.context + COMPUTE_BLOCK + block::LIST) } != 0;
        if job.late {
            // SAFETY: as above; the engine does so itself for one it gave out.
            unsafe { std::mem::transmute::<usize, extern "system" fn(usize)>(function(ENDS))(job.context) };
        }
    }
    if let Some(k) = POOL.kinds.get(job.kind) {
        k.learns(job.asked, listed);
    }
    JOB.set(Some(job));
}

/// The calling thread's job needs a context: whether it has one now, or needs none of ours.
fn late() -> bool {
    let Some(mut job) = JOB.get().filter(|j| !j.ended) else { return true };
    if job.context == 0 && !job.refused {
        match POOL.at_once(PATIENCE) {
            Some(context) => {
                (job.context, job.late) = (context, true);
                // SAFETY: what the engine does for a context when a job begins, on the job's thread, with one of its contexts nobody else has.
                unsafe {
                    put(super::thread_block() + CONTEXT_AT, context);
                    std::mem::transmute::<usize, extern "system" fn()>(function(UNKNOWN))();
                    std::mem::transmute::<usize, extern "system" fn(u32)>(function(UNKNOWN_ALL))(u32::MAX);
                    let calls: usize = get(function(CALLS));
                    if calls != 0 {
                        std::mem::transmute::<usize, extern "system" fn(usize)>(calls)(context);
                    }
                    std::mem::transmute::<usize, extern "system" fn(usize, usize)>(function(BEGINS))(context, job.at + NAME_AT);
                }
            }
            None => job.refused = true,
        }
    }
    job.asked = true;
    JOB.set(Some(job));
    job.context != 0
}

/// In place of the engine's function that says whether a pass is computed beside the drawing. If so, the job that asks needs a context.
extern "system" fn asks(bit: u32) -> bool {
    // SAFETY: the function this stands in for, with its argument.
    unsafe { std::mem::transmute::<usize, extern "system" fn(u32) -> bool>(ASKED.load(Acquire))(bit) && late() }
}

/// For the functions that begin work in a context that should be there.
fn begins(which: usize, mut arguments: [usize; 4], context: usize) -> usize {
    if arguments[context] == 0 {
        arguments[context] = JOB.get().filter(|_| late()).map_or(0, |_| JOB.get().map_or(0, |j| j.context));
        if arguments[context] == 0 {
            return 0;
        }
    }
    let [a, b, c, d] = arguments;
    // SAFETY: the function this stands in for, with its arguments, or a context of the same sort for none.
    unsafe { std::mem::transmute::<usize, Begins>(STARTS[which].load(Acquire))(a, b, c, d) }
}
extern "system" fn starts(a: usize, context: usize, c: usize, d: usize) -> usize {
    begins(0, [a, context, c, d], 1)
}
extern "system" fn starts_other(a: usize, context: usize, c: usize, d: usize) -> usize {
    begins(1, [a, context, c, d], 1)
}
extern "system" fn helper_of(context: usize, b: usize, c: usize, d: usize) -> usize {
    begins(2, [context, b, c, d], 0)
}

/// Puts it in place for `threads` recording threads. How many contexts they share: none if it is not wanted or there is no room, and the engine's switch
/// has to be off then.
///
/// # Safety
/// The program of this build is mapped at `base`, nothing of it runs yet, and it will have so many recording threads.
pub(super) unsafe fn install(base: usize, threads: usize, names: &'static [(u32, &'static str)]) -> usize {
    let most = contexts_for(threads);
    if most == 0 || !std::env::var("LARP_PC_BESIDE_SHARED").is_ok_and(|v| matches!(v.trim(), "1" | "on")) {
        return 0;
    }
    BASE.store(base, Release);
    MOST.store(most, Relaxed);
    let _ = NAMES.set(names);
    // SAFETY: by contract; all bytes are compared first. Until a context is made each of ours does what the engine's did.
    let placed = unsafe {
        super::change(base, GOES_ON.0, &GOES_ON.1, &GOES_ON.2, "threads without a compute context")
            .and_then(|()| call(base, &MAKES, makes as *const () as usize))
            .and_then(|()| call(base, &RECORDS, records as *const () as usize))
            .and_then(|()| put_before(base, ASKS.0, ASKS.1, asks as *const () as usize, &ASKED))
            .and_then(|()| LAST_PLACES.iter().zip(&STARTS).try_for_each(|(&(rva, entry, ours), original)| put_before(base, rva, entry, ours as usize, original)))
    };
    match placed {
        Ok(()) => most,
        Err(why) => {
            tracing::warn!("{why}; nothing is computed beside the drawing");
            0
        }
    }
}

/// # Safety
/// See [`install`].
pub(super) unsafe fn call(base: usize, (rva, is): &(usize, [u8; 5]), ours: usize) -> Result<(), String> {
    // SAFETY: by contract.
    unsafe { larp_loader::call_site(base + rva, is, ours) }.map_err(|e| format!("the engine: a call at +{rva:#x}: {e}"))
}

/// # Safety
/// See [`install`].
unsafe fn put_before(base: usize, rva: usize, entry: &[u8], ours: usize, original: &AtomicUsize) -> Result<(), String> {
    // SAFETY: by contract.
    unsafe { larp_loader::detour(base + rva, entry, &[], ours, original) }.map_err(|e| format!("the engine: a function at +{rva:#x}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_context_has_a_place() {
        assert_eq!([5, 6, 7, 8, 11, 12].map(contexts_for), [5, 5, 4, 3, 0, 0]);
        assert_eq!([9, 10].map(contexts_for), [2, 0]);
        assert!((5..12).all(|threads| 1 + threads + contexts_for(threads) <= PLACES));
    }

    #[test]
    fn a_kind_keeps_its_context_once_it_had_a_use_for_it() {
        let (never, late) = (Use::default(), Use::default());
        for _ in 0..TRIES {
            assert!(never.needs(), "nobody knows yet");
            never.learns(false, false);
        }
        assert!(!never.needs());
        never.learns(false, false);
        assert!(!never.needs());
        (0..TRIES).for_each(|_| late.learns(false, false));
        late.learns(true, false);
        (0..2 * TRIES).for_each(|_| late.learns(false, false));
        assert!(late.needs());
    }

    #[test]
    fn the_first_that_lined_up_is_the_first_to_have_one() {
        let pool = Pool::new();
        assert!(!pool.needs(1), "there is none yet");
        pool.has(0x100);
        pool.has(0x200);
        assert!(pool.needs(1));
        let numbers: Vec<_> = (0..3).map(|_| pool.lines_up(false).unwrap()).collect();
        assert_eq!(pool.left.load(Relaxed), -1);
        let got = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            // The last in line comes first, and waits.
            for &n in numbers.iter().rev() {
                let (pool, got) = (&pool, &got);
                s.spawn(move || {
                    let (context, _) = pool.wait(n);
                    got.lock().unwrap().push(n);
                    std::thread::sleep(Duration::from_millis(5));
                    pool.gives_back(context);
                });
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let got = got.into_inner().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[2], 2, "{got:?}: it had to wait for another's");
        assert_eq!(pool.left.load(Relaxed), 2);
    }

    #[test]
    fn the_last_one_is_for_the_order() {
        let pool = Pool::new();
        pool.has(0x100);
        assert_eq!((pool.at_once(Duration::from_millis(1)), pool.lines_up(true)), (None, None));
        pool.has(0x200);
        pool.has(0x300);
        // One late and one ahead of its turn, and that is all; whoever lines up in the order has the last.
        let late = pool.at_once(Duration::ZERO).unwrap();
        let ahead = pool.lines_up(true).unwrap();
        assert_eq!((pool.at_once(Duration::from_millis(1)), pool.lines_up(true)), (None, None));
        let in_order = pool.lines_up(false).unwrap();
        let mut all = [late, pool.wait(ahead).0, pool.wait(in_order).0];
        all.sort();
        assert_eq!(all, [0x100, 0x200, 0x300]);
        assert_eq!((pool.left.load(Relaxed), pool.late.load(Relaxed), pool.refused.load(Relaxed)), (0, 1, 2));
        all.iter().for_each(|&context| pool.gives_back(context));
        assert_eq!(pool.left.load(Relaxed), 3);
    }
}
