//! Lists that a thread of ours writes while the engine's goes on.
//!
//! The lighting's recording job is the longest of a frame, and the frame's recording is over when it is. In the middle of it the engine brings some three
//! hundred structures for rays up to date, a thousand calls and more for the list. All that goes into them is known before the first one, and none
//! of it is of any use to what is recorded next. So such a long row of builds gets a list of its own, which [`run`] writes. It has its place in the
//! engine's order from the beginning ([`Later`]), and whoever hands it to the card sees to it that it is written by then.
//!
//! `LARP_PC_RENDER_BUILDS=0`: whoever records the job writes them into its list, and the driver says for each how much it takes, as before there was this.
//! The line about structures in the log says how long describing and writing them took either way.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};

use super::recorder::Open;
use super::slow::{self, On};
use super::submit::lock;

/// So many builds are worth a list of their own: ending the engine's and beginning the next one costs what some of them do.
const MANY: usize = 24;

type Work = Box<dyn FnOnce() + Send>;

/// The way to the thread, and how many builds go there.
static TO: OnceLock<Sender<Work>> = OnceLock::new();
static LEAST: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Since the start: lists written there; who handed one to the card and had to wait for it, and how long in all (microseconds).
static LISTS: AtomicU64 = AtomicU64::new(0);
static WAITED: AtomicU64 = AtomicU64::new(0);
static STOOD: AtomicU64 = AtomicU64::new(0);

/// A list with a place in the engine's order that somebody still writes.
pub(crate) struct Later {
    state: Mutex<State>,
    over: Condvar,
}

enum State {
    Written(Result<Open, Open>),
    Writing,
    /// Whoever had it took it, or its writer is gone.
    Nothing,
}

impl Later {
    /// The list, as soon as it is written; as an error if it cannot run. (None: its writer is gone.)
    pub(crate) fn take(&self) -> Option<Result<Open, Open>> {
        let mut state = lock(&self.state);
        if matches!(*state, State::Writing) {
            let since = Instant::now();
            while matches!(*state, State::Writing) {
                state = self.over.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            WAITED.fetch_add(1, Relaxed);
            STOOD.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
            slow::spent(On::Builds, since.elapsed());
        }
        match std::mem::replace(&mut *state, State::Nothing) {
            State::Written(open) => Some(open),
            State::Writing | State::Nothing => None,
        }
    }

    fn is(&self, now: State) {
        *lock(&self.state) = now;
        self.over.notify_all();
    }
}

/// Who writes a list. Should that end before it is written, nobody waits for it any more.
struct Writer(Arc<Later>);

impl Drop for Writer {
    fn drop(&mut self) {
        if matches!(*lock(&self.0.state), State::Writing) {
            self.0.is(State::Nothing);
        }
    }
}

/// The thread is there from now on, for rows of at least [`MANY`] builds, unless the switch says that nobody wants it.
pub(super) fn start() -> std::io::Result<()> {
    if std::env::var("LARP_PC_RENDER_BUILDS").is_ok_and(|v| v.trim() == "0") {
        return Ok(());
    }
    begin(MANY)
}

/// The same, for rows of at least `least` builds.
pub(super) fn begin(least: usize) -> std::io::Result<()> {
    let (to, from) = channel::<Work>();
    if TO.set(to).is_ok() {
        std::thread::Builder::new().name("pc-builds".into()).spawn(move || run(from))?;
    }
    LEAST.store(least, Relaxed);
    Ok(())
}

fn run(from: Receiver<Work>) {
    // SAFETY: this thread's own. (It does the work of a recording thread, and those stand above the engine's others while they do such a long job.)
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    from.into_iter().for_each(|work| work());
}

/// Somebody else writes the long rows.
pub(super) fn on() -> bool {
    LEAST.load(Relaxed) != usize::MAX
}

/// A row of so many builds gets a list of its own.
pub(super) fn takes(builds: usize) -> bool {
    builds >= LEAST.load(Relaxed)
}

/// Has the thread write a list: `write` says whether it can run. What that uses must stay as it is until the card is through with it, as for any other.
pub(super) fn give(open: Open, write: impl FnOnce(&mut Open) -> bool + Send + 'static) -> Arc<Later> {
    let later = Arc::new(Later { state: Mutex::new(State::Writing), over: Condvar::new() });
    let writer = Writer(later.clone());
    let work = move || {
        let mut open = open;
        let good = write(&mut open);
        LISTS.fetch_add(1, Relaxed);
        writer.0.is(State::Written(if good { Ok(open) } else { Err(open) }));
    };
    match TO.get().map(|to| to.send(Box::new(work))) {
        Some(Ok(())) => {}
        // (Nobody is there: whoever wants it written does it.)
        Some(Err(back)) => (back.0)(),
        None => unreachable!("nothing is given to a thread that was never begun"),
    }
    later
}

/// How many lists were written there.
#[cfg(test)]
pub(super) fn written() -> u64 {
    LISTS.load(Relaxed)
}

pub(super) fn line() -> String {
    if !on() {
        return "written by whoever records them".into();
    }
    let n = |v: &AtomicU64| v.load(Relaxed);
    format!("{} rows of them in lists of their own, for {} of which a queue stood {:.1} ms in all", n(&LISTS), n(&WAITED), n(&STOOD) as f64 / 1000.0)
}
