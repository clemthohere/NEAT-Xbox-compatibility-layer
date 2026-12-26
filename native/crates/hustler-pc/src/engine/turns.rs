//! Where the engine's threads run on a processor of two chips; and ways to spread them, and the like, told apart in one run.
//!
//! The cores of a chip share a cache, and what lies in the other chip's takes four times as long to come. The console's processor has all its cores
//! near each other, so the engine's threads know nothing of it, and Windows puts them wherever there is room. But they are two groups: the update
//! thread and the workers share what they make, and so do the threads that record, the one that gives the lists to the card, and the driver's. So once
//! the world is drawn each group has a chip of its own ([`usual`]). On a Ryzen 9 8940HX at a noon street in 2560x1440, by turns for five minutes, a
//! frame took 23.2 ms in place of 24.4, and 99 of 100 came within 30 ms in place of 34; on the test route 19.2 in place of 19.6, and 95 of 100 within
//! 22.6 in place of 24.1. While the game loads, all go wherever they like.
//!
//! Sixteen workers beside it brought 0.1 ms more. They stay the engine's thirteen: each may have a file open, and there is room for sixteen in all.
//!
//! `LARP_PC_CHIPS=any` leaves them to Windows, always; `one`, `two` and `swapped` are the ways below, on any processor of more than one chip.
//!
//! `LARP_PC_TURNS=[<seconds>[+<after>]:]<way>/<way>/...` lets the ways take turns of so many seconds (10), again and again, from so many seconds (0)
//! after the world was first drawn. A way is `usual`, or some of these with commas between them:
//!
//! * `workers=<first>x<second>`: so many workers in the engine's two pools ([`super::jobs`]).
//! * `chips=one`: all of the game's threads on the first of the processor's chips. `chips=two`: the update thread and the workers on the first, and
//!   all others (the ones that record, what gives the lists to the card, the driver's) on the second. `chips=swapped`: the other way round.
//!   `chips=any`: wherever Windows has room. On a processor of one chip these are all the same.
//! * `barriers=draws`, `dispatches` or `every`: each of these waits on the card for everything before it, to see what waiting costs
//!   ([`crate::render::wait_by`]).
//! * `beside=off`: nothing of the engine's is computed beside its drawing ([`super::beside`]).
//! * `old=waits`, `lists`, `depth`, `end` or `all`: these of the renderer's savings are not made, to see what they save ([`crate::render::old_by`]).
//!
//! What a way doesn't name is as usual. With one way there are no turns: the whole run is so. What the frames of each took is in the log; the first second of a turn doesn't count.
//!
//! Windows is asked, not told: a thread may still run elsewhere when its own chip is full.
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::SystemInformation::{GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, SetProcessDefaultCpuSets, SetThreadSelectedCpuSets};

use super::jobs::{Frames, WORKERS_USUAL, workers};

const MOST: usize = 8;
const TURN: u64 = 10;
/// So long after a change its frames are still partly the last way's.
const SETTLES: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Chips {
    Any,
    One,
    Two,
    Swapped,
}

#[derive(Clone, Debug, PartialEq)]
struct Way {
    name: String,
    workers: [u32; 2],
    chips: Chips,
    /// Whether the card's draws, and its dispatches, wait for all before them.
    waits: [bool; 2],
    /// Which of the renderer's savings are not made.
    old: u8,
    /// Whether what the engine can compute beside its drawing is.
    beside: bool,
}

/// So many threads a chip needs for one of the two groups: thirteen workers and the update thread, or eight that record, the render thread, the one
/// that gives the lists to the card, and the driver's.
const ROOM: usize = 16;

/// Where the threads go when nobody asks for anything: each group on a chip of its own where both have the room. (Swapped: Windows numbers the chip
/// with the faster cores first, and a frame waits more often for the threads that record.)
fn usual(chips: &[Vec<u32>]) -> Chips {
    match chips {
        [first, second, ..] if first.len().min(second.len()) >= ROOM => Chips::Swapped,
        _ => Chips::Any,
    }
}

fn place(text: &str) -> Option<Chips> {
    Some(match text.trim() {
        "any" => Chips::Any,
        "one" => Chips::One,
        "two" => Chips::Two,
        "swapped" => Chips::Swapped,
        _ => return None,
    })
}

fn way(text: &str, usual: Chips) -> Option<Way> {
    let mut way = Way { name: text.trim().to_string(), workers: WORKERS_USUAL, chips: usual, waits: [false; 2], old: 0, beside: true };
    for part in text.split(',').map(str::trim) {
        match part.split_once('=') {
            None if part == "usual" => {}
            Some(("workers", count)) => way.workers = workers(count)?,
            Some(("chips", which)) => way.chips = place(which)?,
            Some(("barriers", what)) => way.waits = crate::render::wait_by(what)?,
            Some(("old", what)) => way.old |= crate::render::old_by(what)?,
            Some(("beside", "off")) => way.beside = false,
            _ => return None,
        }
    }
    Some(way)
}

/// How long a turn is, how long after the world's first frame they begin, and the ways.
fn asked(text: &str, usual: Chips) -> Option<([Duration; 2], Vec<Way>)> {
    let (times, ways) = text.split_once(':').map_or((None, text), |(times, ways)| (Some(times), ways));
    let (turn, after) = match times {
        None => (TURN, 0),
        Some(times) => {
            let (turn, after) = times.split_once('+').unwrap_or((times, "0"));
            (turn.trim().parse().ok().filter(|&s| s > 1)?, after.trim().parse().ok()?)
        }
    };
    let ways: Vec<_> = ways.split('/').map(|text| way(text, usual)).collect::<Option<_>>()?;
    (ways.len() <= MOST).then_some(([turn, after].map(Duration::from_secs), ways))
}

struct State {
    /// Whether anybody asked for ways. Else there is one, and it says where the threads go and nothing more.
    asked: bool,
    turn: Duration,
    after: Duration,
    ways: Vec<Way>,
    /// The processors of each chip, by Windows' numbers for them.
    chips: Vec<Vec<u32>>,
    /// Since when the one that is on is on; before the first, since when the world is drawn.
    since: Mutex<Option<Instant>>,
    frames: [Frames; MOST],
    /// How busy the card was in each, asked once a second.
    card: Mutex<Card>,
}

#[derive(Default)]
struct Card {
    asked: Option<Instant>,
    /// Percents, added up, and how many.
    busy: [(f64, u32); MOST],
}

impl Card {
    /// (What the driver says is of the last second: it is asked when all of that was in this way.)
    fn ask(&mut self, way: usize) {
        if self.asked.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.asked = Some(Instant::now());
        if let Some(busy) = crate::render::card_busy() {
            self.busy[way].0 += f64::from(busy);
            self.busy[way].1 += 1;
        }
    }

    fn line(&self, way: usize) -> String {
        match self.busy[way] {
            (_, 0) => String::new(),
            (sum, asked) => format!("; the card busy for {:.1} % of the time", sum / f64::from(asked)),
        }
    }
}

static STATE: OnceLock<State> = OnceLock::new();
/// Which way is on, and from how many changes: 0 before the first.
static NOW: AtomicU32 = AtomicU32::new(0);
thread_local! {
    /// The change this thread went along with last.
    static WITH: Cell<u32> = const { Cell::new(0) };
}

/// The processors that share a cache of the third level, chip by chip.
fn chips() -> Vec<Vec<u32>> {
    let mut bytes = 0u32;
    // SAFETY: asks how much there is, and then for it, into words that are aligned for it.
    let (all, bytes) = unsafe {
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut bytes, GetCurrentProcess(), 0);
        let mut all = vec![0u64; (bytes as usize).div_ceil(8)];
        if GetSystemCpuSetInformation(all.as_mut_ptr().cast(), bytes, &mut bytes, GetCurrentProcess(), 0) == 0 {
            return Vec::new();
        }
        (all, bytes as usize)
    };
    let (mut chips, mut at) = (std::collections::BTreeMap::<(u16, u8), Vec<u32>>::new(), 0);
    while at + size_of::<SYSTEM_CPU_SET_INFORMATION>() <= bytes {
        // SAFETY: within what Windows wrote; each begins with its size.
        let (size, set) = unsafe {
            let one = &*all.as_ptr().cast::<u8>().add(at).cast::<SYSTEM_CPU_SET_INFORMATION>();
            (one.Size as usize, one.Anonymous.CpuSet)
        };
        chips.entry((set.Group, set.LastLevelCacheIndex)).or_default().push(set.Id);
        at += size.max(8);
    }
    chips.into_values().collect()
}

impl State {
    /// Where the update thread and the workers go, and where all others.
    fn places(&self, chips: Chips) -> [&[u32]; 2] {
        match (chips, self.chips.as_slice()) {
            (Chips::One, [first, _, ..]) => [first, first],
            (Chips::Two, [first, second, ..]) => [first, second],
            (Chips::Swapped, [first, second, ..]) => [second, first],
            _ => [&[], &[]],
        }
    }

    fn begin(&self, way: usize) {
        let [_, others] = self.places(self.ways[way].chips);
        let count = others.len() as u32;
        // SAFETY: this process, and as many numbers as it says (none: anywhere again).
        unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), if count == 0 { std::ptr::null() } else { others.as_ptr() }, count) };
        if self.asked {
            super::jobs::have_workers(self.ways[way].workers);
            crate::render::wait(self.ways[way].waits);
            crate::render::go_old(self.ways[way].old);
            super::beside::turn_off(!self.ways[way].beside);
        }
        let change = NOW.load(Relaxed) / MOST as u32 + 1;
        NOW.store(change * MOST as u32 + way as u32, Relaxed);
    }
}

/// The update thread or a worker comes by: it goes where the way that is on has it.
pub(crate) fn along() {
    let now = NOW.load(Relaxed);
    if now == 0 || WITH.get() == now {
        return;
    }
    WITH.set(now);
    let Some(state) = STATE.get() else { return };
    let [mine, _] = state.places(state.ways[now as usize % MOST].chips);
    // SAFETY: this thread, and as many numbers as it says (none: wherever the process may).
    unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), if mine.is_empty() { std::ptr::null() } else { mine.as_ptr() }, mine.len() as u32) };
}

/// A frame of the world's was shown, so long after the one before it.
pub(crate) fn frame(took: Duration) {
    let Some(state) = STATE.get().filter(|state| state.asked || NOW.load(Relaxed) == 0) else { return };
    let mut since = state.since.lock().unwrap_or_else(PoisonError::into_inner);
    let (now, begun) = (NOW.load(Relaxed), *since.get_or_insert_with(Instant::now));
    if now == 0 {
        if begun.elapsed() >= state.after {
            state.begin(0);
            *since = Some(Instant::now());
        }
        return;
    }
    let way = now as usize % MOST;
    if begun.elapsed() >= SETTLES {
        state.frames[way].one(took);
        if begun.elapsed() >= 2 * SETTLES {
            state.card.lock().unwrap_or_else(PoisonError::into_inner).ask(way);
        }
    }
    if state.ways.len() > 1 && begun.elapsed() >= state.turn {
        state.begin((way + 1) % state.ways.len());
        *since = Some(Instant::now());
    }
}

/// What the frames of each took, for the log.
pub(crate) fn lines() -> Vec<String> {
    let Some(state) = STATE.get() else { return Vec::new() };
    let card = state.card.lock().unwrap_or_else(PoisonError::into_inner);
    let ways = state.ways.iter().zip(&state.frames).enumerate().filter(|(_, (_, frames))| frames.count() > 0);
    ways.map(|(n, (way, frames))| format!("threads: {}: {}{}", way.name, frames.line(), card.line(n))).collect()
}

/// Whether any of the ways has nothing computed beside the drawing.
pub(super) fn turns_off_beside() -> bool {
    STATE.get().is_some_and(|state| state.ways.iter().any(|way| !way.beside))
}

/// The most workers any of the ways has (none: no way was asked for).
pub(super) fn most_workers() -> Option<[u32; 2]> {
    let ways = &STATE.get().filter(|state| state.asked)?.ways;
    Some([0, 1].map(|pool| ways.iter().map(|way| way.workers[pool]).max().unwrap_or(WORKERS_USUAL[pool])))
}

/// Before the workers are made.
pub(super) fn install() {
    let chips = chips();
    let wanted = std::env::var("LARP_PC_CHIPS").ok();
    let place = wanted.as_deref().map_or(Some(usual(&chips)), place).unwrap_or_else(|| {
        tracing::warn!("the engine: LARP_PC_CHIPS={} says nothing: any, one, two or swapped", wanted.unwrap_or_default());
        usual(&chips)
    });
    let text = std::env::var("LARP_PC_TURNS").ok();
    let turns = text.as_deref().and_then(|text| {
        let turns = asked(text, place);
        if turns.is_none() {
            tracing::warn!("the engine: LARP_PC_TURNS={text} says nothing: [seconds[+after]:]way/way, up to {MOST}, each `usual` or of workers=AxB, chips=any|one|two|swapped, barriers=draws|dispatches|every, beside=off and old=waits|lists|depth|end|all");
        }
        turns
    });
    tracing::info!("the engine: the processor has {} chips of {:?} threads; once the world is drawn, its threads go by {place:?}", chips.len(), chips.iter().map(Vec::len).collect::<Vec<_>>());
    let asked = turns.is_some();
    let ([turn, after], ways) = match turns {
        Some(turns) => turns,
        None if place == Chips::Any => return,
        None => ([Duration::ZERO; 2], vec![Way { name: String::new(), workers: WORKERS_USUAL, chips: place, waits: [false; 2], old: 0, beside: true }]),
    };
    if asked {
        tracing::info!("the engine: its threads go by turns: {ways:?}, {} s each", turn.as_secs());
    }
    let _ = STATE.set(State { asked, turn, after, ways, chips, since: Mutex::new(None), frames: [const { Frames::new() }; MOST], card: Mutex::default() });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_asked() {
        let of = |name: &str, workers, chips| Way { name: name.into(), workers, chips, waits: [false; 2], old: 0, beside: true };
        assert_eq!(asked("usual", Chips::Any), Some(([10, 0].map(Duration::from_secs), vec![of("usual", [8, 5], Chips::Any)])));
        let (times, ways) = asked("8+60:usual/workers=8x8/chips=two, workers=8x7", Chips::Any).unwrap();
        assert_eq!((times.map(|t| t.as_secs()), ways), ([8, 60], vec![of("usual", [8, 5], Chips::Any), of("workers=8x8", [8, 8], Chips::Any), of("chips=two, workers=8x7", [8, 7], Chips::Two)]));
        assert_eq!(asked("barriers=dispatches/barriers=every", Chips::Any).map(|(_, ways)| ways.iter().map(|w| w.waits).collect::<Vec<_>>()), Some(vec![[false, true], [true; 2]]));
        assert_eq!(asked("old=waits/old=waits,old=depth/old=all", Chips::Any).map(|(_, ways)| ways.iter().map(|w| w.old).collect::<Vec<_>>()), Some(vec![1, 5, 15]));
        assert_eq!(asked("usual/beside=off,old=end", Chips::Any).map(|(_, ways)| ways.iter().map(|w| (w.beside, w.old)).collect::<Vec<_>>()), Some(vec![(true, 0), (false, 8)]));
        for not in ["", "old=new", "barriers=none", "chips=three", "beside=on", "workers=9x5", "0:usual", "x:usual", "8+:usual", "usual//usual", "usual/usual/usual/usual/usual/usual/usual/usual/usual"] {
            assert_eq!(asked(not, Chips::Any), None, "{not}");
        }
    }

    #[test]
    fn each_group_has_a_chip_where_there_is_room() {
        let of = |counts: &[usize]| usual(&counts.iter().map(|&n| vec![0; n]).collect::<Vec<_>>());
        assert_eq!([&[16, 16][..], &[16, 16, 16], &[12, 12], &[16, 8], &[24], &[]].map(of), [Chips::Swapped, Chips::Swapped, Chips::Any, Chips::Any, Chips::Any, Chips::Any]);
        // What a way doesn't name is as usual, and each can be named.
        let ways = asked("usual/chips=any/workers=8x8", Chips::Swapped).unwrap().1;
        assert_eq!(ways.iter().map(|way| way.chips).collect::<Vec<_>>(), [Chips::Swapped, Chips::Any, Chips::Swapped]);
        assert_eq!(place("three"), None);
    }

    #[test]
    fn each_goes_to_its_chip() {
        let state = |chips| State { asked: true, turn: TURN_ONE, after: TURN_ONE, ways: Vec::new(), chips, since: Mutex::new(None), frames: [const { Frames::new() }; MOST], card: Mutex::default() };
        const TURN_ONE: Duration = Duration::from_secs(1);
        let two = state(vec![vec![1, 2], vec![3, 4]]);
        assert_eq!([Chips::Any, Chips::One, Chips::Two, Chips::Swapped].map(|c| two.places(c).map(<[u32]>::to_vec)),
            [[vec![], vec![]], [vec![1, 2], vec![1, 2]], [vec![1, 2], vec![3, 4]], [vec![3, 4], vec![1, 2]]]);
        assert_eq!(state(vec![vec![1, 2]]).places(Chips::Two), [&[] as &[u32]; 2]);
    }

    #[test]
    fn windows_says_what_chips_there_are() {
        let chips = chips();
        let all: usize = chips.iter().map(Vec::len).sum();
        assert!(!chips.is_empty() && all >= std::thread::available_parallelism().unwrap().get(), "{chips:?}");
    }
}
