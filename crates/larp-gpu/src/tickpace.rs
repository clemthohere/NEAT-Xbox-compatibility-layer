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
//! next lists come. [`Pace::card`] finds that while, the lead, by how long
//! the card's graphics queue stood empty in each frame (the card's clock,
//! `crate::host`): a little longer after each frame it did not, shorter
//! after one it did.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Hand-overs the next wait goes by. A tick's own length changes from frame
/// to frame, and the shortest room decides.
const WINDOW: usize = 12;
/// What the wait leaves of the room, in microseconds.
const MARGIN_US: i64 = 1_500;
/// The most the wait grows from one tick to the next: one quiet frame after
/// a scene of long ones is not taken at its word.
const RISE_US: i64 = 1_000;
/// No longer wait than this, whatever the threads say (a loading stall).
const MOST_US: i64 = 50_000;
/// How long the card's graphics queue may stand empty in a frame before the
/// lead is taken back: about one percent of a frame.
const CARD_STANDS_US: i64 = 300;
/// What the lead grows by after a frame in which the card did not stand.
const LEAD_RISE_US: i64 = 60;
/// The share of the card's standing the lead loses after a frame, and the
/// most it loses at once. What a tick changes is seen two frames later, so
/// the whole of it would swing.
const LEAD_FALL: i64 = 3;
const LEAD_FALL_US: i64 = 1_500;

/// How one frame's hand-over went, in microseconds.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct HandOver {
    /// Given before the tick, by this module or the driver.
    waited: i64,
    /// The update thread stood for the render thread.
    update_stood: i64,
    /// The render thread stood for the update thread.
    render_stood: i64,
    /// The render thread stood for the card in the frame it has just
    /// finished (the title's fence wait).
    card_awaited: i64,
    /// The card's graphics queue stood empty since the hand-over before.
    card_stood: i64,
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
    /// How much longer than the threads' room the wait is, for the card.
    lead: i64,
}

impl Pace {
    const fn new() -> Self {
        Self { room: [0; WINDOW], seen: 0, given: 0, lead: 0 }
    }

    /// The card's graphics queue stood empty for `stood` in the last frame.
    fn card(&mut self, stood: i64) {
        let over = stood - CARD_STANDS_US;
        let change = if over <= 0 { LEAD_RISE_US } else { -(over / LEAD_FALL).min(LEAD_FALL_US) };
        self.lead = (self.lead + change).clamp(0, MOST_US);
    }

    fn note(&mut self, h: HandOver) {
        self.room[self.seen % WINDOW] = h.room();
        self.seen += 1;
    }

    /// The next tick's wait. None before a whole window: the title's first
    /// frames, and those after another pacer's, say nothing.
    fn next(&mut self, margin: i64) -> i64 {
        self.given = if self.seen < WINDOW {
            0
        } else {
            let room = self.room.iter().copied().min().unwrap_or(0);
            (room + self.lead - margin).min(self.given + RISE_US).clamp(0, MOST_US)
        };
        self.given
    }
}

/// What the log's line sums, since the last one.
#[derive(Default)]
struct Sums {
    frames: u32,
    waited: i64,
    update_stood: i64,
    render_stood: i64,
    card_awaited: i64,
    card_stood: i64,
    lead: i64,
    /// Frames for which the render thread stood over a millisecond.
    starved: u32,
    /// Every hand-over, for [`trace`].
    each: Vec<HandOver>,
}

/// The hand-over under way.
#[derive(Default)]
struct Under {
    /// The wait before the tick being run, `None` between ticks.
    waited: Option<i64>,
    /// When the update thread came to the hand-over.
    ready: Option<Instant>,
    /// The update thread's half, until the render thread's is known.
    half: Option<(i64, i64)>,
    /// The render thread stood for the card since the last hand-over.
    card: i64,
}

struct State {
    pace: Pace,
    under: Under,
    sums: Sums,
}

static STATE: Mutex<State> = Mutex::new(State {
    pace: Pace::new(),
    under: Under { waited: None, ready: None, half: None, card: 0 },
    sums: Sums {
        frames: 0,
        waited: 0,
        update_stood: 0,
        render_stood: 0,
        card_awaited: 0,
        card_stood: 0,
        lead: 0,
        starved: 0,
        each: Vec::new(),
    },
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn us(d: Duration) -> i64 {
    d.as_micros().min(1_000_000) as i64
}

impl State {
    /// A tick begins, after `waited`.
    fn tick(&mut self, waited: i64) {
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

    /// The render thread has stood for `stood` and begins the frame.
    fn render_begins(&mut self, stood: i64) {
        let card_awaited = std::mem::take(&mut self.under.card);
        let Some((waited, update_stood)) = self.under.half.take() else { return };
        let card_stood = CARD_STOOD_US.swap(0, Relaxed) as i64;
        let h = HandOver { waited, update_stood, render_stood: stood, card_awaited, card_stood };
        self.pace.note(h);
        if follows_card() {
            self.pace.card(card_stood);
        }
        self.sums.frames += 1;
        self.sums.waited += waited;
        self.sums.update_stood += update_stood;
        self.sums.render_stood += stood;
        self.sums.card_awaited += card_awaited;
        self.sums.card_stood += card_stood;
        self.sums.lead += self.pace.lead;
        self.sums.starved += u32::from(stood > 1_000);
        if trace() {
            self.sums.each.push(h);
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

/// How long the card's graphics queue has stood empty since the last
/// hand-over, in microseconds.
static CARD_STOOD_US: AtomicU64 = AtomicU64::new(0);

/// The graphics queue got something to run after standing empty for `stood`.
pub(crate) fn card_stood(stood: Duration) {
    CARD_STOOD_US.fetch_add(us(stood) as u64, Relaxed);
}

/// `LARP_REFLEX_TRACE=1`: every hand-over in the log's line.
pub(crate) fn trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_REFLEX_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// `LARP_REFLEX_PACE_MODE=on`: the driver keeps its low latency mode beside
/// the title's timing.
pub(crate) fn keeps_mode() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_REFLEX_PACE_MODE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("on")))
}

/// Whether the wait before a tick is this module's and not the driver's.
pub(crate) fn by_title() -> bool {
    PLACED.load(Relaxed) == SYNC | AWAIT && by() != By::Driver
}

/// The wait before the tick about to run, on the update thread. Returns
/// after it.
pub(crate) fn wait() {
    static SPIN_US: AtomicU64 = AtomicU64::new(500);
    let give = if by() == By::Title { state().pace.next(margin()) } else { 0 };
    let before = Instant::now();
    if give > 0 {
        let _zone = larp_tracy::zone!("Reflex: the wait before the game tick, by the title's threads");
        let until = before + Duration::from_micros(give as u64);
        crate::frame::wait_until(until, Some(&SPIN_US), Instant::now, std::thread::sleep);
    }
    let waited = us(before.elapsed());
    crate::host::note_hitch_us(crate::host::HITCH_REFLEX, waited as u64);
    state().tick(waited);
}

/// The tick about to run was paced by the driver, which slept `waited`
/// microseconds: its hand-over counts as one after a wait of this module's.
pub(crate) fn driver_waited(waited: u64) {
    if PLACED.load(Relaxed) == SYNC | AWAIT {
        state().tick(waited.min(1_000_000) as i64);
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
                state().under.card += us(before.elapsed());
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
    state().render_begins(stood);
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
         the card's graphics queue stood empty {:.2} ms, the lead {:.2} ms",
        sums.frames,
        ms(sums.waited),
        ms(sums.update_stood),
        ms(sums.render_stood),
        sums.starved,
        ms(sums.card_awaited),
        ms(sums.card_stood),
        ms(sums.lead),
    );
    if trace() {
        let each: Vec<_> = sums.each.iter().map(|h| [h.waited, h.update_stood, h.render_stood, h.card_awaited, h.card_stood]).collect();
        tracing::info!("hand-overs, us waited, update stood, render stood, card awaited, card stood: {each:?}");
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
            let waited = if paced { pace.next(MARGIN_US) } else { 0 };
            let began = update + waited;
            let ready = began + tick(i);
            let met = ready.max(done);
            pace.note(HandOver { waited, update_stood: met - ready, render_stood: met - done, ..HandOver::default() });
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
    /// frame time, the age of the input when the card has ended the frame,
    /// both averaged over the second half, and the last lead.
    fn run_with_card(ticks: usize, leads: bool, tick: i64, render: i64, card: i64) -> (f64, f64, i64) {
        let mut pace = Pace::new();
        let (mut update, mut rendered, mut card_done, mut stood) = (0i64, 0i64, 0i64, 0i64);
        let (mut half, mut age) = (0, 0);
        for i in 0..ticks {
            let waited = pace.next(MARGIN_US);
            let began = update + waited;
            let ready = began + tick + noise(i, tick / 10);
            let met = ready.max(rendered);
            pace.note(HandOver { waited, update_stood: met - ready, render_stood: met - rendered, ..HandOver::default() });
            let stood_before = std::mem::take(&mut stood);
            if leads {
                pace.card(stood_before);
            }
            let long = render + noise(i * 7 + 3, render / 10);
            let work = card + noise(i * 5 + 1, card / 20);
            let before = card_done;
            for (at, share) in [(long / 20, 20), (long / 2, 25), (long * 4 / 5, 25), (long, 30)] {
                stood += (met + at - card_done).max(0);
                card_done = card_done.max(met + at) + work * share / 100;
            }
            rendered = (met + long).max(before);
            update = met;
            if i == ticks / 2 {
                half = card_done;
            }
            if i > ticks / 2 {
                age += card_done - began;
            }
        }
        let n = (ticks - ticks / 2 - 1) as f64;
        ((card_done - half) as f64 / n, age as f64 / n, pace.lead)
    }

    #[test]
    fn a_title_limited_by_the_card_reads_its_input_later_at_the_same_rate() {
        for card in [27_000, 45_000] {
            let (free, old, _) = run_with_card(4_000, false, 11_000, 18_000, card);
            let (paced, new, lead) = run_with_card(4_000, true, 11_000, 18_000, card);
            assert!(paced < free * 1.02, "{free} -> {paced}");
            assert!(new < old - 15_000.0, "{old} -> {new}, lead {lead}");
        }
    }

    #[test]
    fn a_title_limited_by_its_render_thread_gets_no_lead() {
        let (free, old, _) = run_with_card(2_000, false, 11_000, 30_000, 20_000);
        assert_eq!(run_with_card(2_000, true, 11_000, 30_000, 20_000), (free, old, 0));
    }

    #[test]
    fn a_title_limited_by_its_tick_gets_no_wait() {
        let mut pace = Pace::new();
        for _ in 0..100 {
            let waited = pace.next(MARGIN_US);
            assert_eq!(waited, 0);
            pace.note(HandOver { waited, render_stood: 4_000, ..HandOver::default() });
        }
    }

    #[test]
    fn the_wait_goes_at_once_when_the_room_does_and_comes_back_slowly() {
        let mut pace = Pace::new();
        let steady = |pace: &mut Pace, room: i64| {
            let waited = pace.next(MARGIN_US);
            let (update_stood, render_stood) = ((room - waited).max(0), (waited - room).max(0));
            pace.note(HandOver { waited, update_stood, render_stood, ..HandOver::default() });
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
        let mut s = State { pace: Pace::new(), under: Under::default(), sums: Sums::default() };
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        // The loading screen: hand-overs without a tick.
        s.ready(at(1));
        s.met(at(2));
        s.render_begins(500);
        assert_eq!(s.sums.frames, 0);
        // A tick, its hand-over, and a second flip in it.
        s.tick(3_000);
        s.ready(at(10));
        s.met(at(14));
        s.met(at(15));
        s.render_begins(20);
        s.render_begins(20);
        assert_eq!((s.sums.frames, s.sums.update_stood, s.pace.seen), (1, 4_000, 1));
        assert_eq!(s.pace.room[0], 3_000 + 4_000 - 20);
    }

    #[test]
    fn who_paces() {
        assert_eq!(parse_by(""), By::Title);
        assert_eq!(parse_by(" Driver "), By::Driver);
        assert_eq!(parse_by("none"), By::None);
        assert_eq!(parse_by("what"), By::Title);
    }
}
