//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//!
//! In every build, the same places and stages are timed too, on every
//! thread, and [`say`] logs the time in each a frame beside the frame line:
//! a place entered inside a stage stops the stage's time while it is in it.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// Waiting for the threads that translate deferred lists, or
    /// translating on this thread (`crate::list::thin::submitted`).
    Thin,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
    /// The place or stage this thread is timed in, and since when.
    static TIMED: Cell<Option<(Place, Instant)>> = const { Cell::new(None) };
}

/// The places and stages, timed.
const PLACES: usize = Place::FrameWait as usize + 1;

/// Nanoseconds in each place or stage since the last [`say`], summed over
/// the threads.
static SPENT: [AtomicU64; PLACES] = [const { AtomicU64::new(0) }; PLACES];

/// Frames presented since the last [`say`].
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// Ends this thread's timing of the place or stage it is in, at `now`:
/// which it was.
fn stop(now: Instant) -> Option<Place> {
    let (place, since) = TIMED.with(Cell::take)?;
    SPENT[place as usize].fetch_add(now.saturating_duration_since(since).as_nanos() as u64, Relaxed);
    Some(place)
}

/// This thread is timed in `place` from `now`.
fn time(place: Place, now: Instant) {
    TIMED.with(|t| t.set(Some((place, now))));
}

/// A frame presented.
pub(crate) fn frame() {
    FRAMES.fetch_add(1, Relaxed);
}

/// Frames presented since the last [`say`].
pub(crate) fn frames() -> u64 {
    FRAMES.load(Relaxed)
}

/// Logs the milliseconds a frame in each place and stage since the last
/// call (summed over the threads; those under 0.05 left out).
pub(crate) fn say() {
    const NAMES: [&str; PLACES] = [
        "lock",
        "plan",
        "blocked",
        "sweep",
        "begin",
        "ask once",
        "steps",
        "preludes",
        "flush",
        "snapshots",
        "pieces send",
        "texture send",
        "small send",
        "card before",
        "execute",
        "after",
        "sync",
        "title execute",
        "join",
        "most",
        "land",
        "release",
        "present",
        "signal",
        "wait",
        "deferred lists",
        "frame wait",
    ];
    let frames = FRAMES.swap(0, Relaxed);
    if frames == 0 {
        return;
    }
    let mut parts = Vec::with_capacity(PLACES);
    for (spent, name) in SPENT.iter().zip(NAMES) {
        let ms = spent.swap(0, Relaxed) as f64 / 1e6 / frames as f64;
        if ms >= 0.05 {
            parts.push(format!("{name} {ms:.2}"));
        }
    }
    tracing::info!("submit path, ms a frame over {frames} frames (summed over threads): {}", parts.join(", "));
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::Thin => at!("deferred lists' translation"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes; and
/// the place or stage this thread was timed in before it.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    timed: Option<Place>,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    let now = Instant::now();
    let timed = stop(now);
    time(place, now);
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer, timed }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    let now = Instant::now();
    let timed = stop(now);
    time(Place::Lock, now);
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer, timed }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let now = Instant::now();
        stop(now);
        if let Some(outer) = self.timed {
            time(outer, now);
        }
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    let now = Instant::now();
    if stop(now).is_some() {
        time(place, now);
    }
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
