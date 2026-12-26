//! Big buffers the engine's processor is through with, copied beside its threads.
//!
//! The engine unlocks some 130 buffers a frame, and all but never says which part it wrote: 36 MiB are copied, most of them in a few big ones, on
//! threads that record the frame. The engine never writes again what a list in flight still reads, for on the console the card reads that very memory. So a copy
//! only has to be made before the card gets the lists, and a big one is left to a thread of ours. Whoever hands lists to the card, or gives such
//! memory back, first sees to it that the copies are made ([`all_made`], [`none_left_in`]), and makes those itself that nobody has begun.
//!
//! `LARP_PC_RENDER_COPIES=0`: whoever unlocks a buffer copies it, as before there was this.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};

use super::slow::{self, On};
use super::space::Space;
use super::submit::lock;

/// From so many bytes on: a smaller one takes no longer than waking a thread.
const BIG: u64 = 256 << 10;

/// Bytes of the title's memory that the card is to have.
struct Bytes {
    n: u64,
    address: u64,
    len: u64,
    space: Arc<Space>,
}

impl Bytes {
    fn touches(&self, address: u64, len: u64) -> bool {
        self.address < address + len && address < self.address + self.len
    }
}

/// Those that wait, the oldest first, and those that somebody copies now.
struct Row {
    waits: VecDeque<Bytes>,
    under_way: Vec<(u64, u64, u64)>,
    n: u64,
}

impl Row {
    const fn new() -> Row {
        Row { waits: VecDeque::new(), under_way: Vec::new(), n: 0 }
    }

    fn add(&mut self, address: u64, len: u64, space: Arc<Space>) {
        self.n += 1;
        self.waits.push_back(Bytes { n: self.n, address, len, space });
    }

    /// The oldest, unless some of the same bytes are under way: of two copies of a byte the newer one has to come last.
    fn next(&mut self) -> Option<Bytes> {
        let first = self.waits.front()?;
        if self.under_way.iter().any(|&(_, address, len)| first.touches(address, len)) {
            return None;
        }
        let first = self.waits.pop_front()?;
        self.under_way.push((first.n, first.address, first.len));
        Some(first)
    }

    fn made(&mut self, n: u64) {
        self.under_way.retain(|w| w.0 != n);
    }

    /// Whether one is left that is no newer than `n`.
    fn left(&self, n: u64) -> bool {
        self.waits.front().is_some_and(|w| w.n <= n) || self.under_way.iter().any(|w| w.0 <= n)
    }

    fn left_in(&self, address: u64, len: u64) -> bool {
        self.waits.iter().any(|w| w.touches(address, len)) || self.under_way.iter().any(|&(_, a, l)| a < address + len && address < a + l)
    }
}

static ROW: Mutex<Row> = Mutex::new(Row::new());
static CHANGED: Condvar = Condvar::new();
/// How many are not made yet.
static LEFT: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);

/// Since the start: copies left to the thread and their bytes; those somebody else made because the thread had not begun them; how often somebody had to
/// see to it that they are made, and how long that took in all (microseconds); and what could not be copied.
static GIVEN: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static HELPED: AtomicU64 = AtomicU64::new(0);
static STOOD: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static FAILED: AtomicU64 = AtomicU64::new(0);

/// The thread is there from now on, unless the switch says that nobody wants it.
pub(super) fn start() -> std::io::Result<()> {
    if std::env::var("LARP_PC_RENDER_COPIES").is_ok_and(|v| v.trim() == "0") || ON.swap(true, AcqRel) {
        return Ok(());
    }
    std::thread::Builder::new().name("pc-copies".into()).spawn(work).map(drop)
}

fn work() {
    // SAFETY: this thread's own.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let mut row = lock(&ROW);
    loop {
        row = match row.next() {
            Some(bytes) => make(row, bytes),
            None => CHANGED.wait(row).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

/// Makes a copy, and lets go of the row for as long as that takes.
fn make(row: MutexGuard<'static, Row>, bytes: Bytes) -> MutexGuard<'static, Row> {
    drop(row);
    // SAFETY: memory of a buffer of the engine's, which it does not give back before [`none_left_in`] has said that nobody reads it here.
    if let Err(why) = unsafe { bytes.space.write(bytes.address, bytes.address as *const u8, bytes.len) }
        && FAILED.fetch_add(1, Relaxed) == 0
    {
        tracing::warn!(why, "PC renderer: a big buffer the card does not get (counted from here on)");
    }
    let mut row = lock(&ROW);
    row.made(bytes.n);
    LEFT.fetch_sub(1, Release);
    CHANGED.notify_all();
    row
}

/// The thread copies these bytes of the title's memory, or it says no: they are few, and none of them is on its list already.
///
/// # Safety
/// They are readable until [`none_left_in`] was asked for them, and nobody writes them before the card has read them.
pub(super) unsafe fn takes(space: &Arc<Space>, address: u64, len: u64) -> bool {
    if !ON.load(Relaxed) || len < BIG && LEFT.load(Acquire) == 0 {
        return false;
    }
    let mut row = lock(&ROW);
    if len < BIG && !row.left_in(address, len) {
        return false;
    }
    row.add(address, len, space.clone());
    LEFT.fetch_add(1, Release);
    drop(row);
    GIVEN.fetch_add(1, Relaxed);
    BYTES.fetch_add(len, Relaxed);
    CHANGED.notify_all();
    true
}

/// Everything that was on the list by now is on the card when this is over.
pub(super) fn all_made() {
    if LEFT.load(Acquire) != 0 {
        let row = lock(&ROW);
        let n = row.n;
        until(row, |row| !row.left(n));
    }
}

/// Nobody reads these bytes here any more when this is over.
pub(super) fn none_left_in(address: u64, len: u64) {
    if LEFT.load(Acquire) != 0 {
        until(lock(&ROW), |row| !row.left_in(address, len));
    }
}

fn until(mut row: MutexGuard<'static, Row>, over: impl Fn(&Row) -> bool) {
    if over(&row) {
        return;
    }
    let since = Instant::now();
    while !over(&row) {
        row = match row.next() {
            Some(bytes) => {
                HELPED.fetch_add(1, Relaxed);
                make(row, bytes)
            }
            None => CHANGED.wait(row).unwrap_or_else(|e| e.into_inner()),
        };
    }
    drop(row);
    STOOD[0].fetch_add(1, Relaxed);
    STOOD[1].fetch_add(since.elapsed().as_micros() as u64, Relaxed);
    slow::spent(On::Buffers, since.elapsed());
}

pub(super) fn line() -> String {
    let n = |v: &AtomicU64| v.load(Relaxed);
    if !ON.load(Relaxed) {
        return "copied by whoever unlocks them".into();
    }
    format!(
        "{} big ones left to a thread ({} MiB; {} made by others who needed them, {} without memory), somebody stood {} times for them, {:.1} ms",
        n(&GIVEN),
        n(&BYTES) >> 20,
        n(&HELPED),
        n(&FAILED),
        n(&STOOD[0]),
        n(&STOOD[1]) as f64 / 1000.0
    )
}
