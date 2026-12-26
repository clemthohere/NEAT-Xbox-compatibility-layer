//! The wait before each of the engine's game ticks, timed from the engine's own threads and the card: Reflex's aim (the input is read as late as the
//! frame allows) without the driver's guess at how late that is (`docs/PC_RENDER.md`, "Reflex").
//!
//! The engine runs a frame on two threads. The update thread's tick reads the pads, updates the game, waits until the render thread has finished
//! the frame before, and writes down this one's draws for it. While the update thread is the faster of the two, a tick that starts at once only
//! stands at that hand-over, with its input growing old. The driver's sleep ([`super::reflex`]) removes that standing, but it aims at the card: it starts a tick
//! for when the card has finished the frame before, where the engine gives the card its lists all through the render thread's frame. The render
//! thread then stands without work, and so does the card.
//!
//! Three places of the engine's say how a hand-over went ([`super::hooks`]):
//!
//! * `sync_render`: the update thread has done its tick. Its first step lets the render thread into the frame; then it waits until that one has
//!   finished the frame before, and the frame heaps turn.
//! * `await_update`: the render thread has finished its frame. In that function it waits to be let into the next.
//!
//! So the render thread is let in, and takes the frame, before the heaps turn: always where the update thread was first, and now and then where it
//! was not, by who is quicker by a few microseconds. What it takes is the tick that came to `sync_render` last. (Once it was the one whose heaps had
//! turned. That was the frame before's then, or none: ticks were let go a frame too late, the render thread stood for the next, that one was let go
//! at once, and every few frames one took twice as long.) From the end of a tick until the render thread takes it, less what the render thread stood
//! for it, is how much later (or sooner) the tick could have begun with the render thread none the wiser: it gives a time of the day at which the
//! tick was due.
//!
//! Where the card is the slowest of the three, the render thread's frames pile up before it instead: it runs each on time, and the card begins it a
//! frame later. The input is then younger if the render thread stands a while too, for as long as the card still has something to run when the next
//! lists come. How long that is, [`super::queued`] says: for each submission of a frame, when the card had run what was sent before it. The least of
//! these in a frame is how much later still its tick could have begun with the card none the wiser. That is the time of the day at which the tick was
//! due for the card, known about two frames later.
//!
//! From the dues of the last frames ([`Dues`], one for the render thread and one for the card) the next tick has its own, a frame apart each, and is
//! let go sooner than that by as much as keeps the standing within [`STANDS_US`] a frame, going by how far off such forecasts were of late. The
//! later of the two counts: the render thread may stand while the card has work, and the card stands anyway where the threads are slower.
//!
//! (Ported from the old renderer's `larp_gpu::tickpace`.)
use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// No longer wait than this, whatever the threads say (a loading stall).
const MOST_US: i64 = 50_000;
/// Frames the render thread has begun and the engine has not presented: one present is on its way while it begins the next. More are of a frame that
/// was never presented.
const MOST_AHEAD: usize = 3;
/// Frames the time for one is averaged over.
const AVERAGED: usize = 12;
/// Forecasts it goes by how far off they were: at most, and before it goes
/// by them.
const FORECASTS: usize = 96;
const FORECASTS_LEAST: usize = 24;
/// How long the render thread or the card may stand in a frame, on average,
/// for the input to be younger: a little over one percent of a frame.
const STANDS_US: i64 = 400;

/// When a frame's tick could have begun with the render thread, or the card, none the wiser.
#[derive(Clone, Copy)]
struct Known {
    number: u64,
    /// In microseconds of [`State::at`].
    due: i64,
    /// It stood so long in the frame: all after it is so much later.
    stood: i64,
}

/// When the last ticks were due for one of the two that run their frames, the render thread or the card, and the forecasts from it.
#[derive(Default)]
struct Dues {
    /// The last [`AVERAGED`] frames and the one before, oldest first.
    known: VecDeque<Known>,
    /// By how much the last [`FORECASTS`] were too soon (negative: too
    /// late), oldest first.
    off: VecDeque<i64>,
}

impl Dues {
    const fn new() -> Self {
        Self { known: VecDeque::new(), off: VecDeque::new() }
    }

    fn know(&mut self, frame: Known, forecast: Option<i64>) {
        if let Some(forecast) = forecast {
            if self.off.len() == FORECASTS {
                self.off.pop_front();
            }
            self.off.push_back(frame.due - forecast);
        }
        if self.known.len() > AVERAGED {
            self.known.pop_front();
        }
        self.known.push_back(frame);
    }

    /// The time for a frame: from one to the next without what was stood, on average. A step more than half the usual one off it (a stall, a scene
    /// that changes) counts as one that is half off. None before enough are known.
    fn each(&self) -> Option<i64> {
        if self.known.len() <= AVERAGED {
            return None;
        }
        let steps = || {
            let next = self.known.iter().skip(1);
            self.known.iter().zip(next).filter(|(a, b)| b.number > a.number).map(|(a, b)| {
                let frames = (b.number - a.number) as i64;
                ((b.due - a.due - a.stood) / frames, frames)
            })
        };
        let mut all: Vec<_> = steps().map(|(step, _)| step).collect();
        let middle = all.len() / 2;
        let usual = (!all.is_empty()).then(|| *all.select_nth_unstable(middle).1)?.max(0);
        let (sum, frames) = steps().fold((0, 0), |(sum, n), (step, frames)| (sum + step.clamp(usual / 2, usual * 3 / 2) * frames, n + frames));
        Some(sum / frames)
    }

    /// When the tick of frame `number` is due.
    fn forecast(&self, number: u64) -> Option<i64> {
        let (each, first, last) = (self.each()?, self.known.front()?, self.known.back()?);
        let ahead = number.checked_sub(last.number)?;
        let mut before = *first;
        let place = self.known.iter().skip(1).fold(first.due, |place, k| {
            let place = place + before.stood + each * k.number.saturating_sub(before.number) as i64;
            before = *k;
            let off = k.due - place;
            // Half of what a frame was off its place is its threads' alone (a long tick) and gone with the next, half stays. After a stall all does.
            place + if off.abs() > each / 2 { off } else { off / 2 }
        });
        Some(place + last.stood + each * ahead as i64)
    }

    /// How long before their forecasts ticks are let go, once enough of them
    /// are known: the least with which nobody would have stood for them longer
    /// than [`STANDS_US`] a frame.
    fn sooner(&self) -> Option<i64> {
        if self.off.len() < FORECASTS_LEAST {
            return None;
        }
        // By how much each was too late, the worst first. (No wait would have been right for a stall: it counts as half a frame.)
        let most = self.each()? / 2;
        let mut late: Vec<_> = self.off.iter().map(|off| (-off).clamp(0, most)).collect();
        late.sort_unstable_by(|a, b| b.cmp(a));
        let mut over = -stands() * late.len() as i64;
        for (n, &l) in (1..).zip(&late) {
            // With this one and those before it still too late.
            over += l;
            let sooner = over / n;
            if sooner >= late.get(n as usize).copied().unwrap_or(0) {
                return Some(sooner);
            }
        }
        Some(0)
    }

    /// When the tick of frame `number` is due, and when it is to begin for that.
    fn next(&self, number: u64) -> (Option<i64>, Option<i64>) {
        let due = self.forecast(number);
        (due, due.zip(self.sooner()).map(|(due, sooner)| due - sooner))
    }
}

/// `LARP_REFLEX_STANDS_US`: [`STANDS_US`], to measure with.
fn stands() -> i64 {
    static US: OnceLock<i64> = OnceLock::new();
    *US.get_or_init(|| {
        std::env::var("LARP_REFLEX_STANDS_US")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|us| (0..=20_000).contains(us))
            .unwrap_or(STANDS_US)
    })
}

/// What the log's line sums, since the last one.
#[derive(Default)]
struct Sums {
    frames: u32,
    waited: i64,
    update_stood: i64,
    render_stood: i64,
    /// The render thread stood for the card (the engine's wait for a fence).
    card_awaited: i64,
    /// The card's graphics queue stood empty.
    card_stood: i64,
    /// Frames the card was looked at for, and what it had left in them.
    looked: u32,
    card_left: i64,
    /// Frames for which the render thread stood over a millisecond.
    starved: u32,
    /// Frames the card is through with, and how long before that their ticks began: the age of their input.
    aged: u32,
    age: i64,
    /// For [`trace`]: every hand-over (the wait before the tick, how long that lay until the render thread took it, what that one stood); every frame the card
    /// was looked at for (its number, when its tick began, how long that had been over as the render thread began the frame, `left`, `room`, what the
    /// card stood, the forecast and when the render thread began it); every submission the card has run (its frame, when it came and when the card
    /// had run it).
    each: Vec<[i64; 3]>,
    known: Vec<[i64; 8]>,
    sent: Vec<[i64; 3]>,
}

/// A tick: its forecasts are for the render thread and for the card ([`Dues`]).
#[derive(Clone, Copy, Default)]
struct Tick {
    /// The wait before it.
    waited: i64,
    began: i64,
    forecasts: [Option<i64>; 2],
}

/// The hand-over under way.
#[derive(Default)]
struct Under {
    /// The forecasts of the tick about to begin.
    forecasts: [Option<i64>; 2],
    /// The tick being run.
    tick: Option<Tick>,
    /// The tick that is over and when it was, until the render thread takes it. (The next may have begun by then.)
    over: Option<(Tick, i64)>,
    /// Since when the update thread stands at the hand-over.
    stands: Option<Instant>,
}

/// A frame from its hand-over until the card has begun all of it.
struct Frame {
    number: u64,
    /// Its tick, and how long that had been over as the render thread began the frame.
    tick: Tick,
    lay: i64,
    /// When the render thread began it.
    rendered: i64,
    /// [`State::blocked`] at the hand-over.
    blocked: i64,
    /// The least the card still had to run as one of its submissions came;
    /// negative: it had stood so long before one.
    left: Option<i64>,
    /// The least by which one of them could have come later: that, what the engine had stood for the card in the frame before it, and what the card
    /// had stood in the frame before it, by which it would have been through sooner.
    room: i64,
    /// The card's graphics queue stood empty in it.
    stood: i64,
    /// Submissions of it that came while the card had others to run, whose
    /// end is not seen yet.
    open: u32,
    /// The engine has presented it: no more submissions of it come.
    presented: bool,
}

struct State {
    /// For the render thread, and for the card.
    threads: Dues,
    card: Dues,
    under: Under,
    /// What [`State::at`] counts from.
    epoch: Option<Instant>,
    /// Oldest first.
    frames: VecDeque<Frame>,
    /// The number last given to a frame.
    number: u64,
    /// How long the engine's frames stood for the card so far, on whichever threads, and until when that is counted.
    blocked: i64,
    blocked_until: i64,
    /// The two frames the card ran last: their number, when their tick began and when the card was through with what it has run of them. (Two: the end of
    /// one may run beside the start of the next.)
    ran: VecDeque<[i64; 3]>,
    sums: Sums,
}

static STATE: Mutex<State> = Mutex::new(State::new());

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn us(d: Duration) -> i64 {
    d.as_micros().min(1_000_000) as i64
}

impl State {
    const fn new() -> Self {
        Self {
            threads: Dues::new(),
            card: Dues::new(),
            under: Under { forecasts: [None; 2], tick: None, over: None, stands: None },
            epoch: None,
            frames: VecDeque::new(),
            number: 0,
            blocked: 0,
            blocked_until: 0,
            ran: VecDeque::new(),
            sums: Sums {
                frames: 0,
                waited: 0,
                update_stood: 0,
                render_stood: 0,
                card_awaited: 0,
                card_stood: 0,
                looked: 0,
                card_left: 0,
                starved: 0,
                aged: 0,
                age: 0,
                each: Vec::new(),
                known: Vec::new(),
                sent: Vec::new(),
            },
        }
    }

    /// `now` in microseconds.
    fn at(&mut self, now: Instant) -> i64 {
        now.saturating_duration_since(*self.epoch.get_or_insert(now)).as_micros() as i64
    }

    /// The wait before the tick about to begin.
    fn next(&mut self, now: Instant) -> i64 {
        let now = self.at(now);
        // It is the next frame's, if it has one. (The render thread may not have begun the one before yet.)
        let number = self.number + 1 + u64::from(self.under.over.is_some());
        let (threads, card) = (self.threads.next(number), self.card.next(number));
        self.under.forecasts = [threads.0, card.0];
        // (Before enough is known, as in the engine's first frames, a tick begins at once.)
        threads.1.max(card.1).map_or(0, |begins| (begins - now).clamp(0, MOST_US))
    }

    /// A tick begins at `now`, after `waited`.
    fn tick(&mut self, waited: i64, now: Instant) {
        self.under.tick = Some(Tick { waited, began: self.at(now), forecasts: std::mem::take(&mut self.under.forecasts) });
        self.under.stands = None;
    }

    /// The tick is over: the update thread lets the render thread into the frame, and needs it to be through with the one before.
    fn ready(&mut self, now: Instant) {
        if let Some(tick) = self.under.tick.take() {
            self.under.over = Some((tick, self.at(now)));
            self.under.stands = Some(now);
        }
    }

    /// The update thread has stood for the render thread (the heaps' flip): before or after that one took the tick.
    fn met(&mut self, now: Instant) {
        if let Some(since) = self.under.stands.take() {
            self.sums.update_stood += us(now.saturating_duration_since(since));
        }
    }

    /// The render thread has stood for `stood` and begins the frame at `now`. The card is looked at for it with `card`.
    fn render_begins(&mut self, stood: i64, card: bool, now: Instant) {
        let Some((tick, over)) = self.under.over.take() else { return };
        let now = self.at(now);
        let lay = now - over;
        self.sums.frames += 1;
        self.sums.waited += tick.waited;
        self.sums.render_stood += stood;
        self.sums.starved += u32::from(stood > 1_000);
        if trace() {
            self.sums.each.push([tick.waited, lay, stood]);
        }
        self.number += 1;
        self.threads.know(Known { number: self.number, due: tick.began + lay - stood, stood }, tick.forecasts[0]);
        if !card {
            self.frames.clear();
            self.card = Dues::new();
            return;
        }
        self.frames.push_back(Frame {
            number: self.number,
            tick,
            lay,
            rendered: now,
            blocked: self.blocked,
            left: None,
            room: MOST_US,
            stood: 0,
            open: 0,
            presented: false,
        });
        if self.frames.iter().filter(|f| !f.presented).count() > MOST_AHEAD
            && let Some(lost) = self.frames.iter().position(|f| !f.presented)
        {
            self.frames.remove(lost);
            self.settle();
        }
    }

    /// The frame whose submissions come now.
    fn submitted(&mut self) -> Option<&mut Frame> {
        self.frames.iter_mut().find(|f| !f.presented)
    }

    /// One of the engine's threads stood for the card.
    fn card_waited(&mut self, from: Instant, to: Instant) {
        let (from, to) = (self.at(from).max(self.blocked_until), self.at(to));
        if to > from {
            self.blocked += to - from;
            self.blocked_until = to;
        }
    }

    /// The card had `left` to run (negative: it had stood so long) as a
    /// submission of frame `number` came, before which the frame had stood
    /// `blocked` for the card and for which `open` was counted.
    fn card_had(&mut self, number: u64, left: i64, blocked: i64, open: u32) {
        if let Some(f) = self.frames.iter_mut().find(|f| f.number == number) {
            f.left = Some(f.left.map_or(left, |least| least.min(left)));
            f.room = f.room.min(if left < 0 { left } else { left + blocked } - f.stood);
            f.stood += (-left).max(0);
            f.open -= open;
            self.settle();
        }
    }

    /// The card is through with a submission of frame `number`, whose tick began at `began`.
    fn ran(&mut self, number: u64, began: i64, done: i64) {
        let number = number as i64;
        if let Some([.., through]) = self.ran.iter_mut().find(|r| r[0] == number) {
            *through = done.max(*through);
        } else if self.ran.back().is_none_or(|last| last[0] < number) {
            self.ran.push_back([number, began, done]);
            if self.ran.len() > 2
                && let Some([_, began, through]) = self.ran.pop_front()
            {
                self.sums.aged += 1;
                self.sums.age += through - began;
            }
        }
    }

    /// Takes the frames all is known of.
    fn settle(&mut self) {
        while self.frames.front().is_some_and(|f| f.presented && f.open == 0) {
            let Some(f) = self.frames.pop_front() else { return };
            if let Some(left) = f.left {
                self.sums.looked += 1;
                self.sums.card_left += left;
                if trace() {
                    let (number, forecast) = (f.number as i64, f.tick.forecasts[1].unwrap_or(0));
                    self.sums.known.push([number, f.tick.began, f.lay, left, f.room, f.stood, forecast, f.rendered]);
                }
                let due = f.tick.began + f.lay + f.room;
                self.card.know(Known { number: f.number, due, stood: f.stood }, f.tick.forecasts[1]);
            }
        }
    }
}

/// Who times the wait before a tick while Reflex is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    Title,
    Driver,
    /// Nobody (to measure against): the ticks start at once.
    None,
}

fn parse_by(value: &str) -> By {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "title" => By::Title,
        "driver" => By::Driver,
        "none" | "off" => By::None,
        _ => {
            tracing::warn!(value, "LARP_REFLEX_PACE is title, driver or none: it is title now");
            By::Title
        }
    }
}

/// `LARP_REFLEX_PACE`: `title` (unset), `driver` as before it, `none`.
fn by() -> By {
    static BY: OnceLock<By> = OnceLock::new();
    *BY.get_or_init(|| parse_by(&std::env::var("LARP_REFLEX_PACE").unwrap_or_default()))
}

/// Whether the wait before a tick is this module's and not the driver's, while Reflex is on ([`super::reflex::title_paces`]).
pub(super) fn by_title() -> bool {
    by() != By::Driver
}

/// `LARP_REFLEX_LEAD=0`: the wait goes by the engine's threads alone.
fn leads() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_REFLEX_LEAD").is_ok_and(|v| matches!(v.trim(), "0" | "off")))
}

/// `LARP_REFLEX_TRACE=1`: every frame in the log's line, and the card is looked at whoever paces.
fn trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_REFLEX_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// Whether [`super::queued`] may ever be needed in this run.
pub(super) fn may_look() -> bool {
    by() == By::Title && leads() || trace()
}

/// Whether it is now.
pub(super) fn looks() -> bool {
    by() == By::Title && leads() && super::reflex::asked_for() || trace()
}

/// A submission to the card's graphics queue: the frame it is for, when that one's tick began, and how long it had stood for the card until then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sent {
    pub(super) frame: u64,
    pub(super) began: i64,
    pub(super) blocked: i64,
}

/// The graphics queue got something to run: to be given to [`Clock::left`] and [`Clock::ran`]. (None: it is for no frame of a tick.)
pub(super) fn sent() -> Option<Sent> {
    let mut s = state();
    let blocked = s.blocked;
    let f = s.submitted()?;
    f.open += 1;
    Some(Sent { frame: f.number, began: f.tick.began, blocked: blocked - f.blocked })
}

/// A queue beside it got something to run: for [`Clock::ran`] alone.
pub(super) fn sent_beside() -> Option<Sent> {
    let mut s = state();
    let f = s.submitted()?;
    Some(Sent { frame: f.number, began: f.tick.began, blocked: 0 })
}

/// Tells this module what [`super::queued`] saw.
pub(super) struct Clock;

impl super::queued::Hears for Clock {
    fn left(&mut self, sent: Option<Sent>, left: Option<i64>) {
        let mut s = state();
        s.sums.card_stood += left.map_or(0, |left| (-left).max(0));
        match (sent, left) {
            (Some(sent), Some(left)) => s.card_had(sent.frame, left, sent.blocked, 1),
            (Some(sent), None) => {
                if let Some(f) = s.frames.iter_mut().find(|f| f.number == sent.frame) {
                    f.open -= 1;
                    s.settle();
                }
            }
            (None, _) => {}
        }
    }

    fn ran(&mut self, sent: Option<Sent>, came: Instant, done: Instant) {
        let mut s = state();
        let (came, done) = (s.at(came), s.at(done));
        if let Some(sent) = sent {
            s.ran(sent.frame, sent.began, done);
        }
        if trace() && s.sums.sent.len() < 1_500 {
            s.sums.sent.push([sent.map_or(0, |sent| sent.frame as i64), came, done]);
        }
    }
}

/// The engine has presented a frame.
pub(super) fn presented() {
    let mut s = state();
    if let Some(f) = s.submitted() {
        f.presented = true;
        s.settle();
    }
}

/// The wait before the tick about to run, on the update thread. Returns after it.
pub(super) fn wait() {
    let before = Instant::now();
    let give = if by() == By::Title { state().next(before) } else { 0 };
    super::pace::sleep(Duration::from_micros(give as u64));
    let now = Instant::now();
    state().tick(us(now.saturating_duration_since(before)), now);
}

/// The tick about to run was paced by the driver, which slept for `waited` (or by nobody): its hand-over counts as one after a wait of this module's.
pub(super) fn driver_waited(waited: Duration) {
    state().tick(us(waited), Instant::now());
}

/// `sync_render` begins, on the update thread. (Before anything in it: the render thread may take the tick at once.)
pub(super) fn sync_begins() {
    state().ready(Instant::now());
}

/// The frame heaps turn: the update thread has waited for the render thread.
pub(super) fn met() {
    state().met(Instant::now());
}

thread_local! {
    /// This is the engine's render thread.
    static RENDERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The calling thread has stood for the card since `from`. What counts is the engine's render thread's.
pub(super) fn card_awaited(from: Instant) {
    if RENDERS.get() {
        let now = Instant::now();
        let mut s = state();
        s.sums.card_awaited += us(now.saturating_duration_since(from));
        s.card_waited(from, now);
    }
}

/// Runs the engine's `await_update` on the render thread, timed.
pub(super) fn awaiting<R>(wait: impl FnOnce() -> R) -> R {
    RENDERS.set(true);
    let before = Instant::now();
    let r = wait();
    let now = Instant::now();
    let look = looks();
    state().render_begins(us(now.saturating_duration_since(before)), look, now);
    r
}

/// The log's line of the ticks since the last one.
pub(super) fn line() -> Option<String> {
    let sums = std::mem::take(&mut state().sums);
    if sums.frames == 0 {
        return None;
    }
    let each = |us: i64, of: u32| us as f64 / 1e3 / f64::from(of.max(1));
    let ms = |us| each(us, sums.frames);
    let who = match by() {
        _ if !super::reflex::asked_for() => "nobody (Reflex is off)",
        By::Title if super::reflex::title_paces() => "the engine's threads and the card",
        By::None => "nobody",
        _ => "the driver",
    };
    let mut line = format!(
        "game ticks, paced by {who}: {} hand-overs; {:.2} ms waited before a tick; then the update thread stood {:.2} ms for the render thread, and the \
         render thread {:.2} ms for the update thread (over 1 ms in {}) and {:.2} ms for the card",
        sums.frames,
        ms(sums.waited),
        ms(sums.update_stood),
        ms(sums.render_stood),
        sums.starved,
        ms(sums.card_awaited),
    );
    if sums.looked > 0 {
        line += &format!(
            "; the card's graphics queue stood empty {:.2} ms, had {:.2} ms left to run at a frame's tightest submission ({} frames), and was through \
             with a frame {:.2} ms after its tick began",
            ms(sums.card_stood),
            each(sums.card_left, sums.looked),
            sums.looked,
            each(sums.age, sums.aged),
        );
    }
    if trace() {
        line += &format!("\nhand-overs, us waited, lay before the render thread took it, render stood: {:?}", sums.each);
        line += &format!("\nframes, us: number, tick, lay before the render thread took it, left, room, card stood, forecast, render began: {:?}", sums.known);
        line += &format!("\nsubmissions, us: frame, sent, run by the card: {:?}", sums.sent);
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise of up to `most`, the same in every run.
    fn noise(i: usize, most: i64) -> i64 {
        (i as i64).wrapping_mul(2_654_435_761).rem_euclid(1 << 32) * most >> 32
    }

    /// What the engine and the card take for a frame, in microseconds, and what goes wrong.
    #[derive(Clone, Copy)]
    struct Engine {
        tick: i64,
        render: i64,
        card: i64,
        /// The render thread stands so long in the middle of this frame.
        stall: Option<(usize, i64)>,
        /// The card's time grows by so much from this frame on, over 30 frames.
        more: (usize, i64),
        paced: bool,
        looked_at: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    enum Does {
        /// The card had `.1` left as a submission of frame `.0` came, which had stood `.2` for the card before.
        Had(u64, i64, i64),
        Submits(usize, usize),
        Ends(usize),
        /// The render thread is through with the frame before this one, and with standing for the card since `.1`.
        Free(usize, i64),
        /// The frame heaps turn.
        Met,
        Ready(usize),
        Begins(usize),
        Next(usize),
    }

    /// The engine's two threads and the card, everything in the order it happens. At the end of a tick the render thread is let into the frame, and
    /// the update thread needs it to be through with the one before; with that the heaps turn and the update thread writes down the frame's draws,
    /// from which the render thread gives the card lists all through its frame, and it ends that when the card is through with the frame before the
    /// last. Returns when the card was through with each frame, and how old its input was then.
    fn engine(frames: usize, e: Engine) -> Vec<(i64, i64)> {
        const DRAWS: i64 = 1_100;
        let mut s = State::new();
        let start = Instant::now();
        s.at(start);
        let at = |us: i64| start + Duration::from_micros(us as u64);
        let mut events = std::collections::BTreeSet::from([(0, 0, Does::Next(0)), (0, 1, Does::Free(0, 0))]);
        let mut order = 2;
        let (mut began, mut done, mut number) = (vec![0; frames], vec![0; frames], vec![0; frames]);
        let (mut ready, mut free) = (None, None);
        let mut card_done = 0i64;
        while let Some((now, _, does)) = events.pop_first() {
            let mut then = |time: i64, does| {
                events.insert((time.max(now), order, does));
                order += 1;
            };
            match does {
                Does::Next(i) => {
                    let waited = if e.paced { s.next(at(now)) } else { 0 };
                    then(now + waited, Does::Begins(i));
                    began[i] = now;
                }
                Does::Begins(i) => {
                    s.tick(now - began[i], at(now));
                    began[i] = now;
                    then(now + e.tick + noise(i, e.tick / 10), Does::Ready(i));
                }
                Does::Ready(i) => {
                    s.ready(at(now));
                    ready = Some(i);
                }
                Does::Met => s.met(at(now)),
                Does::Free(i, since) => {
                    s.card_waited(at(since), at(now));
                    free = Some((i, now));
                }
                Does::Submits(i, n) => {
                    let blocked = s.blocked;
                    if let Some(f) = s.submitted() {
                        assert_eq!(f.number, number[i]);
                        f.open += 1;
                        then(card_done, Does::Had(f.number, card_done - now, blocked - f.blocked));
                    }
                    let more = e.more.1 * (i as i64 - e.more.0 as i64).clamp(0, 30) / 30;
                    let work = e.card + more + noise(i * 5 + 1, e.card / 20);
                    card_done = card_done.max(now) + work * [20, 25, 25, 30][n] / 100;
                    done[i] = card_done;
                }
                Does::Had(number, left, blocked) => s.card_had(number, left, blocked, 1),
                Does::Ends(i) => {
                    if let Some(f) = s.submitted() {
                        f.presented = true;
                        s.settle();
                    }
                    then(i.checked_sub(1).map_or(0, |before| done[before]), Does::Free(i + 1, now));
                }
            }
            if let (Some(i), Some((next, since))) = (ready, free)
                && i == next
            {
                (ready, free) = (None, None);
                // A render thread that stood has to wake first: the heaps may have turned by then.
                let woken = if since < now { noise(i * 3 + 2, 40) } else { 0 };
                if woken > 20 {
                    s.met(at(now + 20));
                } else {
                    then(now + 20, Does::Met);
                }
                s.render_begins(now + woken - since, e.looked_at, at(now + woken));
                number[i] = s.number;
                let long = e.render + noise(i * 7 + 3, e.render / 10) + e.stall.map_or(0, |(at, long)| if at == i { long } else { 0 });
                let begins = now + DRAWS;
                if i + 1 < frames {
                    then(begins, Does::Next(i + 1));
                }
                for (n, part) in [5, 50, 80, 99].into_iter().enumerate() {
                    then(begins + long * part / 100, Does::Submits(i, n));
                }
                then(begins + long, Does::Ends(i));
            }
        }
        (0..frames).map(|i| (done[i], done[i] - began[i])).collect()
    }

    /// The time for a frame and the age of its input, on average over these.
    fn over(frames: &[(i64, i64)], these: std::ops::Range<usize>) -> (f64, f64) {
        let n = these.len() as f64;
        let age: i64 = frames[these.clone()].iter().map(|f| f.1).sum();
        ((frames[these.end - 1].0 - frames[these.start - 1].0) as f64 / n, age as f64 / n)
    }

    /// The time from frame to frame, the middle one and the one that 95 of 100 stay within.
    fn even(frames: &[(i64, i64)], these: std::ops::Range<usize>) -> (i64, i64) {
        let mut all: Vec<_> = these.map(|i| frames[i].0 - frames[i - 1].0).collect();
        all.sort_unstable();
        (all[all.len() / 2], all[all.len() * 95 / 100])
    }

    /// A title that the card limits, as this one is at 3840x2160.
    const CARD: Engine =
        Engine { tick: 8_000, render: 8_500, card: 27_000, stall: None, more: (0, 0), paced: true, looked_at: true };

    #[test]
    fn whoever_is_the_slowest_the_input_is_younger_at_nearly_the_same_rate() {
        for (tick, render, card, younger) in
            [(8_000, 8_500, 27_000, 40_000.0), (11_000, 18_000, 45_000, 70_000.0), (8_000, 24_000, 15_000, 14_000.0), (20_000, 20_000, 20_000, -500.0)]
        {
            let e = Engine { tick, render, card, ..CARD };
            let (free, old) = over(&engine(3_000, Engine { paced: false, ..e }), 1_000..3_000);
            let (paced, new) = over(&engine(3_000, e), 1_000..3_000);
            assert!(paced < free * 1.02, "{tick} {render} {card}: {free} -> {paced}");
            assert!(new < old - younger, "{tick} {render} {card}: {old} -> {new}");
        }
    }

    /// Whoever is the slowest, and where two or all three are nearly as slow, which is where a wait that is a little off shows. (With each hand-over
    /// put down to the tick before it, 95 of 100 frames of the first came within 39.8 ms, not 21.1, and the mean one took 24.5, not 20.7.)
    #[test]
    fn frames_come_evenly() {
        let titles = [(8_700, 11_400, 20_000), (8_700, 11_400, 13_000), (8_700, 9_000, 14_500), (10_000, 11_400, 11_000), (11_000, 10_000, 12_000), (8_000, 24_000, 15_000)];
        for (tick, render, card) in titles {
            let e = Engine { tick, render, card, ..CARD };
            let (free, paced) = (even(&engine(3_000, Engine { paced: false, ..e }), 200..3_000), even(&engine(3_000, e), 200..3_000));
            assert!(paced.1 < paced.0 * 23 / 20 && paced.0 < free.0 * 103 / 100, "{tick} {render} {card}: {free:?} -> {paced:?}");
        }
    }

    #[test]
    fn a_title_limited_by_its_tick_gets_no_wait() {
        let e = Engine { tick: 30_000, render: 12_000, card: 15_000, ..CARD };
        assert_eq!(over(&engine(500, e), 100..500), over(&engine(500, Engine { paced: false, ..e }), 100..500));
    }

    #[test]
    fn a_title_limited_by_its_render_thread_waits_without_a_look_at_the_card() {
        let e = Engine { render: 24_000, card: 15_000, ..CARD };
        let (with, without) = (over(&engine(1_000, e), 500..1_000), over(&engine(1_000, Engine { looked_at: false, ..e }), 500..1_000));
        assert!((with.0 - without.0).abs() < 200.0 && (with.1 - without.1).abs() < 1_000.0, "{with:?} {without:?}");
    }

    #[test]
    fn the_wait_is_right_two_seconds_after_the_start() {
        let frames = engine(1_000, CARD);
        let (soon, later) = (over(&frames, 60..90).1, over(&frames, 500..1_000).1);
        assert!(soon < later + 3_000.0, "{soon} against {later}");
    }

    /// The engine is a frame further ahead after one, and is not let stay there. (The wait of the tick after the one the render thread takes was once
    /// put down to that one: every forecast seemed a frame too late, so ticks were let go that much sooner, for good.)
    #[test]
    fn a_stall_leaves_no_frame_more_before_the_card() {
        for (render, card) in [(8_500, 27_000), (24_000, 15_000)] {
            let frames = engine(600, Engine { render, card, stall: Some((300, 140_000)), ..CARD });
            let (before, after) = (over(&frames, 200..300), over(&frames, 305..340));
            assert!(frames[300].1 > 150_000, "the stall itself");
            assert!(after.1 < before.1 + 1_000.0 && after.0 < before.0 * 1.03, "{before:?}, then {after:?}");
        }
    }

    #[test]
    fn frames_that_take_the_card_longer_or_less_long_are_followed() {
        for (card, more) in [(27_000, 6_000), (33_000, -6_000)] {
            let e = Engine { card, more: (300, more), ..CARD };
            let (frames, free) = (engine(600, e), engine(600, Engine { paced: false, ..e }));
            let (meanwhile, after) = (over(&frames, 300..350), over(&frames, 350..600));
            // (It changes within a second.)
            assert!(meanwhile.0 < over(&free, 300..350).0 * 1.06, "{more}: {meanwhile:?}");
            assert!(meanwhile.1 < over(&frames, 200..300).1.max(after.1) + 5_000.0, "{more}: {meanwhile:?}, then {after:?}");
            assert!(after.0 < over(&free, 350..600).0 * 1.02, "{more}: {after:?}");
        }
    }

    #[test]
    fn what_the_card_had_left_goes_to_the_frame_it_was_for() {
        let mut s = State::new();
        let start = Instant::now();
        s.at(start);
        let hand_over = |s: &mut State, began| {
            s.under.over = Some((Tick { began, ..Default::default() }, began));
            s.render_begins(0, true, start + Duration::from_micros(began as u64));
        };
        hand_over(&mut s, 1_000);
        let first = s.submitted().map(|f| f.number).unwrap();
        s.submitted().unwrap().open += 2;
        // The render thread begins the next frame before the first is presented.
        hand_over(&mut s, 31_000);
        s.card_had(first, 7_000, 0, 1);
        s.submitted().unwrap().presented = true;
        s.settle();
        assert!(s.card.known.is_empty());
        // The second's, after a stand; then the last of the first's.
        let second = s.submitted().map(|f| f.number).unwrap();
        s.card_had(second, -400, 9_000, 0);
        s.card_had(first, 5_000, 1_500, 1);
        let known = |s: &State| s.card.known.back().map(|k| (k.number, k.due, k.stood)).unwrap();
        assert_eq!(known(&s), (first, 7_500, 0));
        s.submitted().unwrap().presented = true;
        s.settle();
        assert_eq!(known(&s), (second, 30_600, 400));
        // Frames never presented do not pile up.
        for _ in 0..10 {
            hand_over(&mut s, 0);
        }
        assert_eq!(s.frames.len(), MOST_AHEAD);
    }

    #[test]
    fn a_frames_age_ends_with_the_last_the_card_ran_of_it() {
        let mut s = State::new();
        // The end of the second runs beside the start of the third.
        let ran = [(1, 1_000, 20_000), (1, 1_000, 41_000), (2, 30_000, 60_000), (3, 60_000, 65_000), (2, 30_000, 70_000), (3, 60_000, 95_000)];
        for (number, began, done) in ran {
            s.ran(number, began, done);
        }
        // (Nobody knows yet whether the second and the third are over.)
        assert_eq!((s.sums.aged, s.sums.age), (1, 40_000));
        s.ran(4, 90_000, 99_000);
        assert_eq!((s.sums.aged, s.sums.age), (2, 40_000 + 40_000));
        // One that comes when nobody waits for it any more counts for nothing.
        s.ran(2, 30_000, 99_000);
        s.ran(5, 95_000, 120_000);
        assert_eq!((s.sums.aged, s.sums.age), (3, 40_000 + 40_000 + 35_000));
    }

    #[test]
    fn a_tick_that_begins_before_the_render_thread_took_the_last_frame_is_the_one_after_it() {
        let (mut s, now) = (State::new(), Instant::now());
        s.at(now);
        for number in 1..=AVERAGED as u64 + 1 {
            s.card.know(Known { number, due: number as i64 * 1_000, stood: 0 }, None);
        }
        s.number = AVERAGED as u64 + 1;
        s.next(now);
        let next = s.under.forecasts[1].unwrap();
        s.under.over = Some(Default::default());
        s.next(now);
        assert_eq!(s.under.forecasts[1], Some(next + 1_000));
    }

    #[test]
    fn a_hand_over_counts_once_and_only_after_a_tick() {
        let mut s = State::new();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        // The loading screen: hand-overs without a tick.
        s.ready(at(1));
        s.met(at(2));
        s.render_begins(500, false, at(3));
        assert_eq!(s.sums.frames, 0);
        // A tick, its hand-over, and a second flip in it.
        s.tick(3_000, at(5));
        s.ready(at(10));
        s.met(at(14));
        s.met(at(15));
        s.render_begins(20, false, at(16));
        s.render_begins(20, false, at(17));
        assert_eq!((s.sums.frames, s.sums.update_stood, s.threads.known.len()), (1, 4_000, 1));
        // The render thread took it 6 ms after it was over, having stood for 20 us.
        let began = s.at(at(5));
        assert_eq!(s.threads.known[0].due, began + 6_000 - 20);
    }

    /// The render thread is let in before the heaps turn.
    #[test]
    fn a_tick_is_the_one_taken_whether_the_heaps_have_turned_or_not() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        for turned_first in [false, true] {
            let mut s = State::new();
            s.at(t);
            for n in 0..3 {
                let from = n * 30;
                s.tick(0, at(from));
                s.ready(at(from + 10));
                if turned_first {
                    s.met(at(from + 14));
                }
                s.render_begins(0, false, at(from + 14));
                if !turned_first {
                    s.met(at(from + 14));
                }
            }
            assert_eq!((s.sums.frames, s.sums.update_stood), (3, 12_000));
            assert_eq!(s.threads.known.iter().map(|k| (k.number, k.due)).collect::<Vec<_>>(), [(1, 4_000), (2, 34_000), (3, 64_000)]);
        }
    }

    #[test]
    fn what_threads_stood_for_the_card_at_once_counts_once() {
        let mut s = State::new();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        s.at(t);
        s.card_waited(at(1), at(4));
        s.card_waited(at(2), at(6));
        s.card_waited(at(3), at(5));
        s.card_waited(at(8), at(9));
        assert_eq!(s.blocked, 6_000);
    }

    #[test]
    fn ticks_are_let_go_sooner_by_what_keeps_the_card_busy() {
        // Frames of 20 ms, each due so much sooner or later than was forecast.
        let sooner = |off: [i64; FORECASTS]| {
            let mut card = Dues::new();
            for (n, off) in (1..).zip(off) {
                card.know(Known { number: n, due: n as i64 * 20_000, stood: 0 }, Some(n as i64 * 20_000 - off));
            }
            card.sooner().unwrap()
        };
        assert_eq!(sooner([700; FORECASTS]), 0);
        // Each as late: all but the standing allowed.
        assert_eq!(sooner([-5_000; FORECASTS]), 5_000 - STANDS_US);
        // Some are late by more than all may be together, then by less.
        let mut off = [0; FORECASTS];
        off[3..8].fill(-9_000);
        assert_eq!(sooner(off), 9_000 - STANDS_US * FORECASTS as i64 / 5);
        off[4..8].fill(0);
        assert_eq!(sooner(off), 0);
        // A stall is no more than half a frame.
        off[3] = -500_000;
        assert_eq!(sooner(off), 0);
    }

    #[test]
    fn who_paces() {
        assert_eq!(parse_by(""), By::Title);
        assert_eq!(parse_by(" Driver "), By::Driver);
        assert_eq!(parse_by("none"), By::None);
        assert_eq!(parse_by("what"), By::Title);
    }
}
