//! `LARP_SUBMIT_AHEAD` (on by default; `0`, `off`, `false` or `no` turns it
//! off): offloads the title's queue submissions and
//! subsequent queue `Signal`/`Wait` calls onto a dedicated layer thread
//! (`larp-submit-ahead`), preserving strict call order while letting the
//! title's `ExecuteCommandLists` return as soon as host-side command lists are
//! detached.
//!
//! Ported from LarpCity PR #5706 (`LARP_SUBMIT_AHEAD`, GPL-3.0-or-later) and
//! adapted to VODKA's queue (`VecDeque<Held>`, `WAITING_LEN` mirror,
//! `Releaser::Queue` pass accounting).
//!
//! What runs where:
//! - On the title's thread, at `ExecuteCommandLists`: what touches the title's
//!   lists (`crate::list::detach`, `detach_parts` from the first list cut at a
//!   memory-value wait, and frame-generation's note of an upscaler dispatch).
//!   The title may reset its lists immediately once the call returns: the
//!   detached host sides (`crate::list::Detached`: its `HostList`, upload
//!   memory and draw state) are owned by the queued call, exactly as with a
//!   submission a waiting queue holds (`Held::Run`, "the title may reset the
//!   list meanwhile").
//! - On `larp-submit-ahead`, in the order of the title's calls across all
//!   queues: submission preparation and host `ExecuteCommandLists`
//!   (`crate::queue::Ahead::run`), plus any queue `Signal` or `Wait` made while
//!   queued calls are still pending.
//! - But for the submissions passed by (`LARP_SUBMIT_AHEAD_PASS`, on unless
//!   `0`): one whose lists are still being translated and that could not go to
//!   the card if they were done, because its queue stands at a wait or its
//!   first list begins with one, lets the calls on other queues go first
//!   ([`next`]). Each queue's own calls keep their order. The title said how
//!   its queues' work is ordered with those waits, and the card gets such a
//!   submission behind the others either way. Before, the main submission of
//!   most frames stood 1 to 2 ms behind such a list of the compute queue's.
//!
//! Drain points ([`drain`]) where the title thread waits until every call
//! queued so far has executed: `PresentX`, final queue `Release`, blocking
//! `SetEventOnCompletion` with no event handle, and a null-queue
//! `ExecuteCommandLists`. (Upstream also drains on queue `Suspend`; this tree
//! has no queue suspend method, so there is no such drain point here.)
//! Fences still signal when their flights land after the worker submits them,
//! so title fence waits remain ordered.
//!
//! Lease lifetimes are thread-independent: [`keep_small`](crate::host)'s
//! `(lease, list)` holds and `Deferred::copies_held` travel with the
//! detached lists and are kept until the flight the worker's `execute_late`
//! starts lands, whichever thread started it. `cardzones::frame()` runs on
//! the title's present after the present drain, so no detached list can race
//! it.
//!
//! Disabled automatically when `LARP_GPU_TIMING` is enabled (no late flights).
//! Logs a periodic summary line alongside the frame line ([`line`]).

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed, Ordering::SeqCst, fence};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Maximum queued calls before the title thread waits for room (counted).
const MOST_QUEUED: usize = 64;

/// Whether a switch value turns a default-on feature off (`0`, `off`,
/// `false`, `no`; any case, surrounding blanks ignored).
fn opted_out(v: &str) -> bool {
    let v = v.trim();
    v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
}

/// A default-on switch's state for its value (`None`: unset): on unless
/// [`opted_out`].
fn default_on(value: Option<&str>) -> bool {
    !value.is_some_and(opted_out)
}

/// Whether `LARP_SUBMIT_AHEAD` is active: on by default; `0|off|false|no`
/// turns it off. Read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("LARP_SUBMIT_AHEAD").ok();
        if !default_on(asked.as_deref()) {
            tracing::info!("submit ahead (LARP_SUBMIT_AHEAD=0): title queue calls run on the title's threads");
            return false;
        }
        if !crate::host::late() {
            // A warning only when it was asked for by name.
            if asked.is_some() {
                tracing::warn!("submit ahead (LARP_SUBMIT_AHEAD): requires late submission, and LARP_GPU_TIMING is set; off");
            } else {
                tracing::info!("submit ahead (LARP_SUBMIT_AHEAD): off while LARP_GPU_TIMING is set (no late submission)");
            }
            return false;
        }
        tracing::info!(
            "submit ahead (LARP_SUBMIT_AHEAD, default on): title queue calls run in order on larp-submit-ahead; \
             ExecuteCommandLists returns once host lists are detached"
        );
        true
    })
}

/// The submit worker's own switches, on by default
/// (`LARP_SUBMIT_AHEAD_SEND_AS_PREPARED`, `LARP_SUBMIT_AHEAD_UNTHROTTLE`).
fn enabled(name: &str) -> bool {
    default_on(std::env::var(name).ok().as_deref())
}

/// `LARP_SUBMIT_AHEAD_SEND_AS_PREPARED`: on by default (`0|off|false|no`
/// turns it off): each prepared list of a submission is sent while the rest
/// are still being prepared (`crate::host::sendprep`). Read once.
pub(crate) fn send_as_prepared() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("LARP_SUBMIT_AHEAD_SEND_AS_PREPARED"))
}

/// A call queued for `larp-submit-ahead`.
enum Work {
    /// A detached title submission.
    Lists(crate::queue::Ahead),
    /// A `Signal` or `Wait` of the queue at this address.
    Call(usize, Box<dyn FnOnce() + Send>),
}

impl Work {
    fn queue(&self) -> usize {
        match self {
            Work::Lists(ahead) => ahead.queue(),
            Work::Call(queue, _) => *queue,
        }
    }

    fn turn(&self) -> Turn {
        match self {
            Work::Lists(ahead) => ahead.turn(),
            Work::Call(..) => Turn::Any,
        }
    }
}

/// Where a call may run against those of other queues ([`next`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    /// Now, and ahead of an earlier one that is passed by.
    Any,
    /// Now, but behind every earlier one: it may wait for what one of them
    /// has taken.
    Own,
    /// It would only wait for its translation: others go first.
    Later,
}

/// The place in the line of the call to run next: the first one that need not
/// wait, no call of its queue being before it. None if all there are wait.
fn next(calls: impl Iterator<Item = (usize, Turn)>) -> Option<usize> {
    let mut passed = smallvec::SmallVec::<[usize; 4]>::new();
    for (at, (queue, turn)) in calls.enumerate() {
        if passed.contains(&queue) {
            continue;
        }
        if turn == Turn::Any || turn == Turn::Own && passed.is_empty() {
            return Some(at);
        }
        passed.push(queue);
    }
    None
}

/// A call in the line: when it came, and its number.
struct Call {
    work: Work,
    at: Instant,
    number: u64,
}

/// Pending calls in the order they came.
struct Line {
    queue: VecDeque<Call>,
    /// The number of the last one that came.
    pushed: u64,
    /// Every call up to this number has run.
    done: u64,
}

static LINE: Mutex<Line> = Mutex::new(Line { queue: VecDeque::new(), pushed: 0, done: 0 });
/// Signalled when work is pushed to [`LINE`], and when a list is translated
/// while all there is waits for that ([`translated`]).
static GIVEN: Condvar = Condvar::new();
/// The worker waits for a translation.
static STANDS: AtomicBool = AtomicBool::new(false);
/// Signalled when the worker completes work (wakes drains and full-queue waiters).
static RAN: Condvar = Condvar::new();
/// Lock-free mirror of [`Line::pushed`] and [`Line::done`] for [`busy`] (updated under [`LINE`]).
static PUSHED: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// True on the `larp-submit-ahead` worker thread.
    static WORKER: Cell<bool> = const { Cell::new(false) };
    /// On it: the call it runs passed an earlier one by.
    static PASSING: Cell<bool> = const { Cell::new(false) };
}

/// Whether the caller is running on the `larp-submit-ahead` worker thread.
pub(crate) fn on_worker() -> bool {
    WORKER.get()
}

/// Whether the caller is that thread, with every call made before the one it
/// runs behind it.
pub(crate) fn in_turn() -> bool {
    WORKER.get() && !PASSING.get()
}

fn passes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled("LARP_SUBMIT_AHEAD_PASS"))
}

/// A list the title recorded is translated to its end: a submission that was
/// passed by may be ready.
pub(crate) fn translated() {
    // With the one in [`worker`]: either it sees that the list is done, or
    // this sees that it waits.
    fence(SeqCst);
    if STANDS.load(SeqCst) {
        drop(lock());
        GIVEN.notify_one();
    }
}

fn lock() -> std::sync::MutexGuard<'static, Line> {
    LINE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether any queued calls have not yet finished running. False when off.
pub(crate) fn busy() -> bool {
    on() && PUSHED.load(SeqCst) != DONE.load(SeqCst)
}

/// Reason the title thread drained the worker ([`drain`]).
#[derive(Clone, Copy)]
pub(crate) enum Drain {
    Present = 0,
    Fence = 1,
    Release = 2,
    Other = 3,
}

// Per-interval telemetry counters.
const CALLS: usize = 0;
const LISTS: usize = 1;
const OTHER: usize = 2;
const TAKE_US: usize = 3;
const RUN_US: usize = 4;
const DELAY_US: usize = 5;
const DELAY_MOST_US: usize = 6;
const QUEUED_MOST: usize = 7;
const FULL: usize = 8;
const FULL_US: usize = 9;
const RUNS: usize = 10;
/// Drains that waited, and their microseconds, by [`Drain`] (2 slots each).
const DRAINS: usize = 11;
/// Runs begun more than [`LATE_US`] after enqueue.
const LATE: usize = DRAINS + 8;
/// Calls run ahead of an earlier one ([`next`]).
const PASSED: usize = LATE + 1;
const N: usize = PASSED + 1;

/// Threshold (8 ms, half a 60 FPS frame) past which a queued run is counted late ([`LATE`]).
const LATE_US: u64 = 8_000;

static STATS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn add(i: usize, n: u64) {
    STATS[i].fetch_add(n, Relaxed);
}

/// Spawns `larp-submit-ahead` once; returns false if spawning failed (calls run inline).
fn started() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| match std::thread::Builder::new().name("larp-submit-ahead".into()).spawn(worker) {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(error = %e, "submit ahead (LARP_SUBMIT_AHEAD): failed to spawn worker thread; running inline");
            false
        }
    })
}

/// Enqueues `work` in FIFO order behind previously queued calls.
fn push(work: Work) {
    if !started() {
        run(work);
        return;
    }
    let mut line = lock();
    if line.queue.len() >= MOST_QUEUED {
        let began = Instant::now();
        while line.queue.len() >= MOST_QUEUED {
            line = RAN.wait(line).unwrap_or_else(|e| e.into_inner());
        }
        add(FULL, 1);
        add(FULL_US, began.elapsed().as_micros() as u64);
    }
    line.pushed += 1;
    let number = line.pushed;
    line.queue.push_back(Call { work, at: Instant::now(), number });
    PUSHED.store(line.pushed, SeqCst);
    STATS[QUEUED_MOST].fetch_max(line.queue.len() as u64, Relaxed);
    drop(line);
    GIVEN.notify_one();
}

/// Enqueues a detached title submission (taken starting at `began`).
pub(crate) fn push_lists(ahead: crate::queue::Ahead, began: Instant) {
    add(CALLS, 1);
    add(LISTS, ahead.lists() as u64);
    push(Work::Lists(ahead));
    add(TAKE_US, began.elapsed().as_micros() as u64);
}

/// Enqueues a queue `Signal` or `Wait` behind pending calls ([`busy`]).
/// `queue`: the address of the queue it is a call of.
pub(crate) fn push_call(queue: usize, call: impl FnOnce() + Send + 'static) {
    add(OTHER, 1);
    push(Work::Call(queue, Box::new(call)));
}

/// Waits until every call enqueued before this point has run.
/// No-op on the worker thread itself or when the switch is off.
pub(crate) fn drain(why: Drain) {
    if !busy() || WORKER.get() {
        return;
    }
    wait_all(why);
}

fn wait_all(why: Drain) {
    let began = Instant::now();
    let mut line = lock();
    let target = line.pushed;
    if line.done >= target {
        return;
    }
    while line.done < target {
        line = RAN.wait(line).unwrap_or_else(|e| e.into_inner());
    }
    drop(line);
    add(DRAINS + 2 * why as usize, 1);
    add(DRAINS + 2 * why as usize + 1, began.elapsed().as_micros() as u64);
}

fn run(work: Work) {
    match work {
        Work::Lists(ahead) => ahead.run(),
        Work::Call(_, call) => call(),
    }
}

/// The next call to run ([`next`]), and whether it passes an earlier one by.
fn take() -> (Call, bool) {
    let mut line = lock();
    loop {
        let at = if passes() {
            next(line.queue.iter().map(|call| (call.work.queue(), call.work.turn())))
        } else {
            (!line.queue.is_empty()).then_some(0)
        };
        if let Some(at) = at {
            return (line.queue.remove(at).expect("a place in the line"), at != 0);
        }
        if line.queue.is_empty() {
            line = GIVEN.wait(line).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        // Each of them waits for its translation, or for what its queue
        // stands at to be over, which nobody tells here: looked at again.
        STANDS.store(true, SeqCst);
        fence(SeqCst);
        if next(line.queue.iter().map(|call| (call.work.queue(), call.work.turn()))).is_none() {
            line = GIVEN.wait_timeout(line, Duration::from_millis(1)).unwrap_or_else(|e| e.into_inner()).0;
        }
        STANDS.store(false, SeqCst);
    }
}

/// Worker loop for `larp-submit-ahead`: runs the queued calls.
fn worker() {
    WORKER.set(true);
    crate::host::frame_thread();
    if enabled("LARP_SUBMIT_AHEAD_UNTHROTTLE") {
        crate::host::disable_thread_power_throttling();
    }
    // Match the title's submit thread priority so queued submissions are not delayed behind bulk workers.
    // SAFETY: GetCurrentThread returns a valid pseudo-handle for this thread.
    unsafe {
        use windows::Win32::System::Threading::*;
        if let Err(error) = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) {
            tracing::warn!(%error, "submit ahead: could not raise worker priority");
        }
    }
    loop {
        let (Call { work, at, .. }, passing) = take();
        PASSING.set(passing);
        add(PASSED, u64::from(passing));
        let delay = at.elapsed().as_micros() as u64;
        add(RUNS, 1);
        add(DELAY_US, delay);
        STATS[DELAY_MOST_US].fetch_max(delay, Relaxed);
        if delay > LATE_US {
            add(LATE, 1);
        }
        let began = Instant::now();
        let _asked = crate::cardzones::Asked::at(at);
        let lists = if let Work::Lists(ahead) = &work { ahead.lists() } else { 0 };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(work))).is_err() {
            // Mirror the title-thread FFI boundary where unwinding is impossible.
            tracing::error!("submit ahead (LARP_SUBMIT_AHEAD): a queued title call panicked on larp-submit-ahead; aborting");
            std::process::abort();
        }
        add(RUN_US, began.elapsed().as_micros() as u64);
        if lists != 0 {
            crate::tickpace::trace_batch(lists, at, began);
        }
        {
            let mut line = lock();
            line.done = line.queue.iter().map(|call| call.number - 1).min().unwrap_or(line.pushed);
            DONE.store(line.done, SeqCst);
        }
        RAN.notify_all();
    }
}

/// Logs per-frame `LARP_SUBMIT_AHEAD` telemetry alongside the periodic frame line.
pub(crate) fn line(frames: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    let s: [u64; N] = std::array::from_fn(|i| STATS[i].swap(0, Relaxed));
    let per = |v: u64| v as f64 / frames;
    let ms = |us: u64| us as f64 / 1e3 / frames;
    let runs = s[RUNS].max(1);
    let drain = |d: Drain| (per(s[DRAINS + 2 * d as usize]), ms(s[DRAINS + 2 * d as usize + 1]));
    let (present, fence, release, other) =
        (drain(Drain::Present), drain(Drain::Fence), drain(Drain::Release), drain(Drain::Other));
    tracing::info!(
        "submit ahead (LARP_SUBMIT_AHEAD), a frame over {frames:.0} frames: {:.1} title submissions ({:.1} lists) \
         and {:.1} signals and waits behind them; on the title's threads {:.3} ms taking the lists, {:.3} ms waiting \
         at present ({:.1}), {:.3} at a fence ({:.1}), {:.3} at queue release ({:.1}), {:.3} elsewhere ({:.1}), \
         {:.3} for room in a full line ({:.1}); on larp-submit-ahead {:.3} ms running them, begun {:.3} ms after \
         enqueue on average and {:.3} at most, {} runs over 8 ms late; at most {} calls waiting; {:.2} went \
         ahead of an earlier one that would wait",
        per(s[CALLS]),
        per(s[LISTS]),
        per(s[OTHER]),
        ms(s[TAKE_US]),
        present.1,
        present.0,
        fence.1,
        fence.0,
        release.1,
        release.0,
        other.1,
        other.0,
        ms(s[FULL_US]),
        per(s[FULL]),
        ms(s[RUN_US]),
        s[DELAY_US] as f64 / 1e3 / runs as f64,
        s[DELAY_MOST_US] as f64 / 1e3,
        s[LATE],
        s[QUEUED_MOST],
        per(s[PASSED]),
    );
}

#[cfg(test)]
mod tests {
    use super::{Drain, Turn, Work, default_on, next, opted_out, push, wait_all};
    use std::sync::{Arc, Mutex};

    #[test]
    fn opt_out_parsing_accepts_expected_values() {
        for v in ["0", " 0 ", "off", "OFF", "false", "False", "no", " NO "] {
            assert!(opted_out(v), "{v:?} turns it off");
        }
        for v in ["1", "on", "true", "yes", "", "2", "auto"] {
            assert!(!opted_out(v), "{v:?} leaves it on");
        }
    }

    /// `LARP_SUBMIT_AHEAD` and `LARP_SUBMIT_AHEAD_SEND_AS_PREPARED` are on
    /// unless turned off by name.
    #[test]
    fn switches_default_on_and_keep_their_opt_outs() {
        assert!(default_on(None), "unset: on");
        for v in ["1", "on", "true", "TRUE", " 1 "] {
            assert!(default_on(Some(v)), "{v:?}: on");
        }
        for v in ["0", "off", "false", "no", " Off "] {
            assert!(!default_on(Some(v)), "{v:?}: off");
        }
    }

    /// The process switch reads as the parser says for the environment the
    /// tests run in (on when unset).
    #[test]
    fn send_as_prepared_follows_its_variable() {
        let asked = std::env::var("LARP_SUBMIT_AHEAD_SEND_AS_PREPARED").ok();
        assert_eq!(super::send_as_prepared(), default_on(asked.as_deref()));
    }

    /// A queue's own calls keep their order, whatever others pass by.
    #[test]
    fn a_call_passes_only_those_of_other_queues_that_would_wait() {
        use Turn::{Any, Later, Own};
        let next = |calls: &[(usize, Turn)]| next(calls.iter().copied());
        assert_eq!(next(&[]), None);
        assert_eq!(next(&[(1, Any), (2, Any)]), Some(0));
        assert_eq!(next(&[(1, Own), (2, Any)]), Some(0), "nothing is before it");
        assert_eq!(next(&[(1, Later)]), None);
        assert_eq!(next(&[(1, Later), (2, Any)]), Some(1));
        // A signal behind the submission of its queue stays behind it.
        assert_eq!(next(&[(1, Later), (1, Any)]), None);
        assert_eq!(next(&[(1, Later), (1, Any), (2, Any)]), Some(2));
        // One that may wait for what the first has taken does not pass it,
        // and nothing of its queue does.
        assert_eq!(next(&[(1, Later), (2, Own), (2, Any)]), None);
        assert_eq!(next(&[(1, Later), (2, Own), (2, Any), (3, Any)]), Some(3));
        assert_eq!(next(&[(1, Later), (2, Later), (3, Any)]), Some(2));
    }

    /// Calls run in the order they came even past a full line, and `wait_all` waits for completion.
    #[test]
    fn calls_run_in_order_and_a_drain_waits_for_them() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        for i in 0..200u32 {
            let seen = Arc::clone(&seen);
            push(Work::Call(0, Box::new(move || {
                if i % 50 == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                seen.lock().unwrap().push(i);
            })));
        }
        wait_all(Drain::Other);
        assert_eq!(*seen.lock().unwrap(), (0..200).collect::<Vec<_>>());
    }
}
