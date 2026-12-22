//! The wait before each of the title's game ticks, timed from the title's
//! own threads: Reflex's aim (read the input as late as the frame allows)
//! without the driver's guess at how late that is.
//!
//! The title runs a frame on two threads. The update thread's tick reads
//! the pads, updates the game, waits until the render thread has finished
//! the frame before, and lets it into this one. While the update thread is
//! the faster of the two, a tick that starts at once only stands at that
//! hand-over, with its input growing old. The driver's sleep
//! (`crate::reflex`) removes that standing, but it aims at the card: it
//! starts a tick for when the card has finished the frame before, where the
//! title gives the card its lists all through the render thread's frame.
//! The render thread then stood 9.4 ms of each 33 ms frame without work,
//! the card about 7, and Reflex on cost some 12% of the frames.
//!
//! Three places of the title's say how a hand-over went
//! (`larp_game::hooks::Hooks`):
//!
//! - `sync_render`: the update thread has done its tick and now needs the
//!   render thread. From there to the frame heaps' flip it waits for it.
//! - `await_update`: the render thread has finished its frame. In that
//!   function it waits for the update thread.
//!
//! One of the two waits is about nothing at each hand-over. The wait given
//! before the tick, plus what the update thread still stood, minus what the
//! render thread stood, is the wait that would have brought both there
//! together. [`Pace`] gives the next tick the shortest of the last
//! [`WINDOW`] of those, less a margin: the render thread does not go
//! without work for it, and the frame rate is the one without Reflex.
//!
//! Where the card is the slowest of the three, the render thread's frames
//! pile up before it instead: it runs each on time, and the card begins it
//! a frame later. The input is then younger if the render thread stands a
//! while too, for as long as the card still has something to run when the
//! next lists come. How long that is, the card's clock says (`crate::host`):
//! for each submission of a frame, when the card had run what was sent
//! before it. The least of these in a frame, with what the title stood for
//! the card before that submission, is how much later its tick could have
//! begun with the card none the wiser. That gives a time of the day, known
//! about two frames later, and the ticks after it have theirs a card's frame
//! apart ([`Card`]): the next one is let go at its own, sooner by as much as
//! keeps the card's standing within [`CARD_STANDS_US`], going by how far off
//! such forecasts were of late. The longer of the two waits is given.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Hand-overs the next wait goes by. A tick's own length changes from frame
/// to frame, and the shortest room decides.
const WINDOW: usize = 12;
/// What the wait leaves of the room, in microseconds.
const MARGIN_US: i64 = 1_500;
/// The most the wait for the render thread grows from one tick to the next:
/// one quiet frame after a scene of long ones is not taken at its word. The
/// wait for the card is not held to it: its time of the day goes by many
/// frames as it is, and after a stall each tick short of it leaves a whole
/// frame more before the card (0.3 to 0.8 s of 20 ms older input each).
const RISE_US: i64 = 1_000;
/// No longer wait than this, whatever the threads say (a loading stall).
const MOST_US: i64 = 50_000;
/// Frames the render thread has begun and the title has not presented: one
/// present is in flight while it begins the next. More are of a frame that
/// was never presented.
const MOST_AHEAD: usize = 3;
/// Frames the card's time for one is averaged over.
const AVERAGED: usize = 24;
/// Forecasts it goes by how far off they were: at most, and before it goes
/// by them.
const FORECASTS: usize = 96;
const FORECASTS_LEAST: usize = 24;
/// How long the card may stand in a frame, on average, for the input to be
/// younger: a little over one percent of a frame.
const CARD_STANDS_US: i64 = 400;

/// How one frame's hand-over went, in microseconds.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct HandOver {
    /// Given before the tick, by this module or the driver.
    waited: i64,
    /// The update thread stood for the render thread.
    update_stood: i64,
    /// The render thread stood for the update thread.
    render_stood: i64,
}

impl HandOver {
    /// The wait before the tick that would have brought both threads to the
    /// hand-over together; negative where the tick was late without one.
    const fn room(self) -> i64 {
        self.waited + self.update_stood - self.render_stood
    }
}

/// The last hand-overs, and the wait they give.
#[derive(Default)]
struct Pace {
    room: [i64; WINDOW],
    seen: usize,
    /// The wait last given.
    given: i64,
}

impl Pace {
    const fn new() -> Self {
        Self { room: [0; WINDOW], seen: 0, given: 0 }
    }

    fn note(&mut self, h: HandOver) {
        self.room[self.seen % WINDOW] = h.room();
        self.seen += 1;
    }

    /// The next tick's wait, `card` being the one the card has time for.
    /// None before a whole window: the title's first frames, and those after
    /// another pacer's, say nothing.
    fn next(&mut self, margin: i64, card: Option<i64>) -> i64 {
        self.given = if self.seen < WINDOW {
            0
        } else {
            let room = self.room.iter().copied().min().unwrap_or(0) - margin;
            let room = room.min(self.given + RISE_US);
            card.map_or(room, |card| card.max(room)).clamp(0, MOST_US)
        };
        self.given
    }
}

/// When a frame's tick could have begun with the card none the wiser.
#[derive(Clone, Copy)]
struct Known {
    number: u64,
    /// In microseconds of [`State::at`].
    due: i64,
    /// The card's graphics queue stood empty in the frame.
    stood: i64,
}

/// What the card's clock said of the last frames, and the forecasts from it.
#[derive(Default)]
struct Card {
    /// The last [`AVERAGED`] frames and the one before, oldest first.
    known: VecDeque<Known>,
    /// By how much the last [`FORECASTS`] were too soon (negative: too
    /// late), oldest first.
    off: VecDeque<i64>,
}

impl Card {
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

    /// When the tick of frame `number` is due.
    fn forecast(&self, number: u64) -> Option<i64> {
        let (first, last) = (self.known.front()?, self.known.back()?);
        if self.known.len() <= AVERAGED {
            return None;
        }
        // The card's own time for a frame: from one to the next without what
        // it stood.
        let stood: i64 = self.known.iter().skip(1).map(|k| k.stood).sum();
        let frames = last.number.checked_sub(first.number).filter(|&n| n != 0)?;
        let ahead = number.checked_sub(last.number)?;
        let each = (last.due - first.due - stood) / frames as i64;
        // Half of what a frame was off its place is its threads' alone (a long
        // tick) and gone with the next, half the card's and stays.
        let mut before = first.number;
        let place = self.known.iter().skip(1).fold(first.due, |place, k| {
            let place = place + each * (k.number - std::mem::replace(&mut before, k.number)) as i64 + k.stood;
            place + (k.due - place) / 2
        });
        Some(place + each * ahead as i64)
    }

    /// How long before their forecasts ticks are let go, once enough of them
    /// are known: the least with which the card would have stood no longer
    /// than [`CARD_STANDS_US`] a frame.
    fn sooner(&self) -> Option<i64> {
        if self.off.len() < FORECASTS_LEAST {
            return None;
        }
        // By how much each was too late, the worst first.
        let mut late: Vec<_> = self.off.iter().map(|off| (-off).max(0)).collect();
        late.sort_unstable_by(|a, b| b.cmp(a));
        let mut over = -card_stands() * late.len() as i64;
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
}

/// `LARP_REFLEX_STANDS_US`: [`CARD_STANDS_US`], to measure with.
fn card_stands() -> i64 {
    static US: OnceLock<i64> = OnceLock::new();
    *US.get_or_init(|| {
        std::env::var("LARP_REFLEX_STANDS_US")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|us| (0..=20_000).contains(us))
            .unwrap_or(CARD_STANDS_US)
    })
}

/// What the log's line sums, since the last one.
#[derive(Default)]
struct Sums {
    frames: u32,
    waited: i64,
    update_stood: i64,
    render_stood: i64,
    /// The render thread stood for the card (the title's fence wait).
    card_awaited: i64,
    /// The card's graphics queue stood empty.
    card_stood: i64,
    /// Frames the card was looked at for, and what it had left in them.
    looked: u32,
    card_left: i64,
    /// Frames for which the render thread stood over a millisecond.
    starved: u32,
    /// Every hand-over, and every frame the card was looked at for: its
    /// number, when its tick began, what the update thread stood, `left`,
    /// `room`, what the card stood, the forecast and when the render thread
    /// began it. And every submission the card has run: its frame, when it
    /// came and when the card had run it. For [`trace`].
    each: Vec<HandOver>,
    known: Vec<[i64; 8]>,
    sent: Vec<[i64; 3]>,
    /// Every submission of the title's that [`crate::submitahead`] ran: its
    /// lists, when it was given, when it was begun, when its lists were
    /// translated (0: they were already) and when it was through; then its
    /// queue's kind, whether that held anything as it was begun, and the first
    /// list cut at a memory wait.
    batches: Vec<[i64; 8]>,
    /// The title's threads at their lists: which thread, when it reset the
    /// first list of a run with no pause ([`trace_recorded`]), when it closed
    /// the last, and how many it closed.
    recorded: Vec<[i64; 4]>,
}

/// The hand-over under way.
#[derive(Default)]
struct Under {
    /// The wait before the tick being run, `None` between ticks.
    waited: Option<i64>,
    /// When it began, and when it was forecast to be due ([`Card`]).
    began: i64,
    forecast: Option<i64>,
    /// When the update thread came to the hand-over.
    ready: Option<Instant>,
    /// The update thread's half, until the render thread's is known.
    half: Option<(i64, i64)>,
}

/// A frame from its hand-over until the card has begun all of it.
struct Frame {
    number: u64,
    /// When its tick began, and when it was forecast to be due.
    began: i64,
    forecast: Option<i64>,
    /// The update thread stood for the render thread at its hand-over.
    update_stood: i64,
    /// When the render thread began it.
    rendered: i64,
    /// [`State::blocked`] at the hand-over.
    blocked: i64,
    /// The least the card still had to run as one of its submissions came;
    /// negative: it had stood so long before one.
    left: Option<i64>,
    /// The least by which one of them could have come later: that, and what
    /// the title had stood for the card in the frame before it.
    room: i64,
    /// The card's graphics queue stood empty in it.
    stood: i64,
    /// Submissions of it that came while the card had others to run, whose
    /// end is not seen yet.
    open: u32,
    /// The title has presented it: no more submissions of it come.
    presented: bool,
}

struct State {
    pace: Pace,
    card: Card,
    under: Under,
    /// What [`State::at`] counts from.
    epoch: Option<Instant>,
    /// Oldest first.
    frames: VecDeque<Frame>,
    /// The number last given to a frame.
    number: u64,
    /// How long the title's frames stood for the card so far, on whichever
    /// threads, and until when that is counted.
    blocked: i64,
    blocked_until: i64,
    /// Submissions the card has not run yet, for [`trace`]: the frame, and
    /// when it came.
    line: VecDeque<(u64, i64)>,
    /// When the lists of the batch being submitted were translated, and the
    /// last three of [`Sums::batches`].
    translated: (i64, [i64; 3]),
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
            pace: Pace::new(),
            card: Card::new(),
            under: Under { waited: None, began: 0, forecast: None, ready: None, half: None },
            epoch: None,
            frames: VecDeque::new(),
            number: 0,
            blocked: 0,
            blocked_until: 0,
            line: VecDeque::new(),
            translated: (0, [-1; 3]),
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
                each: Vec::new(),
                known: Vec::new(),
                sent: Vec::new(),
                batches: Vec::new(),
                recorded: Vec::new(),
            },
        }
    }

    /// `now` in microseconds.
    fn at(&mut self, now: Instant) -> i64 {
        now.saturating_duration_since(*self.epoch.get_or_insert(now)).as_micros() as i64
    }

    /// The wait before the tick about to begin.
    fn next(&mut self, margin: i64, now: Instant) -> i64 {
        let now = self.at(now);
        // It is the next frame's, if it has one.
        self.under.forecast = self.card.forecast(self.number + 1);
        let card = self.under.forecast.zip(self.card.sooner()).map(|(due, sooner)| due - sooner - now);
        self.pace.next(margin, card)
    }

    /// A tick begins at `now`, after `waited`.
    fn tick(&mut self, waited: i64, now: Instant) {
        self.under.began = self.at(now);
        self.under.waited = Some(waited);
        self.under.ready = None;
    }

    /// The update thread needs the render thread now.
    fn ready(&mut self, now: Instant) {
        if self.under.waited.is_some() {
            self.under.ready = Some(now);
        }
    }

    /// The update thread has the render thread (the heaps' flip).
    fn met(&mut self, now: Instant) {
        if let (Some(waited), Some(ready)) = (self.under.waited.take(), self.under.ready.take()) {
            self.under.half = Some((waited, us(now.saturating_duration_since(ready))));
        }
    }

    /// The render thread has stood for `stood` and begins the frame, whose
    /// submissions are looked at with `card`.
    fn render_begins(&mut self, stood: i64, card: bool) {
        let Some((waited, update_stood)) = self.under.half.take() else { return };
        let over = HandOver { waited, update_stood, render_stood: stood };
        self.pace.note(over);
        self.sums.frames += 1;
        self.sums.waited += waited;
        self.sums.update_stood += update_stood;
        self.sums.render_stood += stood;
        self.sums.starved += u32::from(stood > 1_000);
        if trace() {
            self.sums.each.push(over);
        }
        self.number += 1;
        if !card {
            self.frames.clear();
            self.card = Card::new();
            return;
        }
        self.frames.push_back(Frame {
            number: self.number,
            began: self.under.began,
            forecast: self.under.forecast,
            update_stood,
            rendered: 0,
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

    /// One of the title's threads, or the layer's submitting for it, stood
    /// for the card.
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
            f.room = f.room.min(if left < 0 { left } else { left + blocked });
            f.stood += (-left).max(0);
            f.open -= open;
            self.settle();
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
                    let (number, forecast) = (f.number as i64, f.forecast.unwrap_or(0));
                    self.sums.known.push([number, f.began, f.update_stood, left, f.room, f.stood, forecast, f.rendered]);
                }
                let due = f.began + f.update_stood + f.room;
                self.card.know(Known { number: f.number, due, stood: f.stood }, f.forecast);
            }
        }
    }
}

/// Whether the title's hooks this goes by are placed: without all of them
/// the driver paces ([`by_title`]).
static PLACED: AtomicU8 = AtomicU8::new(0);
const SYNC: u8 = 1;
const AWAIT: u8 = 2;

/// `sync_render` is hooked.
pub fn sync_placed() {
    PLACED.fetch_or(SYNC, Relaxed);
}

/// `await_update` is hooked.
pub fn await_placed() {
    PLACED.fetch_or(AWAIT, Relaxed);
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
            tracing::warn!(value, "Invalid LARP_REFLEX_PACE (title, driver, none), using title");
            By::Title
        }
    }
}

/// `LARP_REFLEX_PACE`: `title` (unset), `driver` as before it, `none`.
fn by() -> By {
    static BY: OnceLock<By> = OnceLock::new();
    *BY.get_or_init(|| parse_by(&std::env::var("LARP_REFLEX_PACE").unwrap_or_default()))
}

/// `LARP_REFLEX_MARGIN_US`: what the wait leaves of the room.
fn margin() -> i64 {
    static MARGIN: OnceLock<i64> = OnceLock::new();
    *MARGIN.get_or_init(|| {
        std::env::var("LARP_REFLEX_MARGIN_US")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|us| (0..=20_000).contains(us))
            .unwrap_or(MARGIN_US)
    })
}

/// `LARP_REFLEX_LEAD=0`: the wait goes by the title's threads alone.
fn leads() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_REFLEX_LEAD").is_ok_and(|v| matches!(v.trim(), "0" | "off")))
}

/// Whether the wait goes by the card's standing too.
fn follows_card() -> bool {
    by() == By::Title && leads() && by_title() && crate::reflex::wanted()
}

/// Whether the card's clock (`crate::host`) is needed here.
pub(crate) fn wants_clock() -> bool {
    follows_card() || trace()
}

/// The graphics queue got something to run after standing empty for `stood`.
pub(crate) fn card_stood(stood: Duration) {
    let mut s = state();
    s.sums.card_stood += us(stood);
    if let Some(number) = s.submitted().map(|f| f.number) {
        s.card_had(number, -us(stood), 0, 0);
    }
}

/// A submission behind others the card has to run: the frame it is for, and
/// how long that had stood for the card.
#[derive(Clone, Copy)]
pub(crate) struct Queued {
    frame: u64,
    blocked: i64,
}

/// The graphics queue got something to run behind what it has: to be given
/// to [`card_had`] when the card has run the rest.
pub(crate) fn card_queued() -> Option<Queued> {
    let mut s = state();
    let blocked = s.blocked;
    let f = s.submitted()?;
    f.open += 1;
    Some(Queued { frame: f.number, blocked: blocked - f.blocked })
}

/// The card has run all that was before `queued`, `left` after that came.
pub(crate) fn card_had(queued: Queued, left: Duration) {
    state().card_had(queued.frame, us(left), queued.blocked, 1);
}

/// The graphics queue got something to run, for [`trace`].
pub(crate) fn trace_sent() {
    if trace() {
        let mut s = state();
        let at = s.at(Instant::now());
        let frame = s.submitted().map_or(0, |f| f.number);
        s.line.push_back((frame, at));
    }
}

/// The card has run the oldest of them, for [`trace`].
pub(crate) fn trace_ran() {
    if trace() {
        let mut s = state();
        let at = s.at(Instant::now());
        if let Some((frame, sent)) = s.line.pop_front()
            && s.sums.sent.len() < 1_500
        {
            s.sums.sent.push([frame as i64, sent, at]);
        }
    }
}

/// The lists of the submission being run on the submit thread are translated,
/// for [`trace`]. `of`: the last three of [`Sums::batches`].
pub(crate) fn trace_translated(of: impl FnOnce() -> [i64; 3]) {
    if trace() {
        let of = of();
        let mut s = state();
        s.translated = (s.at(Instant::now()), of);
    }
}

/// The submit thread is through with a submission of `lists` lists `given`
/// to it then and begun at `began`, for [`trace`].
pub(crate) fn trace_batch(lists: usize, given: Instant, began: Instant) {
    if trace() {
        let mut s = state();
        let (translated, [kind, held, cut]) = std::mem::replace(&mut s.translated, (0, [-1; 3]));
        let batch = [lists as i64, s.at(given), s.at(began), translated, s.at(Instant::now()), kind, held, cut];
        if s.sums.batches.len() < 1_500 {
            s.sums.batches.push(batch);
        }
    }
}

/// The title resets (`begins`) or closes a list on the calling thread, for
/// [`trace`]: which of its threads the submissions waited for.
pub(crate) fn trace_recorded(begins: bool) {
    thread_local! {
        static BEGAN: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    /// A thread that does without a list for longer than this began anew.
    const PAUSE: i64 = 300;
    if !trace() {
        return;
    }
    let now = Instant::now();
    if begins {
        BEGAN.set(BEGAN.get().or(Some(now)));
        return;
    }
    let began = BEGAN.take().unwrap_or(now);
    // SAFETY: no preconditions.
    let thread = i64::from(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() });
    let mut s = state();
    let (began, now) = (s.at(began), s.at(now));
    let runs = &mut s.sums.recorded;
    let room = runs.len() < 6_000;
    match runs.iter_mut().rev().take(32).find(|run| run[0] == thread) {
        Some(run) if began - run[2] <= PAUSE => {
            run[2] = now;
            run[3] += 1;
        }
        _ if room => runs.push([thread, began, now, 1]),
        _ => {}
    }
}

/// The calling thread has stood for the card since `from`, with a frame of
/// the title's waiting behind it.
pub(crate) fn card_waited(from: Instant) {
    state().card_waited(from, Instant::now());
}

/// The title has presented a frame.
pub(crate) fn presented() {
    let mut s = state();
    if let Some(f) = s.submitted() {
        f.presented = true;
        s.settle();
    }
}

/// `LARP_REFLEX_TRACE=1`: every hand-over in the log's line.
pub(crate) fn trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_REFLEX_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// Whether the wait before a tick is this module's and not the driver's.
pub(crate) fn by_title() -> bool {
    PLACED.load(Relaxed) == SYNC | AWAIT && by() != By::Driver
}

/// The wait before the tick about to run, on the update thread. Returns
/// after it.
pub(crate) fn wait() {
    static SPIN_US: AtomicU64 = AtomicU64::new(500);
    let before = Instant::now();
    let give = if by() == By::Title { state().next(margin(), before) } else { 0 };
    if give > 0 {
        let _zone = larp_tracy::zone!("Reflex: the wait before the game tick, by the title's threads");
        let until = before + Duration::from_micros(give as u64);
        crate::frame::wait_until(until, Some(&SPIN_US), Instant::now, std::thread::sleep);
    }
    let waited = us(before.elapsed());
    crate::host::note_hitch_us(crate::host::HITCH_REFLEX, waited as u64);
    state().tick(waited, Instant::now());
}

/// The tick about to run was paced by the driver, which slept `waited`
/// microseconds: its hand-over counts as one after a wait of this module's.
pub(crate) fn driver_waited(waited: u64) {
    if PLACED.load(Relaxed) == SYNC | AWAIT {
        state().tick(waited.min(1_000_000) as i64, Instant::now());
    }
}

/// `sync_render` begins, on the update thread.
pub fn sync_begins() {
    state().ready(Instant::now());
}

/// The frame heaps flip: the update thread has waited for the render thread.
pub(crate) fn met() {
    if PLACED.load(Relaxed) & SYNC != 0 {
        state().met(Instant::now());
    }
}

thread_local! {
    /// This is the title's render thread.
    static RENDERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The title's fence wait stands for the card from the call to the end of
/// what this returns; counted on the render thread alone.
pub fn card_awaited() -> impl Drop {
    struct Stood(Option<Instant>);
    impl Drop for Stood {
        fn drop(&mut self) {
            if let Some(before) = self.0 {
                let now = Instant::now();
                let mut s = state();
                s.sums.card_awaited += us(now.saturating_duration_since(before));
                s.card_waited(before, now);
            }
        }
    }
    Stood(RENDERS.get().then(Instant::now))
}

/// Runs the title's `await_update` on the render thread, timed.
pub fn awaiting<R>(wait: impl FnOnce() -> R) -> R {
    RENDERS.set(true);
    let before = Instant::now();
    let r = wait();
    let stood = us(before.elapsed());
    let card = follows_card();
    let mut s = state();
    s.render_begins(stood, card);
    if trace() {
        let now = s.at(Instant::now());
        if let Some(f) = s.frames.back_mut() {
            f.rendered = now;
        }
    }
    drop(s);
    r
}

/// The log's line since the last one.
pub(crate) fn line() {
    let sums = std::mem::take(&mut state().sums);
    if sums.frames == 0 {
        return;
    }
    let ms = |us: i64| us as f64 / 1e3 / f64::from(sums.frames);
    tracing::info!(
        by = ?if by_title() { by() } else { By::Driver },
        margin_us = margin(),
        "game ticks since the last line: {} hand-overs; {:.2} ms waited before a tick; then the update thread stood {:.2} ms for \
         the render thread, and the render thread {:.2} ms for the update thread (over 1 ms in {}) and {:.2} ms for the card; \
         the card's graphics queue stood empty {:.2} ms and had {:.2} ms left to run at a frame's tightest submission ({} frames)",
        sums.frames,
        ms(sums.waited),
        ms(sums.update_stood),
        ms(sums.render_stood),
        sums.starved,
        ms(sums.card_awaited),
        ms(sums.card_stood),
        sums.card_left as f64 / 1e3 / f64::from(sums.looked.max(1)),
        sums.looked,
    );
    if trace() {
        let each: Vec<_> = sums.each.iter().map(|h| [h.waited, h.update_stood, h.render_stood]).collect();
        tracing::info!("hand-overs, us waited, update stood, render stood: {each:?}");
        tracing::info!("frames, us: number, tick, update stood, left, room, card stood, forecast, render began: {:?}", sums.known);
        tracing::info!("submissions, us: frame, sent, run by the card: {:?}", sums.sent);
        tracing::info!("batches, us: lists, given, begun, translated, through, queue kind, held, cut: {:?}", sums.batches);
        tracing::info!("recorded, us: thread, from, to, lists: {:?}", sums.recorded);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `ticks` frames of a title whose tick takes `tick(i)` and whose
    /// render thread takes `render(i)`, in microseconds, each frame's render
    /// after its tick. Returns the frame time and the age of the input at
    /// the hand-over, averaged over the second half.
    fn run(ticks: usize, paced: bool, tick: impl Fn(usize) -> i64, render: impl Fn(usize) -> i64) -> (f64, f64) {
        let mut pace = Pace::new();
        let (mut update, mut done) = (0i64, 0i64);
        let (mut met_half, mut age) = (0, 0);
        for i in 0..ticks {
            let waited = if paced { pace.next(MARGIN_US, None) } else { 0 };
            let began = update + waited;
            let ready = began + tick(i);
            let met = ready.max(done);
            pace.note(HandOver { waited, update_stood: met - ready, render_stood: met - done });
            if i == ticks / 2 {
                met_half = met;
            }
            if i > ticks / 2 {
                age += met - began;
            }
            done = met + render(i);
            update = met;
            if i + 1 == ticks {
                let n = (ticks - ticks / 2 - 1) as f64;
                return ((met - met_half) as f64 / n, age as f64 / n);
            }
        }
        unreachable!()
    }

    /// Noise of up to `most`, the same in every run.
    fn noise(i: usize, most: i64) -> i64 {
        (i as i64).wrapping_mul(2_654_435_761).rem_euclid(1 << 32) * most >> 32
    }

    #[test]
    fn a_steady_title_keeps_its_rate_and_loses_the_standing() {
        let (free, old) = run(400, false, |_| 14_000, |_| 28_000);
        let (paced, new) = run(400, true, |_| 14_000, |_| 28_000);
        assert_eq!((free, paced), (28_000.0, 28_000.0));
        assert_eq!(old, 28_000.0);
        assert_eq!(new, (14_000 + MARGIN_US) as f64);
    }

    #[test]
    fn an_uneven_title_loses_under_one_percent_of_its_rate() {
        let tick = |i| 12_000 + noise(i, 4_000);
        let render = |i| 26_000 + noise(i * 7 + 3, 5_000);
        let (free, old) = run(4_000, false, tick, render);
        let (paced, new) = run(4_000, true, tick, render);
        assert!(paced < free * 1.01, "{free} -> {paced}");
        assert!(new < old - 6_000.0, "{old} -> {new}");
    }

    /// Runs `ticks` frames of a title whose tick, render thread and card take
    /// about so many microseconds a frame. The render thread gives the card
    /// a fifth of the frame when it begins and the rest as it goes, and does
    /// not end a frame before the card has ended the one before. Returns the
    /// frame time and the age of the input when the card has ended the
    /// frame, averaged over the frames from the `from`th on.
    fn run_with_card(ticks: usize, from: usize, card_looked_at: bool, tick: i64, render: i64, card: i64) -> (f64, f64) {
        let frames = frames_with_card(ticks, card_looked_at, tick, render, card, None);
        let n = (ticks - from - 1) as f64;
        let age: i64 = frames[from + 1..].iter().map(|f| f.1).sum();
        ((frames[ticks - 1].0 - frames[from].0) as f64 / n, age as f64 / n)
    }

    /// The same frames one by one: when the card has ended each, and the age
    /// of its input then. The render thread stands still for 60 ms in the
    /// frame `stall`.
    fn frames_with_card(
        ticks: usize,
        card_looked_at: bool,
        tick: i64,
        render: i64,
        card: i64,
        stall: Option<usize>,
    ) -> Vec<(i64, i64)> {
        let mut s = State::new();
        let start = Instant::now();
        s.at(start);
        let at = |us: i64| start + Duration::from_micros(us as u64);
        let (mut update, mut rendered, mut card_done) = (0i64, 0i64, 0i64);
        let mut frames = Vec::new();
        // What the card had left at the submissions, by when it is known.
        let mut under_way = VecDeque::<(i64, u64, [i64; 4])>::new();
        for i in 0..ticks {
            while under_way.front().is_some_and(|&(known, ..)| known <= update) {
                let (_, number, lefts) = under_way.pop_front().unwrap();
                for left in lefts {
                    s.card_had(number, left, 0, 0);
                }
                s.submitted().unwrap().presented = true;
                s.settle();
            }
            let waited = s.next(MARGIN_US, at(update));
            let began = update + waited;
            s.tick(waited, at(began));
            let ready = began + tick + noise(i, tick / 10);
            let met = ready.max(rendered);
            s.under.half = Some((waited, met - ready));
            s.render_begins(met - rendered, card_looked_at);
            let long = render + noise(i * 7 + 3, render / 10) + if stall == Some(i) { 60_000 } else { 0 };
            let work = card + noise(i * 5 + 1, card / 20);
            let before = card_done;
            let mut begun = met + long;
            let lefts = [(long / 20, 20), (long / 2, 25), (long * 4 / 5, 25), (long, 30)].map(|(at, share)| {
                let left = card_done - (met + at);
                begun = begun.max(card_done);
                card_done = card_done.max(met + at) + work * share / 100;
                left
            });
            rendered = (met + long).max(before);
            update = met;
            if card_looked_at {
                under_way.push_back((begun, s.number, lefts));
            }
            frames.push((card_done, card_done - began));
        }
        frames
    }

    #[test]
    fn a_title_limited_by_the_card_reads_its_input_later_at_the_same_rate() {
        for card in [19_000, 27_000, 45_000] {
            let (free, old) = run_with_card(4_000, 2_000, false, 11_000, 18_000, card);
            let (paced, new) = run_with_card(4_000, 2_000, true, 11_000, 18_000, card);
            assert!(paced < free * 1.02, "{free} -> {paced}");
            assert!(new < old - 10_000.0, "{old} -> {new}");
        }
    }

    #[test]
    fn a_title_limited_by_its_render_thread_waits_the_same_with_the_card_looked_at() {
        let without = run_with_card(2_000, 1_000, false, 11_000, 30_000, 20_000);
        assert_eq!(run_with_card(2_000, 1_000, true, 11_000, 30_000, 20_000), without);
    }

    #[test]
    fn the_wait_is_right_two_seconds_after_the_start() {
        let (_, long_run) = run_with_card(4_000, 2_000, true, 11_000, 18_000, 27_000);
        let (_, soon) = run_with_card(120, 70, true, 11_000, 18_000, 27_000);
        assert!(soon < long_run + 3_000.0, "{soon} against {long_run}");
    }

    #[test]
    fn a_stall_leaves_no_frame_more_before_the_card() {
        let frames = frames_with_card(400, true, 11_000, 18_000, 27_000, Some(300));
        let age = |from: usize| frames[from..from + 10].iter().map(|f| f.1).sum::<i64>() / 10;
        assert!(frames[300].1 > age(290) + 40_000, "the stall itself");
        assert!(age(305) < age(290) + 3_000, "{} before, {} after", age(290), age(305));
    }

    #[test]
    fn what_the_card_had_left_goes_to_the_frame_it_was_for() {
        let mut s = State::new();
        let hand_over = |s: &mut State, began| {
            (s.under.half, s.under.began) = (Some((0, 0)), began);
            s.render_begins(0, true);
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
    fn a_title_limited_by_its_tick_gets_no_wait() {
        let mut pace = Pace::new();
        for _ in 0..100 {
            let waited = pace.next(MARGIN_US, None);
            assert_eq!(waited, 0);
            pace.note(HandOver { waited, render_stood: 4_000, update_stood: 0 });
        }
    }

    #[test]
    fn the_wait_goes_at_once_when_the_room_does_and_comes_back_slowly() {
        let mut pace = Pace::new();
        let steady = |pace: &mut Pace, room: i64| {
            let waited = pace.next(MARGIN_US, None);
            let (update_stood, render_stood) = ((room - waited).max(0), (waited - room).max(0));
            pace.note(HandOver { waited, update_stood, render_stood });
            waited
        };
        for _ in 0..60 {
            steady(&mut pace, 14_000);
        }
        assert_eq!(steady(&mut pace, 3_000), 12_500);
        // The frame after the late one already waits by what it had.
        assert_eq!(steady(&mut pace, 3_000), 1_500);
        for _ in 0..WINDOW {
            assert_eq!(steady(&mut pace, 14_000), 1_500);
        }
        assert_eq!(steady(&mut pace, 14_000), 1_500 + RISE_US);
    }

    #[test]
    fn a_hand_over_counts_once_and_only_after_a_tick() {
        let mut s = State::new();
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        // The loading screen: hand-overs without a tick.
        s.ready(at(1));
        s.met(at(2));
        s.render_begins(500, false);
        assert_eq!(s.sums.frames, 0);
        // A tick, its hand-over, and a second flip in it.
        s.tick(3_000, at(5));
        s.ready(at(10));
        s.met(at(14));
        s.met(at(15));
        s.render_begins(20, false);
        s.render_begins(20, false);
        assert_eq!((s.sums.frames, s.sums.update_stood, s.pace.seen), (1, 4_000, 1));
        assert_eq!(s.pace.room[0], 3_000 + 4_000 - 20);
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
        let sooner = |off: [i64; FORECASTS]| {
            let mut card = Card::new();
            for off in off {
                card.know(Known { number: 1, due: off, stood: 0 }, Some(0));
            }
            card.sooner().unwrap()
        };
        assert_eq!(sooner([700; FORECASTS]), 0);
        // Each as late: all but the standing allowed.
        assert_eq!(sooner([-5_000; FORECASTS]), 5_000 - CARD_STANDS_US);
        // One is late by more than all may be together, then by less.
        let mut off = [0; FORECASTS];
        off[3] = -CARD_STANDS_US * FORECASTS as i64 - 1_000;
        assert_eq!(sooner(off), 1_000);
        off[3] = -2_000;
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
