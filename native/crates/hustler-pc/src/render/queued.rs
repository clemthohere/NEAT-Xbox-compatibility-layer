//! What the card's graphics queue still had to run whenever it got more, or how long it had stood empty by then. The wait before a game tick goes by
//! it ([`super::tickpace`]), and nothing else does: without that nothing here is made.
//!
//! Behind each call that gives the queue lists it signals a fence of this module's, and a thread writes down when it does. So for every submission
//! there is the time it came and the time the card was through with the one before. One that waits for a word the processor writes (the data of its
//! frame, [`super::turns`]) could not run before that was written: it counts as come then.
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};

use super::submit::lock;
use super::tickpace::{self, Sent};
use crate::d3d::err;

/// Who is told of it.
pub(super) trait Hears {
    /// The card had so many microseconds left to run as this one came; negative: it had stood so long. (None: nobody knows.) Once for each, before
    /// [`Self::ran`].
    fn left(&mut self, sent: Option<Sent>, left: Option<i64>);
    /// It came then, and the card was through with it then.
    fn ran(&mut self, sent: Option<Sent>, came: Instant, done: Instant);
}

struct Submitted {
    n: u64,
    sent: Option<Sent>,
    came: Instant,
    /// When the card could begin it: as it came, or as the last word it waits for was written.
    could: Instant,
    /// Words of the processor's that are not written yet: where, and from what value on.
    needs: Vec<(u64, u64)>,
    /// All the queue got before it is known here.
    known: bool,
    said: bool,
}

/// The submissions the card is not through with, the oldest first.
struct Line {
    all: VecDeque<Submitted>,
    n: u64,
    /// When the card was through with the last one that is not in it any more.
    through: Option<Instant>,
    /// The words the processor writes, and what they say.
    words: HashMap<u64, u64>,
    /// What the next one waits for.
    needs: Vec<(u64, u64)>,
    /// The queue got something that is not in here.
    missed: bool,
}

impl Line {
    fn new() -> Line {
        Line { all: VecDeque::new(), n: 0, through: None, words: HashMap::new(), needs: Vec::new(), missed: true }
    }

    /// The queue got something: the number it is to signal behind it.
    fn sent(&mut self, sent: Option<Sent>, now: Instant, to: &mut impl Hears) -> u64 {
        self.n += 1;
        let (needs, known) = (std::mem::take(&mut self.needs), !std::mem::take(&mut self.missed));
        self.all.push_back(Submitted { n: self.n, sent, came: now, could: now, needs, known, said: false });
        self.look(to);
        self.n
    }

    /// The queue got something nobody is to look at.
    fn misses(&mut self) {
        self.missed = true;
        self.needs.clear();
    }

    /// What it gets next waits for a word.
    fn waits(&mut self, address: u64, value: u64) {
        if self.words.get(&address).is_some_and(|&now| now < value) {
            self.needs.push((address, value));
        }
    }

    /// The processor wrote one.
    fn told(&mut self, address: u64, value: u64, now: Instant, to: &mut impl Hears) {
        self.words.insert(address, value);
        self.needs.retain(|&(at, from)| at != address || from > value);
        for s in &mut self.all {
            let before = s.needs.len();
            s.needs.retain(|&(at, from)| at != address || from > value);
            if s.needs.len() != before {
                s.could = now;
            }
        }
        self.look(to);
    }

    /// The card is through with all up to `n`.
    fn done(&mut self, n: u64, now: Instant, to: &mut impl Hears) {
        while let Some(s) = self.all.pop_front_if(|s| s.n <= n) {
            if !s.said {
                to.left(s.sent, None);
            }
            to.ran(s.sent, s.came, now);
            self.through = Some(now);
            self.look(to);
        }
    }

    /// Says of the oldest what is known now.
    fn look(&mut self, to: &mut impl Hears) {
        let Some(s) = self.all.front_mut().filter(|s| !s.said && s.needs.is_empty()) else { return };
        s.said = true;
        to.left(s.sent, self.through.filter(|_| s.known).map(|through| since(s.could, through)));
    }
}

/// From one time to another in microseconds.
fn since(from: Instant, to: Instant) -> i64 {
    let us = |d: std::time::Duration| d.as_micros().min(1_000_000) as i64;
    us(to.saturating_duration_since(from)) - us(from.saturating_duration_since(to))
}

struct Queued {
    fence: ID3D12Fence,
    line: Mutex<Line>,
}

static QUEUED: OnceLock<Queued> = OnceLock::new();

/// Begins to look, if the wait before a tick may ever go by it.
pub(super) fn start(device: &ID3D12Device) -> Result<(), String> {
    if !tickpace::may_look() {
        return Ok(());
    }
    // SAFETY: a plain creation.
    let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence behind our lists"))?;
    let q = QUEUED.get_or_init(|| Queued { fence, line: Mutex::new(Line::new()) });
    std::thread::Builder::new().name("pc-queued".into()).spawn(|| q.work()).map(drop).map_err(|e| format!("PC renderer: a thread: {e}"))
}

/// The graphics queue got lists.
pub(super) fn sent(queue: &ID3D12CommandQueue) {
    let Some(q) = QUEUED.get() else { return };
    let mut line = lock(&q.line);
    if !tickpace::looks() {
        return line.misses();
    }
    let n = line.sent(tickpace::sent(), Instant::now(), &mut tickpace::Clock);
    // SAFETY: a fence that lives for good. (Under the lock: the numbers rise. If it fails the device is gone, and the next call says it.)
    let _ = unsafe { queue.Signal(&q.fence, n) };
}

/// What it gets next waits until the word there is at least `value`.
pub(super) fn waits(address: u64, value: u64) {
    if let Some(q) = QUEUED.get() {
        lock(&q.line).waits(address, value);
    }
}

/// The processor wrote a word that queues wait for.
pub(super) fn told(address: u64, value: u64) {
    if let Some(q) = QUEUED.get() {
        lock(&q.line).told(address, value, Instant::now(), &mut tickpace::Clock);
    }
}

impl Queued {
    /// Follows the queue until the process ends, or the card is gone.
    fn work(&self) {
        // SAFETY: this thread's own. (It is to write down times, and does next to nothing.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let mut done = 0;
        // SAFETY: a fence of ours. (Without an event the call itself waits.)
        while unsafe { self.fence.SetEventOnCompletion(done + 1, HANDLE::default()) }.is_ok() {
            let now = Instant::now();
            // SAFETY: a plain query.
            done = unsafe { self.fence.GetCompletedValue() };
            if done == u64::MAX {
                return;
            }
            lock(&self.line).done(done, now, &mut tickpace::Clock);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// What was said: the frame and what was left; the frame and how long it took from its coming.
    #[derive(Default)]
    struct Said {
        left: Vec<(u64, Option<i64>)>,
        ran: Vec<(u64, u128)>,
    }

    impl Hears for Said {
        fn left(&mut self, sent: Option<Sent>, left: Option<i64>) {
            self.left.push((sent.map_or(0, |s| s.frame), left));
        }
        fn ran(&mut self, sent: Option<Sent>, came: Instant, done: Instant) {
            self.ran.push((sent.map_or(0, |s| s.frame), done.duration_since(came).as_micros()));
        }
    }

    fn of(frame: u64) -> Option<Sent> {
        Some(Sent { frame, began: 0, blocked: 0 })
    }

    #[test]
    fn a_submission_is_told_what_was_before_it_or_how_long_nothing_was() {
        let (mut line, mut said, start) = (Line::new(), Said::default(), Instant::now());
        let at = |us| start + Duration::from_micros(us);
        // Nobody knows what the queue had before the first.
        assert_eq!(line.sent(of(1), at(0), &mut said), 1);
        assert_eq!(line.sent(of(2), at(100), &mut said), 2);
        assert_eq!(line.sent(of(3), at(200), &mut said), 3);
        assert_eq!(said.left, [(1, None)]);
        line.done(1, at(1_000), &mut said);
        assert_eq!(said.left[1..], [(2, Some(900))]);
        // Two at once.
        line.done(3, at(3_000), &mut said);
        assert_eq!(said.left[2..], [(3, Some(2_800))]);
        // The queue is empty; one that is for no frame counts too.
        line.sent(None, at(3_500), &mut said);
        assert_eq!(said.left[3..], [(0, Some(-500))]);
        line.done(4, at(3_600), &mut said);
        assert_eq!(said.ran, [(1, 1_000), (2, 2_900), (3, 2_800), (0, 100)]);
    }

    #[test]
    fn one_that_waits_for_the_processors_word_comes_when_that_is_written() {
        let (mut line, mut said, start) = (Line::new(), Said::default(), Instant::now());
        let at = |us| start + Duration::from_micros(us);
        line.sent(of(1), at(0), &mut said);
        line.done(1, at(10), &mut said);
        line.told(0x100, 7, at(20), &mut said);
        said.left.clear();
        // A word that says enough, and one that is a queue's to write: neither is waited for here.
        line.waits(0x100, 7);
        line.waits(0x200, 1);
        line.sent(of(2), at(110), &mut said);
        assert_eq!(said.left, [(2, Some(-100))]);
        // The card stands until the word is there.
        line.waits(0x100, 8);
        line.sent(of(3), at(200), &mut said);
        line.done(2, at(300), &mut said);
        assert_eq!(said.left.len(), 1);
        line.told(0x100, 8, at(1_300), &mut said);
        assert_eq!(said.left[1..], [(3, Some(-1_000))]);
        // The word is written while there is something before it, or before it came at all.
        line.waits(0x100, 9);
        line.sent(of(4), at(1_400), &mut said);
        line.told(0x100, 9, at(1_500), &mut said);
        line.waits(0x100, 10);
        line.told(0x100, 10, at(1_550), &mut said);
        line.sent(of(5), at(1_600), &mut said);
        line.done(3, at(2_000), &mut said);
        line.done(4, at(2_100), &mut said);
        assert_eq!(said.left[2..], [(4, Some(500)), (5, Some(500))]);
    }

    #[test]
    fn after_what_nobody_looked_at_nothing_is_known() {
        let (mut line, mut said, start) = (Line::new(), Said::default(), Instant::now());
        let at = |us| start + Duration::from_micros(us);
        line.sent(of(1), at(0), &mut said);
        line.done(1, at(10), &mut said);
        line.misses();
        line.sent(of(2), at(9_000), &mut said);
        line.sent(of(3), at(9_100), &mut said);
        line.done(2, at(9_500), &mut said);
        assert_eq!(said.left, [(1, None), (2, None), (3, Some(400))]);
    }
}
