//! Our lists on the card's queues, in the engine's order (`docs/PC_RENDER.md`, "Submission").
//!
//! The engine takes lists, closes them, publishes them in batches, and a thread of its own gives those to its queues. It still does, but the
//! lists and queues it has are ours ([`super::objects`]). A list of the engine's is no more than an order: which lists of ours run, which
//! word it waits for, which it writes behind that ([`Order`]). Its five queues are five of the card's, and each gets that order as it is.
//! (With one of the card's for the four that only have dispatches a frame took as long; and what waits there for a word that is written later
//! has to be held back here, for a queue that waits does nothing else.)
//!
//! **Words.** The engine's queues wait for each other with words in memory whose values only rise. On the card each is a fence
//! ([`Signals`]): the write is a signal, the wait a wait, and either may come first. The memory follows when the card has come that far,
//! which a thread sees to ([`Submission::work`]): the engine's processor looks at some, and at the words of the batches.
//!
//! A list and its memory are used again when the card is through with their batch. What was used last is used next, so that few are in use. To begin
//! them anew takes the driver up to half a millisecond after a long list, so a thread of its own does it ahead ([`Submission::make_ready`]).
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, INFINITE, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, WaitForSingleObject, WaitOnAddress,
    WakeByAddressAll,
};
use windows::core::Interface;

use super::tape::Later;
use super::{clock, copies, queued};
use super::files::word;
use super::labels;
use super::layouts::Split;
use super::mapper::Mapper;
use super::objects;
use super::overlap::{self, Side, Why};
use super::recorder::{Lists, Open};
use super::slow::{self, On};
use crate::d3d::err;

/// The engine's queues: the one for graphics, four for dispatches alone.
pub(crate) const QUEUES: usize = 5;
/// The card's queues: one for each of those, and two for the end of a frame that runs beside the next ([`overlap`]): for Ray Reconstruction, and for all
/// behind it up to the present.
pub(crate) const CARDS: usize = QUEUES + 2;
const ALONE: usize = QUEUES;
const LAST: usize = QUEUES + 1;
/// The numbers of those two for who follows what the engine's queue has to do ([`queued::BESIDE`]).
const OF_ALONE: usize = 0;
const OF_LAST: usize = 1;
/// How often words are looked at that no signal of a batch tells of (milliseconds).
const LOOK: u32 = 1;

/// How long [`Submission::still`] waits for the card, and for lists that are not sent yet: another thread may be about to.
const THROUGH: Duration = Duration::from_millis(500);
const UNSENT: Duration = Duration::from_millis(20);

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One thing the engine's list has its queue do.
pub(crate) enum Order {
    /// Run a list of ours.
    Run(Open),
    /// The same, for one that somebody may still be writing.
    Later(Arc<Later>),
    /// Run one that only computes on a queue for itself, behind all before it here. With it begins the end of the frame ([`overlap`]).
    Alone(Open),
    /// Go on when the word there is at least so much.
    Wait { address: u64, value: u64 },
    /// Write it when all before is done. Others may wait for it.
    Write { address: u64, value: u64 },
    /// The same for a word nobody waits for: it may be late.
    Note { address: u64, value: u32 },
}

/// The most a thread sleeps on a word before it looks again by itself (milliseconds): should nobody wake it, that costs a moment and not the game.
const ASLEEP: u32 = 25;

/// How the engine's threads waited for words of ours: over at once, soon, by our call, by the time ([`ASLEEP`]); how long they slept in all.
static WAITS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static SLEPT: AtomicU64 = AtomicU64::new(0);

/// A word of ours that the engine's processor looks at: how far a queue is.
#[repr(C, align(64))]
#[derive(Default)]
pub(crate) struct Word {
    value: AtomicU64,
    /// Events that somebody wants to be set, and from what value on.
    events: Mutex<Vec<(u64, usize)>>,
    /// What it will be when the end of a frame that runs beside the next one is over too ([`Self::wait_soon`]).
    soon: AtomicU64,
}

impl Word {
    pub(crate) fn address(&self) -> u64 {
        self.value.as_ptr() as u64
    }

    pub(crate) fn now(&self) -> u64 {
        self.value.load(Acquire)
    }

    pub(crate) fn reached(&self, value: u64) {
        self.value.store(value, Release);
        self.soon(value);
        // Threads sleep on the word until it changes ([`Word::wait`]): Windows tells them, not the store.
        // SAFETY: an address is all this is: nothing is read there.
        unsafe { WakeByAddressAll(self.value.as_ptr().cast()) };
        lock(&self.events).retain(|&(from, event)| from > value || !set(event));
    }

    /// All of the queue's that `value` stands behind is through but the end of a frame.
    fn soon(&self, value: u64) {
        // (Only the thread that follows the queues says so, and who sets a fence nobody waits for that way.)
        if !Self::there(self.soon.load(Relaxed), value) {
            self.soon.store(value, Release);
            // SAFETY: as in [`Self::reached`].
            unsafe { WakeByAddressAll(self.soon.as_ptr().cast()) };
        }
    }

    /// Whether `now` is at least `value`, as the engine compares it: 56 bits, which may begin anew.
    fn there(now: u64, value: u64) -> bool {
        now.wrapping_sub(value) & 1 << 55 == 0
    }

    /// The calling thread sleeps until the word is at least `value` ([`Self::there`]).
    pub(crate) fn wait(&self, value: u64) {
        self.waits(&self.value, value);
    }

    /// The same for the thread that begins a frame and lets the card fall so far behind: what is left of the end of a frame is not waited for, if it
    /// is nothing that the frame about to begin could get in the way of ([`overlap::End::is_apart`]).
    pub(crate) fn wait_soon(&self, value: u64) {
        self.waits(&self.soon, value);
    }

    fn waits(&self, word: &AtomicU64, value: u64) {
        let there = |now: u64| Self::there(now, value);
        let over = |how: usize| {
            WAITS[how].fetch_add(1, Relaxed);
        };
        if there(word.load(Acquire)) {
            return over(0);
        }
        // (Going to sleep and being woken takes longer than what is left of many of these waits.)
        for _ in 0..64 {
            std::hint::spin_loop();
            if there(word.load(Acquire)) {
                return over(1);
            }
        }
        let since = Instant::now();
        let mut late = false;
        labels::sleeps(self.address(), value);
        loop {
            let now = word.load(Acquire);
            if there(now) {
                break;
            }
            // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not what is there any more.)
            late = unsafe { WaitOnAddress(word.as_ptr().cast(), (&raw const now).cast(), 8, Some(ASLEEP)) }.is_err();
        }
        SLEPT.fetch_add(since.elapsed().as_micros() as u64, Relaxed);
        labels::wakes(self.address(), value);
        slow::spent(On::Card, since.elapsed());
        super::tickpace::card_awaited(since);
        over(if late { 3 } else { 2 });
    }

    /// `event` is set as soon as the word is at least `value`.
    pub(crate) fn tell(&self, value: u64, event: usize) {
        let mut events = lock(&self.events);
        // (Under the lock: what is reached meanwhile finds it there.)
        if self.now() >= value {
            set(event);
        } else {
            events.push((value, event));
        }
    }
}

/// Sets an event of the engine's. `true`: it is done with.
fn set(event: usize) -> bool {
    // SAFETY: an event the engine gave us for this.
    let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
    true
}

/// A list and the memory its commands are in.
struct Pair {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList7,
    kind: usize,
    /// It is begun, and the card is not through with it; and whether it was sent to a queue.
    begun: bool,
    sent: bool,
    since: Instant,
    /// Resources of a replacement end, until the card is through with it.
    ending: Option<Box<Split>>,
}

/// A pair that was sent, what was in it ([`Open::marks`]), and the card's queue it went to.
type Ran = (usize, Vec<u64>, usize);

/// What goes out with the next call, and what is told of with the next signal.
#[derive(Default)]
struct Going {
    group: Vec<Option<ID3D12CommandList>>,
    ran: Vec<Ran>,
    notes: Vec<(u64, u32)>,
    signalled: u64,
    /// The last list left textures where its next one takes them up ([`Open::leads`]).
    led: Option<(u64, Box<Split>)>,
    /// What the engine's graphics queue is given is the end of a frame, and goes to the queue for that.
    end: bool,
}

/// The end of a frame that ran, or runs, beside the next one.
#[derive(Default)]
struct End {
    /// What it reads and writes.
    of: overlap::End,
    /// Its queue's last signal, and the one behind the last end that is over (0: there was none).
    signalled: u64,
    n: u64,
    /// That was the end of the frame that was shown last. (Not every frame has one. Of what the frames write in turn there are three: who begins one
    /// wants the end of the third before it to be over, and only an end is behind the end before it.)
    of_last: bool,
    /// The queues that wait for that one already, or need not.
    waited: [bool; CARDS],
    /// Words it writes: the card's fences for them must not fall.
    words: HashSet<u64>,
    /// Lists of the engine's queue since then ([`overlap::says`]).
    nth: u64,
    /// One began since the last present.
    began: bool,
    light: overlap::Light,
}

/// What happens when a queue has come to signal `n`.
struct Landing {
    n: u64,
    /// The pairs that are free again, and what was in them ([`Open::marks`]).
    ran: Vec<Ran>,
    notes: Vec<(u64, u32)>,
    /// The engine's word for it, and what it says then.
    word: Option<(Arc<Word>, u64)>,
    /// The queue for the end of a frame has to have come so far too: what of it was in this batch, or is told of before.
    last: u64,
    /// Whether who begins a frame can go on without that ([`Word::wait_soon`]).
    soon: bool,
}

/// One of the card's queues.
struct Card {
    queue: ID3D12CommandQueue,
    kind: usize,
    done: ID3D12Fence,
    going: Mutex<Going>,
    landing: Mutex<VecDeque<Landing>>,
}

/// Since the start.
#[derive(Default)]
pub(crate) struct Counts {
    ran: [AtomicU64; CARDS],
    calls: [AtomicU64; CARDS],
    signals: AtomicU64,
    /// Lists that never ran: the engine's began anew or was none of ours, or they are of the wrong kind for the queue.
    stale: AtomicU64,
    nowhere: AtomicU64,
    wrong: AtomicU64,
    /// Lists that did not run right behind the one they go on from, or had another behind them that does not go on from them.
    torn: AtomicU64,
    /// Time in the queues' `ExecuteCommandLists`.
    microseconds: AtomicU64,
    /// The longest time from a list's beginning until the card was through with it, in microseconds, since the last line. (What lists use is given
    /// back some frames after its last use: they have to be through by then.)
    longest: AtomicU64,
    /// Words that were as good as said while the end of a frame still ran ([`Word::wait_soon`]).
    soon: AtomicU64,
    /// Lists that were begun anew when somebody wanted one, not ahead of that, and the microseconds that took.
    unready: AtomicU64,
    waited: AtomicU64,
}

/// See the module.
pub(crate) struct Submission {
    device: ID3D12Device1,
    /// Who puts memory behind addresses our lists use: the queues wait for it.
    mapper: Arc<Mapper>,
    pairs: Mutex<Vec<Pair>>,
    /// Pairs nobody uses, by kind: as the card left them, and begun anew.
    free: [Mutex<Vec<usize>>; 2],
    ready: [Mutex<Vec<usize>>; 2],
    /// Whether there are more of the first kind since [`Self::make_ready`] looked.
    more: (Mutex<bool>, Condvar),
    cards: [Card; CARDS],
    /// (Taken behind [`Card::going`].)
    end: Mutex<End>,
    overlaps: overlap::Counts,
    signals: Signals,
    pub(crate) counts: Counts,
}

impl Submission {
    /// `graphics`: the card's queue that runs the engine's graphics queue. Those for its compute queues are made here.
    pub(crate) fn new(device: &ID3D12Device, graphics: ID3D12CommandQueue, mapper: Arc<Mapper>) -> Result<Submission, String> {
        let card = |queue: ID3D12CommandQueue, kind| -> Result<Card, String> {
            // SAFETY: a plain creation.
            let done = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.map_err(err("a fence for our lists"))?;
            Ok(Card { queue, kind, done, going: Mutex::default(), landing: Mutex::default() })
        };
        let compute = || {
            let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COMPUTE, ..Default::default() };
            // SAFETY: a plain creation.
            card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for dispatches"))?, 1)
        };
        // (The window's too, and as urgent as that is: [`super::screen`]. That for Ray Reconstruction does not go first: the end of a frame beside the
        // next one is over no sooner for it.)
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0, ..Default::default() };
        // SAFETY: a plain creation.
        let last = card(unsafe { device.CreateCommandQueue(&desc) }.map_err(err("a queue for the end of a frame"))?, 0)?;
        overlap::has_queue(device, &last.queue);
        let signals = Signals::new(device, last.done.clone())?;
        Ok(Submission {
            cards: [card(graphics, 0)?, compute()?, compute()?, compute()?, compute()?, compute()?, last],
            end: Mutex::default(),
            overlaps: overlap::Counts::default(),
            device: device.cast().map_err(err("a device that waits for several fences"))?,
            mapper,
            pairs: Mutex::default(),
            free: Default::default(),
            ready: Default::default(),
            more: Default::default(),
            signals,
            counts: Counts::default(),
        })
    }

    /// The card's queue for one of the engine's.
    pub(crate) fn queue(&self, which: usize) -> &ID3D12CommandQueue {
        &self.cards[which].queue
    }

    /// The engine's queue `which` is given a list with this in it. (It may stay here until [`Self::sent`].)
    pub(crate) fn go(&self, which: usize, orders: Vec<Order>) {
        let card = &self.cards[which];
        let mut g = lock(&card.going);
        for order in orders {
            match order {
                Order::Run(open) => self.runs(which, &mut g, open),
                Order::Later(later) => match later.take() {
                    Some(Ok(open)) => self.runs(which, &mut g, open),
                    Some(Err(open)) => self.lost(open, &self.counts.wrong),
                    None => {}
                },
                Order::Alone(open) if which != 0 => self.lost(open, &self.counts.wrong),
                Order::Alone(open) => self.alone(&mut g, open),
                Order::Wait { address, value } => {
                    self.flush(which, &mut g);
                    labels::went("waits", which, address, value);
                    if which == 0 {
                        queued::waits(address, value);
                    }
                    self.signals.wait(&card.queue, address, value);
                    if which == 0 && g.end {
                        self.signals.wait(&self.cards[LAST].queue, address, value);
                    }
                }
                Order::Write { address, value } => {
                    self.flush(which, &mut g);
                    labels::went("writes", which, address, value);
                    let mut end = lock(&self.end);
                    if which == 0 && g.end {
                        end.words.insert(address);
                        self.signals.write(&self.cards[LAST].queue, address, value, 0);
                    } else if end.words.contains(&address) && self.is_ahead(&mut end, which) {
                        // (The card's fence for the word must not fall: the end's queue says this too, behind both.)
                        g.signalled += 1;
                        let last = &self.cards[LAST].queue;
                        // SAFETY: a fence that lives as long as `self`.
                        unsafe {
                            let _ = card.queue.Signal(&card.done, g.signalled);
                            let _ = last.Wait(&card.done, g.signalled);
                        }
                        self.signals.write(last, address, value, 0);
                    } else {
                        self.signals.write(&card.queue, address, value, self.ahead(&end));
                    }
                }
                Order::Note { address, value } => g.notes.push((address, value)),
            }
        }
    }

    /// A list goes out with the next call.
    fn runs(&self, which: usize, g: &mut Going, mut open: Open) {
        let kind = {
            let pair = &mut lock(&self.pairs)[open.number];
            pair.sent = true;
            pair.kind
        };
        match open.list.cast::<ID3D12CommandList>() {
            Ok(list) if kind == self.cards[which].kind => {
                let led = g.led.as_ref().map_or(0, |(name, _)| *name);
                if led != open.behind {
                    if self.counts.torn.fetch_add(1, Relaxed) < 8 {
                        tracing::warn!("PC renderer: list {} expects list {} before it, found {led}", open.name, open.behind);
                    }
                    // (Without the one before it the textures are not where this one takes them up.)
                    if open.behind != 0 {
                        return self.give_back(open.number);
                    }
                    // The one before ran, and what goes on from it never came. It is ended before a list that has nothing to do with it.
                    if let Err(why) = self.end_split(g) {
                        tracing::error!("PC renderer: could not end a split: {why}");
                        return self.give_back(open.number);
                    }
                }
                if which == 0 && g.end && self.goes_ahead(g, &open) {
                    return self.runs_ahead(g, open, list);
                }
                self.keeps_apart(which, g, &mut open);
                g.led = open.leads.map(|s| (open.name, s));
                super::listing::ran(open.name, which);
                labels::went("run", which, open.name, 0);
                g.group.push(Some(list));
                let to = Self::goes_to(which, g);
                g.ran.push((open.number, open.marks, to));
                self.counts.ran[to].fetch_add(1, Relaxed);
            }
            _ => self.lost(open, &self.counts.wrong),
        }
    }

    /// The end of a frame begins: Ray Reconstruction runs on a queue of its own, behind all the engine's queue was given so far, and what comes behind it
    /// up to the present on the window's. If that is not to be, the engine's queue waits for it and goes on.
    fn alone(&self, g: &mut Going, open: Open) {
        if g.end {
            // (Two pictures in one frame.)
            self.rejoin(g);
        }
        let card = &self.cards[ALONE];
        let kind = lock(&self.pairs)[open.number].kind;
        let (true, Ok(list)) = (kind == card.kind, open.list.cast::<ID3D12CommandList>()) else { return self.lost(open, &self.counts.wrong) };
        if let Err(why) = self.end_split(g) {
            tracing::error!("PC renderer: could not end a split: {why}");
            return self.lost(open, &self.counts.torn);
        }
        lock(&self.pairs)[open.number].sent = true;
        self.flush(0, g);
        let mut end = lock(&self.end);
        let ours = &self.cards[0];
        // From here on nobody can meet the end before this one. (They come here long after it, as a rule.)
        for (which, card) in self.cards.iter().enumerate().filter(|(which, _)| *which != LAST) {
            if self.is_ahead(&mut end, which) {
                end.waited[which] = true;
                if which == 0 {
                    queued::waits_for(OF_LAST);
                }
                // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
                let _ = unsafe { card.queue.Wait(&self.cards[LAST].done, end.n) };
            }
        }
        end.began = true;
        g.end = overlap::ready() && open.touch.is_some();
        if g.end {
            end.light.before(&self.device, &ours.queue);
        }
        g.signalled += 1;
        let mut a = lock(&card.going);
        a.signalled += 1;
        let n = a.signalled;
        // SAFETY: as above.
        unsafe {
            let _ = ours.queue.Signal(&ours.done, g.signalled);
            let _ = card.queue.Wait(&ours.done, g.signalled);
        }
        if g.end {
            end.of.begin();
            end.words.clear();
            if let Some(touch) = &open.touch {
                end.of.copied(&touch.copied);
            }
            overlap::notes(self.overlaps.ends.load(Relaxed) + 1, open.name, true, open.touch.as_deref());
            end.of.add(open.touch.as_deref());
        }
        labels::went("alone", ALONE, open.name, n);
        self.call(ALONE, &[Some(list)]);
        self.counts.ran[ALONE].fetch_add(1, Relaxed);
        lock(&card.landing).push_back(Landing { n, ran: vec![(open.number, open.marks, ALONE)], notes: Vec::new(), word: None, last: 0, soon: false });
        if !g.end {
            queued::waits_for(OF_ALONE);
        }
        // SAFETY: as above.
        unsafe {
            let _ = card.queue.Signal(&card.done, n);
            let _ = self.cards[if g.end { LAST } else { 0 }].queue.Wait(&card.done, n);
        }
    }

    /// The list only copies what the end of the frame has nothing to do with.
    fn goes_ahead(&self, g: &mut Going, open: &Open) -> bool {
        // (One of several that go on from each other has their textures as the one before left them.)
        let alone = g.led.is_none() && open.behind == 0 && open.leads.is_none();
        if !alone && overlap::says() && open.touch.as_deref().is_some_and(|t| t.is_all(false)) {
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Relaxed) < 20 {
                tracing::info!("PC renderer: at the end of a frame: a list of copies goes on from list {}, or another from it ({}, {:?})", open.behind, open.leads.is_some(), g.led.as_ref().map(|l| l.0));
            }
        }
        alone && !open.traces && open.touch.as_deref().is_some_and(|t| lock(&self.end).of.leaves_alone(t))
    }

    /// So it runs on the engine's queue, behind what was in front of the end: the next frame may write that early on. The end's queue tells the processor
    /// of both.
    fn runs_ahead(&self, g: &mut Going, open: Open, list: ID3D12CommandList) {
        self.flush(0, g);
        g.signalled += 1;
        let n = g.signalled;
        super::listing::ran(open.name, 0);
        labels::went("ahead", 0, open.name, n);
        self.call(0, &[Some(list)]);
        let card = &self.cards[0];
        // SAFETY: a fence that lives as long as `self`. (If one of these fails the device is gone, and the next call says it.)
        unsafe {
            let _ = card.queue.Signal(&card.done, n);
            let _ = self.cards[LAST].queue.Wait(&card.done, n);
        }
        self.counts.ran[0].fetch_add(1, Relaxed);
        lock(&card.landing).push_back(Landing { n, ran: vec![(open.number, open.marks, 0)], notes: Vec::new(), word: None, last: 0, soon: false });
    }

    /// The list writes the light's measure: at the end of a frame into our own memory, if it can be ([`overlap::Light`]).
    fn measures(&self, which: usize, g: &mut Going, end: &mut End, touch: &mut overlap::Touch, later: &overlap::Later) {
        if which == 0 && g.end && end.light.leaves(&self.device, later) {
            touch.bytes_written.retain(|w| w[0] != later.va);
            return;
        }
        if which == 0 {
            self.settles(g, end);
        }
        end.light.wrote(later);
    }

    /// What an end left in our own memory goes to its place now, on the queue the engine's lists go to.
    fn settles(&self, g: &mut Going, end: &mut End) {
        if end.light.is_pending() {
            self.flush(0, g);
            if !g.end && self.is_ahead(end, 0) {
                self.waits_for_end(end, 0, g, &[]);
            }
            end.light.settles(&self.device, &self.cards[if g.end { LAST } else { 0 }].queue);
        }
    }

    /// The next signal of the queue for the end of a frame, on its way.
    fn signals_last(&self, end: &mut End) -> u64 {
        end.signalled += 1;
        let last = &self.cards[LAST];
        // SAFETY: the queue's own fence. (If it fails the device is gone, and the next call says it.)
        let _ = unsafe { last.queue.Signal(&last.done, end.signalled) };
        end.signalled
    }

    /// The signal behind the last end, if the card is not there yet.
    fn ahead(&self, end: &End) -> u64 {
        // SAFETY: a plain query.
        if end.n == 0 || unsafe { self.cards[LAST].done.GetCompletedValue() } >= end.n { 0 } else { end.n }
    }

    /// Whether the last end may still run while the queue `which` goes on.
    fn is_ahead(&self, end: &mut End, which: usize) -> bool {
        if end.n == 0 || end.waited[which] {
            return false;
        }
        if self.ahead(end) == 0 {
            end.waited = [true; CARDS];
            self.overlaps.free.fetch_add(u64::from(which == 0), Relaxed);
            return false;
        }
        true
    }

    fn waits_for_end(&self, end: &mut End, which: usize, g: &mut Going, whys: &[Why]) {
        self.flush(which, g);
        end.waited[which] = true;
        labels::went("behind the end", which, end.n, 0);
        if which == 0 {
            queued::waits_for(OF_LAST);
        }
        // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
        let _ = unsafe { self.cards[which].queue.Wait(&self.cards[LAST].done, end.n) };
        self.overlaps.waits(whys);
        overlap::learn(whys);
    }

    /// A list of the end says what it reads and writes. One behind the end waits for it if the two could meet.
    fn keeps_apart(&self, which: usize, g: &mut Going, open: &mut Open) {
        let end = &mut *lock(&self.end);
        let of_end = which == 0 && g.end;
        if let Some(touch) = open.touch.as_deref_mut().filter(|t| !t.instead.is_empty()) {
            let side = match which {
                0 if g.end => Side::End,
                0 if end.n != 0 => Side::After,
                _ => Side::Neither,
            };
            self.overlaps.shown_anew.fetch_add(end.of.sorts_out(&self.device, touch, side), Relaxed);
        }
        if let Some(touch) = open.touch.as_deref_mut()
            && let Some(later) = touch.later.take()
        {
            self.measures(which, g, end, touch, &later);
        }
        let ends = self.overlaps.ends.load(Relaxed);
        if of_end {
            // (An end is of the frame before the one it ends.)
            overlap::notes(ends + 1, open.name, true, open.touch.as_deref());
            end.of.add(open.touch.as_deref());
            end.of.traces |= open.traces;
            return;
        }
        if end.n == 0 {
            return;
        }
        end.of.wrote_since(open.touch.as_deref());
        if which == 0 && overlap::says() {
            overlap::notes(ends, end.nth + 1, false, open.touch.as_deref());
            end.nth += 1;
            self.overlaps.meets(&end.of.meets(open.touch.as_deref()), end.nth);
        }
        if !self.is_ahead(end, which) {
            return;
        }
        let mut whys = end.of.meets(open.touch.as_deref());
        if open.traces && end.of.traces {
            whys.push(Why::Structures);
        }
        if !whys.is_empty() {
            self.waits_for_end(end, which, g, &whys);
        }
    }

    /// Whether what the engine's queue was given last is the end of a frame beside the next. (All of it is on its way then.)
    pub(super) fn at_the_end(&self) -> bool {
        let mut g = lock(&self.cards[0].going);
        self.flush(0, &mut g);
        g.end
    }

    /// The window's list, which reads these textures, is on the queue for the end of the frame too. What comes next is the next frame.
    pub(super) fn is_over(&self, reads: &[u32]) {
        let mut g = lock(&self.cards[0].going);
        if !g.end {
            return;
        }
        if g.led.is_some() {
            return self.rejoin(&mut g);
        }
        let end = &mut *lock(&self.end);
        end.of.tells();
        reads.iter().for_each(|&t| end.of.read(t));
        end.n = self.signals_last(end);
        end.of_last = true;
        end.waited = std::array::from_fn(|which| which == LAST);
        end.nth = 0;
        g.end = false;
        self.overlaps.ends.fetch_add(1, Relaxed);
        self.overlaps.unsaid.fetch_add(u64::from(end.of.is_unsaid()), Relaxed);
    }

    /// The engine's queue goes on behind the end that was begun, as if there had been one queue. Without one: this frame had no such end.
    pub(super) fn goes_on(&self) {
        let mut g = lock(&self.cards[0].going);
        if g.end {
            return self.rejoin(&mut g);
        }
        let end = &mut *lock(&self.end);
        if !std::mem::take(&mut end.began) {
            end.of_last = false;
            self.settles(&mut g, end);
        }
        if end.n != 0 && self.ahead(end) == 0 {
            end.n = 0;
            end.of.begin();
            end.words.clear();
        }
    }

    fn rejoin(&self, g: &mut Going) {
        self.flush(0, g);
        let end = &mut *lock(&self.end);
        end.n = self.signals_last(end);
        end.of_last = false;
        // (The others may still meet it.)
        end.waited = std::array::from_fn(|which| which == LAST || which == 0);
        queued::waits_for(OF_LAST);
        // SAFETY: a fence that lives as long as `self`; its signal is on its queue already.
        let _ = unsafe { self.cards[0].queue.Wait(&self.cards[LAST].done, end.n) };
        g.end = false;
    }

    /// The last list left textures where its next one was to take them up, and that one does not come: one of ours takes them home.
    fn end_split(&self, g: &mut Going) -> Result<(), String> {
        let Some((_, split)) = &g.led else { return Ok(()) };
        let end = self.open(false)?;
        split.finish(&end.list);
        // SAFETY: a fresh graphics list. Its pair keeps the textures until the batch lands.
        let closed = unsafe { end.list.Close() }.and_then(|()| end.list.cast::<ID3D12CommandList>());
        let list = match closed {
            Ok(list) => list,
            Err(e) => {
                self.waste(end);
                return Err(e.to_string());
            }
        };
        let pair = &mut lock(&self.pairs)[end.number];
        pair.sent = true;
        pair.ending = g.led.take().map(|(_, split)| split);
        g.group.push(Some(list));
        let to = Self::goes_to(0, g);
        g.ran.push((end.number, end.marks, to));
        self.counts.ran[to].fetch_add(1, Relaxed);
        Ok(())
    }

    /// That was all of a call of the engine's: it goes out.
    pub(crate) fn sent(&self, which: usize) {
        self.flush(which, &mut lock(&self.cards[which].going));
    }

    /// The card's queue that what comes now for the engine's `which` goes to.
    fn goes_to(which: usize, g: &Going) -> usize {
        if which == 0 && g.end { LAST } else { which }
    }

    fn flush(&self, which: usize, g: &mut Going) {
        if !g.group.is_empty() {
            self.call(Self::goes_to(which, g), &g.group);
            g.group.clear();
        }
    }

    /// The card's queue `to` gets these lists.
    fn call(&self, to: usize, group: &[Option<ID3D12CommandList>]) {
        let queue = &self.cards[to].queue;
        let began = Instant::now();
        // (What the lists read is there.)
        copies::all_made();
        // (If that fails the device is gone, and the next call says it.)
        let _ = self.mapper.before(queue);
        // (Reflex: the first flush of a frame opens its submission; this is where ours execute.)
        super::reflex::submit_begin();
        // SAFETY: closed lists of the queue's kind, which nobody records into before the card is through with them.
        unsafe { queue.ExecuteCommandLists(group) };
        match to {
            0 => queued::sent(queue),
            ALONE => queued::sent_beside(OF_ALONE, queue),
            LAST => queued::sent_beside(OF_LAST, queue),
            _ => {}
        }
        labels::went("called", to, began.elapsed().as_micros() as u64, group.len() as u64);
        self.counts.calls[to].fetch_add(1, Relaxed);
        self.counts.microseconds.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Lists, began.elapsed());
    }

    /// The engine wants `word` to say `value` when its queue has come so far: the end of a batch.
    pub(crate) fn signal(&self, which: usize, word: &Arc<Word>, value: u64) {
        let card = &self.cards[which];
        let mut g = lock(&card.going);
        self.flush(which, &mut g);
        // (What the engine's queue was given of a batch that ends behind the frame's end was told of there: [`Self::alone`].)
        let of_end = which == 0 && g.end;
        let (last, soon) = {
            let end = &mut *lock(&self.end);
            if of_end { (self.signals_last(end), false) } else { (self.ahead(end), overlap::runs_on() && end.of_last && end.of.is_apart()) }
        };
        g.signalled += u64::from(!of_end);
        let n = g.signalled;
        labels::went("ends", which, word.address(), value);
        let (ran, notes) = (std::mem::take(&mut g.ran), std::mem::take(&mut g.notes));
        // (Nobody waits for this on the card: its queues wait for each other by the words of lists alone, and the processor is told in `land`.)
        lock(&card.landing).push_back(Landing { n, ran, notes, word: Some((word.clone(), value)), last, soon: soon && which == 0 && last != 0 });
        self.counts.signals.fetch_add(1, Relaxed);
        if !of_end {
            // SAFETY: the queue's own fence. (If it fails the device is gone, and the next call says it.)
            let _ = unsafe { card.queue.Signal(&card.done, n) };
        }
    }

    /// The engine's processor wrote a word that a queue may wait for.
    pub(crate) fn told(&self, address: u64, value: u64) {
        labels::went("told", 0, address, value);
        // (Lists that wait for it may read what was written before it.)
        copies::all_made();
        queued::told(address, value);
        self.signals.told(address, value);
    }

    /// Does what waited for the card, as far as it has come. How far that is.
    pub(crate) fn land(&self) -> [u64; CARDS] {
        // SAFETY: plain queries. (A device that is gone says all ones: nothing of it matters any more.)
        let done: [u64; CARDS] = std::array::from_fn(|which| unsafe { self.cards[which].done.GetCompletedValue() });
        // (Behind that: a batch that is through finds the words it wrote in memory before its own is.)
        self.signals.look();
        let last = done[LAST];
        for (which, (card, &done)) in self.cards.iter().zip(&done).enumerate() {
            if which == 0 {
                for l in lock(&card.landing).iter_mut().take_while(|l| l.n <= done).filter(|l| l.soon) {
                    l.soon = false;
                    if let Some((word, value)) = &l.word {
                        labels::went("soon", 0, word.address(), *value);
                        self.counts.soon.fetch_add(1, Relaxed);
                        word.soon(*value);
                    }
                }
            }
            loop {
                let l = {
                    let mut landing = lock(&card.landing);
                    if landing.front().is_none_or(|l| l.n > done || l.last > last) {
                        break;
                    }
                    landing.pop_front().expect("just seen")
                };
                for (pair, marks, to) in &l.ran {
                    if let Some(clock) = clock::running() {
                        // (The queues for dispatches count together.)
                        let queue = match *to {
                            0 => 0,
                            ALONE => 2,
                            LAST => 3,
                            _ => 1,
                        };
                        clock.landed(queue, *pair, marks);
                    }
                    super::rings::landed(*pair);
                    self.give_back(*pair);
                }
                for &(address, value) in &l.notes {
                    if word(address & !7).is_some() {
                        // SAFETY: memory of the title's, which its card's queue was told to write.
                        unsafe { AtomicU32::from_ptr(address as *mut u32) }.store(value, Release);
                    }
                }
                if let Some((word, value)) = l.word {
                    labels::went("through", card.kind, word.address(), value);
                    word.reached(value);
                }
            }
        }
        done
    }

    /// Follows the queues until the process ends.
    pub(crate) fn work(&self) {
        // SAFETY: this thread's own. (The engine's threads wait for what it writes.)
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let fences: [Option<ID3D12Fence>; CARDS] = std::array::from_fn(|which| Some(self.cards[which].done.clone()));
        let mut gone = false;
        loop {
            let done = self.land();
            if done.contains(&u64::MAX) {
                if !std::mem::replace(&mut gone, true) {
                    tracing::error!("PC renderer: the card's device is gone: nothing that was sent to it comes back");
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let next = done.map(|d| d + 1);
            // SAFETY: fences and an event that live as long as `self`; as many values as fences. (It is set at once if one is there by now.)
            let asked = unsafe {
                self.device.SetEventOnMultipleFenceCompletion(
                    fences.as_ptr(),
                    next.as_ptr(),
                    CARDS as u32,
                    D3D12_MULTIPLE_FENCE_WAIT_FLAG_ANY,
                    self.signals.wake.0,
                )
            };
            let limit = if asked.is_err() || self.signals.any_late() { LOOK } else { INFINITE };
            // SAFETY: as above.
            unsafe { WaitForSingleObject(self.signals.wake.0, limit) };
        }
    }

    /// Whether the card is through with every list that was begun before `when`, and none of those is still being written.
    pub(crate) fn through(&self, when: Instant) -> bool {
        lock(&self.pairs).iter().all(|p| !p.begun || p.since > when)
    }

    fn give_back(&self, pair: usize) {
        let kind = {
            let pair = &mut lock(&self.pairs)[pair];
            (pair.begun, pair.sent) = (false, false);
            pair.ending = None;
            self.counts.longest.fetch_max(pair.since.elapsed().as_micros() as u64, Relaxed);
            pair.kind
        };
        lock(&self.free[kind]).push(pair);
        *lock(&self.more.0) = true;
        self.more.1.notify_one();
    }

    /// Begins a pair anew that nobody uses.
    fn anew(&self, number: usize) -> Result<(), String> {
        let (allocator, list) = {
            let p = &lock(&self.pairs)[number];
            (p.allocator.clone(), p.list.clone())
        };
        // SAFETY: the card is through with them, and nobody else has them.
        unsafe {
            allocator.Reset().map_err(err("a list's memory again"))?;
            list.Reset(&allocator, None).map_err(err("a list again"))
        }
    }

    /// Begins those anew that are not, so far. `false`: the device is gone.
    pub(crate) fn all_ready(&self) -> bool {
        for (free, ready) in self.free.iter().zip(&self.ready) {
            loop {
                let Some(number) = lock(free).pop() else { break };
                if self.anew(number).is_err() {
                    // (Whoever wants one says what is wrong.)
                    lock(free).push(number);
                    return false;
                }
                lock(ready).push(number);
            }
        }
        true
    }

    /// Begins lists anew as soon as the card is through with them, until the process ends.
    pub(crate) fn make_ready(&self) {
        // SAFETY: this thread's own.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
        while self.all_ready() {
            let mut more = lock(&self.more.0);
            while !std::mem::take(&mut *more) {
                more = self.more.1.wait(more).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// A list of ours that will not run.
    fn lost(&self, open: Open, how: &AtomicU64) {
        how.fetch_add(1, Relaxed);
        self.give_back(open.number);
    }

    /// What the engine's list had in it when it began anew.
    pub(crate) fn forgotten(&self, orders: Vec<Order>) {
        for order in orders {
            match order {
                Order::Run(open) | Order::Alone(open) => self.lost(open, &self.counts.stale),
                Order::Later(later) => {
                    if let Some(Ok(open) | Err(open)) = later.take() {
                        self.lost(open, &self.counts.stale);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn line(&self) -> String {
        let c = &self.counts;
        let n = |v: &AtomicU64| v.load(Relaxed);
        let all = |v: &[AtomicU64]| v.iter().map(|v| n(v).to_string()).collect::<Vec<_>>().join("+");
        let (open, oldest) = lock(&self.pairs).iter().filter(|p| p.begun).fold((0, Duration::ZERO), |(n, o), p| (n + 1, o.max(p.since.elapsed())));
        self.overlaps.all().iter().for_each(|l| tracing::info!("PC renderer: beside the end of a frame: {l}"));
        format!(
            "lists: {} run in {} calls, on the graphics queue, the four compute queues and the two for the end of a frame{}; {:.1} ms in those calls; {} signals; {} lists made, {} begun anew only \
             when wanted, {:.1} ms; the card was \
             through with one {} ms after its beginning at the latest since the last line, {open} are begun now, the oldest {} ms ago; {} \
             never ran because the engine's list began anew, {} had none to run in, {} of the wrong kind, {} torn from the one they go on from; {}; the engine's threads waited for a queue {} times \
             (over at once + soon + woken + not woken), {:.0} ms asleep in all; {} times all but the end of a frame was through first",
            all(&c.ran),
            all(&c.calls),
            self.overlaps.line().unwrap_or_default(),
            n(&c.microseconds) as f64 / 1000.0,
            n(&c.signals),
            lock(&self.pairs).len(),
            n(&c.unready),
            n(&c.waited) as f64 / 1000.0,
            c.longest.swap(0, Relaxed) / 1000,
            oldest.as_millis(),
            n(&c.stale),
            n(&c.nowhere),
            n(&c.wrong),
            n(&c.torn),
            self.signals.line(),
            all(&WAITS),
            n(&SLEPT) as f64 / 1000.0,
            n(&c.soon),
        )
    }
}

impl Lists for Submission {
    fn through(&self, when: Instant) -> bool {
        Submission::through(self, when)
    }

    fn open(&self, compute: bool) -> Result<Open, String> {
        let kind = usize::from(compute);
        let ready = lock(&self.ready[kind]).pop();
        let number = match ready {
            Some(number) => Some(number),
            None => {
                let number = lock(&self.free[kind]).pop();
                if let Some(number) = number {
                    let began = Instant::now();
                    self.anew(number)?;
                    self.counts.unready.fetch_add(1, Relaxed);
                    self.counts.waited.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
                }
                number
            }
        };
        if let Some(number) = number {
            let p = &mut lock(&self.pairs)[number];
            (p.begun, p.since) = (true, Instant::now());
            return Ok(Open { list: p.list.clone(), number, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: 0, leads: None, traces: false, touch: None });
        }
        let kind_of = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE][kind];
        // SAFETY: plain creations.
        let (allocator, list) = unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind_of).map_err(err("memory for a list"))?;
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind_of, &allocator, None).map_err(err("a list"))?;
            (allocator, list.cast::<ID3D12GraphicsCommandList7>().map_err(err("a list that knows barriers"))?)
        };
        let mut pairs = lock(&self.pairs);
        pairs.push(Pair { allocator, list: list.clone(), kind, begun: true, sent: false, since: Instant::now(), ending: None });
        Ok(Open { list, number: pairs.len() - 1, name: 0, marks: Vec::new(), crumbs: Vec::new(), behind: 0, leads: None, traces: false, touch: None })
    }

    fn send(&self, open: Open, token: usize) {
        // SAFETY: the list a context of the engine's has open.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Run(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn later(&self, later: Arc<Later>, token: usize) {
        // SAFETY: as above.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Later(later)),
            None => {
                if let Some(Ok(open) | Err(open)) = later.take() {
                    self.lost(open, &self.counts.nowhere);
                }
            }
        }
    }

    fn send_alone(&self, open: Open, token: usize) {
        // SAFETY: as above.
        match unsafe { objects::List::at(token) } {
            Some(list) => list.put(Order::Alone(open)),
            None => self.lost(open, &self.counts.nowhere),
        }
    }

    fn waste(&self, open: Open) {
        super::rings::wasted(open.number);
        self.give_back(open.number);
    }

    fn still(&self, f: &mut dyn FnMut()) -> Result<(), [usize; 2]> {
        let began = Instant::now();
        loop {
            {
                // (Whoever begins a list needs these.)
                let pairs = lock(&self.pairs);
                let sent = pairs.iter().filter(|p| p.begun && p.sent).count();
                let unsent = pairs.iter().filter(|p| p.begun).count() - sent;
                if unsent + sent == 0 {
                    f();
                    return Ok(());
                }
                if began.elapsed() >= if unsent != 0 { UNSENT } else { THROUGH } {
                    return Err([unsent, sent]);
                }
            }
            // (The thread that follows the queues gives them back.)
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

/// An event, given back in the end.
struct Event(HANDLE);

// SAFETY: a handle of the process, for any of its threads.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A word of the engine's, as the card has it.
struct Signal {
    fence: ID3D12Fence,
    /// Whether somebody signals the fence as the word is written: a queue, or [`Signals::told`].
    followed: bool,
    last: u64,
}

/// A word and its fence that do not say the same yet.
struct Late {
    address: u64,
    value: u64,
    fence: ID3D12Fence,
    /// The card writes it: the memory follows the fence. Else a queue waits for one that nobody was seen to write: the fence follows the memory.
    by_card: bool,
    /// The end of the frame before has to be over too, up to this signal: who reads the word takes it that all before it is done.
    last: u64,
}

/// The words the engine's queues wait for each other with, by address.
struct Signals {
    device: ID3D12Device,
    all: Mutex<HashMap<u64, Signal>>,
    late: Mutex<Vec<Late>>,
    any: AtomicBool,
    wake: Event,
    /// How far the queue for the end of a frame is.
    last: ID3D12Fence,
    waits: AtomicU64,
    writes: AtomicU64,
    told: AtomicU64,
    /// Waits for words nobody was seen to write; writes of less than was there; words whose memory was gone.
    strange: AtomicU64,
    fell: AtomicU64,
    gone: AtomicU64,
}

impl Signals {
    fn new(device: &ID3D12Device, last: ID3D12Fence) -> Result<Signals, String> {
        // SAFETY: a plain creation.
        let wake = Event(unsafe { CreateEventW(None, false, false, None) }.map_err(err("an event for our lists"))?);
        Ok(Signals {
            device: device.clone(),
            all: Mutex::default(),
            late: Mutex::default(),
            any: AtomicBool::new(false),
            wake,
            last,
            waits: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            told: AtomicU64::new(0),
            strange: AtomicU64::new(0),
            fell: AtomicU64::new(0),
            gone: AtomicU64::new(0),
        })
    }

    /// The word's fence, for one who writes `value` or waits (`None`); and whether anybody was seen to write it (now, or before).
    fn fence(&self, address: u64, value: Option<u64>) -> Option<(ID3D12Fence, bool)> {
        let mut all = lock(&self.all);
        let s = match all.entry(address) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                // SAFETY: a plain creation. (If it fails the device is gone, and the next call says it.)
                let fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
                e.insert(Signal { fence, followed: false, last: 0 })
            }
        };
        if let Some(value) = value {
            if value < s.last {
                self.fell.fetch_add(1, Relaxed);
            }
            s.last = value;
            if !std::mem::replace(&mut s.followed, true) {
                // From now on it is signalled as it is written: nothing may set it to what the memory said some time ago.
                lock(&self.late).retain(|l| l.by_card || l.address != address);
            }
        }
        Some((s.fence.clone(), s.followed))
    }

    fn write(&self, queue: &ID3D12CommandQueue, address: u64, value: u64, last: u64) {
        self.writes.fetch_add(1, Relaxed);
        let Some((fence, _)) = self.fence(address, Some(value)) else { return };
        // SAFETY: a fence that lives as long as `self`.
        let _ = unsafe { queue.Signal(&fence, value) };
        self.is_late(Late { address, value, fence, by_card: true, last });
    }

    fn wait(&self, queue: &ID3D12CommandQueue, address: u64, value: u64) {
        self.waits.fetch_add(1, Relaxed);
        let Some((fence, followed)) = self.fence(address, None) else { return };
        // SAFETY: as above, and a plain query.
        let there = unsafe {
            let _ = queue.Wait(&fence, value);
            fence.GetCompletedValue() >= value
        };
        // (One that was set once and for all is waited for again and again.)
        if !followed && !there {
            self.strange.fetch_add(1, Relaxed);
            self.is_late(Late { address, value, fence, by_card: false, last: 0 });
        }
    }

    fn told(&self, address: u64, value: u64) {
        self.told.fetch_add(1, Relaxed);
        let Some((fence, _)) = self.fence(address, Some(value)) else { return };
        // SAFETY: as above.
        let _ = unsafe { fence.Signal(value) };
    }

    fn is_late(&self, l: Late) {
        lock(&self.late).push(l);
        if !self.any.swap(true, Release) {
            // SAFETY: ours.
            let _ = unsafe { SetEvent(self.wake.0) };
        }
    }

    fn any_late(&self) -> bool {
        self.any.load(Acquire)
    }

    /// Lets memory and fences say the same.
    fn look(&self) {
        if !self.any_late() {
            return;
        }
        let mut late = lock(&self.late);
        late.retain(|l| {
            // SAFETY: a plain query.
            if l.by_card && unsafe { l.fence.GetCompletedValue() < l.value || self.last.GetCompletedValue() < l.last } {
                return true;
            }
            let Some(now) = word(l.address) else {
                self.gone.fetch_add(1, Relaxed);
                return false;
            };
            if l.by_card {
                // SAFETY: memory of the title's with a word its queues use, which is there.
                unsafe { AtomicU64::from_ptr(l.address as *mut u64) }.store(l.value, Release);
                labels::went("in memory", 0, l.address, l.value);
                return false;
            }
            if now >= l.value {
                // SAFETY: nobody else signals it (see [`Self::fence`], which takes this lock).
                let _ = unsafe { l.fence.Signal(now) };
            }
            now < l.value
        });
        self.any.store(!late.is_empty(), Release);
    }

    fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "{} words between the queues: {} waits, {} writes of the card's, {} of the processor's; {} waits for one nobody was seen to write, {} \
             writes of less than was there, {} words whose memory was gone",
            lock(&self.all).len(),
            n(&self.waits),
            n(&self.writes),
            n(&self.told),
            n(&self.strange),
            n(&self.fell),
            n(&self.gone),
        )
    }
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
