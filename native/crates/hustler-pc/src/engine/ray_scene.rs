//! The things rays can hit are fetched out of memory before the engine goes through them.
//!
//! One of a frame's recording jobs makes the list of all that rays can hit: a loop over some thousands of the engine's things, one after the other. For
//! each it looks at the thing, at its model, three pointers further whether the model's rays structure is there, and at where its parts stand. Hardly
//! any of that is in the processor's cache, and each look waits for the one before it: of 5 ms, 2.4 were spent standing at nine such reads (stacks of
//! a walk at 38 frames a second on a Ryzen 9 8940HX). The job is the longest of a frame but for the lighting.
//!
//! So we go through the list first and only fetch: a few things apart, all steps of it at the same time ([`Walk`]). A fetch that is wrong costs a
//! little and does nothing else, and what has to be read on the way the engine reads itself, of the same things and in the same job.
//!
//! `LARP_PC_RAY_SCENE_AHEAD=0` leaves it as the engine has it; `turns` does so for every second frame, and the log tells both apart.
use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch, _rdtsc};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

use crate::title::get;

/// The call of the engine's function that makes the list, in the job, and where that function is. It is given the scene.
const AT: usize = 0x016E_FAB6;
const IS: [u8; 5] = [0xE8, 0x15, 0x25, 0xB7, 0x01];
const TO: usize = 0x0326_1FD0;
/// The number of the frame the engine draws.
const FRAME: usize = 0x077A_E494;

/// In a scene: its two rows of things, in the order the engine goes through them (where each is, and how many).
const ROWS: [(usize, usize); 2] = [(0xB0, 0xAC), (0xA0, 0x9C)];
/// More than so many are no row.
const MOST: u32 = 1 << 16;
/// One entry of a row: the thing, and two words about it.
const ENTRY: usize = 24;

/// In a thing of the engine's: its model, the frame it was last seen in, its place among the things seen (or that it has none), its kind.
mod thing {
    pub const MODEL: usize = 8;
    pub const SEEN: usize = 0x10;
    pub const PLACE: usize = 0xC0;
    pub const KIND: usize = 0x138;
    /// Of one with parts: a record that names where they stand, that pointer itself, and which of them holds.
    pub const PARTS_BY: usize = 0x220;
    pub const PARTS: usize = 0x298;
    pub const PARTS_HOW: usize = 0x33D;
}
/// In that record: where the parts stand, 64 bytes for each. (Behind the first few the processor fetches the others by itself.)
const PARTS_THERE: usize = 0x90;
const FIRST_PARTS: [usize; 3] = [0, 0x40, 0x80];
/// In a model: its first level of detail. Two pointers further is what says whether rays can hit it.
const LEVEL: usize = 0x50;

/// Whether the engine asks a thing of this kind for its model's structure. (The others have functions of their own.)
fn asks_model(kind: u8) -> bool {
    !matches!(kind, 0 | 1 | 8 | 0x15 | 0x19)
}

/// Whether one of this kind has parts that stand somewhere each.
fn has_parts(kind: u8) -> bool {
    matches!(kind, 6 | 0x1B)
}

/// Has the lines come that lie so far behind `at`.
#[inline]
fn fetch<const N: usize>(at: usize, behind: [usize; N]) {
    for bytes in behind {
        // SAFETY: it may be any address: one without memory is left alone.
        unsafe { _mm_prefetch::<_MM_HINT_T0>(at.wrapping_add(bytes) as *const i8) }
    }
}

/// What is known of a thing on its way through the steps.
#[derive(Clone, Copy, Default)]
struct Walk {
    thing: usize,
    kind: u8,
    /// Where the next step reads about its model, and about its parts (nought: no more).
    model: usize,
    parts: usize,
}

/// How many things lie between two steps: as long as memory takes, at some nanoseconds for each of the others' steps.
const APART: usize = 6;
const STEPS: usize = 5;

impl Walk {
    /// Step 0: the thing itself.
    fn begin(thing: usize) -> Walk {
        fetch(thing, [0, thing::PLACE, thing::PLACE + 0x40, thing::KIND]);
        Walk { thing, ..Walk::default() }
    }

    /// Steps 1 to 4, each behind what the one before it fetched.
    ///
    /// # Safety
    /// A thing out of a row the engine is about to go through itself, on this thread, in frame `frame`.
    #[inline]
    unsafe fn step(&mut self, step: usize, frame: u32) {
        let t = self.thing;
        // SAFETY: the caller's. These are the engine's own reads, under its own conditions.
        unsafe {
            match step {
                1 => {
                    if t == 0 || get::<u32>(t + thing::SEEN) != frame || get::<u32>(t + thing::PLACE) == u32::MAX {
                        self.thing = 0;
                        return;
                    }
                    self.kind = get(t + thing::KIND);
                    self.model = get(t + thing::MODEL);
                    fetch(self.model, [0, LEVEL]);
                    if has_parts(self.kind) {
                        fetch(t, [thing::PARTS_BY, thing::PARTS, thing::PARTS + 0x48, thing::PARTS_HOW]);
                    } else {
                        fetch(t, [thing::KIND + 0x40]);
                    }
                }
                2 if t != 0 => {
                    self.model = if asks_model(self.kind) && self.model != 0 { get(self.model + LEVEL) } else { 0 };
                    fetch(self.model, [0]);
                    if has_parts(self.kind) {
                        if get::<u8>(t + thing::PARTS_HOW) & 0x10 != 0 {
                            fetch(get(t + thing::PARTS), FIRST_PARTS);
                        } else {
                            self.parts = get(t + thing::PARTS_BY);
                            fetch(self.parts, [PARTS_THERE]);
                        }
                    }
                }
                3 => {
                    if self.model != 0 {
                        self.model = get(self.model);
                        fetch(self.model, [0]);
                    }
                    if self.parts != 0 {
                        fetch(get(self.parts + PARTS_THERE), FIRST_PARTS);
                    }
                }
                4 if self.model != 0 => fetch(get(self.model), [0x31]),
                _ => {}
            }
        }
    }
}

/// Goes through a scene's rows and fetches. How many things there are.
///
/// # Safety
/// A scene of the engine's that it is about to go through itself, on this thread.
unsafe fn ahead(scene: usize, frame: u32) -> u32 {
    let mut all = 0;
    for (at, count) in ROWS {
        // SAFETY: the caller's.
        let (row, count) = unsafe { (get::<usize>(scene + at), get::<u32>(scene + count)) };
        if row == 0 || count > MOST {
            continue;
        }
        all += count;
        let count = count as usize;
        const ROUND: usize = (APART * STEPS).next_power_of_two();
        let mut round = [Walk::default(); ROUND];
        for i in 0..count + APART * (STEPS - 1) {
            round[i % ROUND] = if i < count {
                // SAFETY: an entry of the row.
                Walk::begin(unsafe { get(row + ENTRY * i) })
            } else {
                Walk::default()
            };
            for step in 1..STEPS {
                if let Some(before) = i.checked_sub(APART * step) {
                    // SAFETY: the caller's.
                    unsafe { round[before % ROUND].step(step, frame) };
                }
            }
        }
    }
    all
}

/// How it is done, and what was counted with it and without: scenes, things, and ticks of the processor's clock for fetching and for the engine's own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    Never,
    Always,
    Turns,
}

#[derive(Default)]
struct Counts {
    scenes: AtomicU64,
    things: AtomicU64,
    fetching: AtomicU64,
    engines: AtomicU64,
}

struct State {
    how: How,
    base: usize,
    counts: [Counts; 2],
    /// When it began, by both clocks.
    began: (Instant, u64),
}

static STATE: OnceLock<State> = OnceLock::new();
static ENGINES: AtomicUsize = AtomicUsize::new(0);

fn ticks() -> u64 {
    // SAFETY: every processor of this kind has it.
    unsafe { _rdtsc() }
}

/// In place of the engine's function where the job calls it.
unsafe extern "system" fn gathers(scene: usize) -> usize {
    // SAFETY: the function this stands in for, with its argument.
    let engines = || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> usize>(ENGINES.load(Relaxed))(scene) };
    let Some(s) = STATE.get() else { return engines() };
    // SAFETY: a variable of the engine's.
    let frame = unsafe { get::<u32>(s.base + FRAME) };
    let on = match s.how {
        How::Never => false,
        How::Always => true,
        How::Turns => frame % 2 == 1,
    };
    let c = &s.counts[usize::from(on)];
    let began = ticks();
    let things = if on {
        // SAFETY: the engine goes through this scene right behind this.
        unsafe { ahead(scene, frame) }
    } else {
        // SAFETY: as above.
        ROWS.iter().map(|(_, count)| unsafe { get::<u32>(scene + count) }).sum()
    };
    let fetched = ticks();
    let answer = engines();
    c.scenes.fetch_add(1, Relaxed);
    c.things.fetch_add(things.into(), Relaxed);
    c.fetching.fetch_add(fetched.saturating_sub(began), Relaxed);
    c.engines.fetch_add(ticks().saturating_sub(fetched), Relaxed);
    answer
}

/// What it took since the last time, for the log.
pub(crate) fn line() -> Option<String> {
    let s = STATE.get()?;
    let micros = s.began.0.elapsed().max(Duration::from_micros(1)).as_micros() as f64;
    let each = (ticks().saturating_sub(s.began.1) as f64 / micros).max(1.0);
    let said: Vec<_> = s
        .counts
        .iter()
        .zip(["as the engine does it", "fetched ahead"])
        .filter_map(|(c, how)| {
            let [scenes, things, fetching, engines] = [&c.scenes, &c.things, &c.fetching, &c.engines].map(|n| n.swap(0, Relaxed) as f64);
            let ms = |ticks: f64| ticks / each / 1000.0 / scenes;
            (scenes > 0.0).then(|| format!("{how}: {scenes} times with {:.0} things, {:.2} ms and {:.2} ms of fetching before it", things / scenes, ms(engines), ms(fetching)))
        })
        .collect();
    (!said.is_empty()).then(|| format!("what rays can hit, gathered {}", said.join("; ")))
}

fn how(asked: Option<&str>) -> How {
    match asked.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => How::Never,
        Some("turns") => How::Turns,
        _ => How::Always,
    }
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let how = how(std::env::var("LARP_PC_RAY_SCENE_AHEAD").ok().as_deref());
    ENGINES.store(base + TO, Release);
    let _ = STATE.set(State { how, base, counts: Default::default(), began: (Instant::now(), ticks()) });
    // SAFETY: by contract; the bytes are compared, and ours takes and gives what the engine's does.
    unsafe { larp_loader::call_site(base + AT, &IS, gathers as *const () as usize) }.map_err(|e| format!("the engine: what rays can hit at +{AT:#x}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_call_goes_where_it_says() {
        let away = i32::from_le_bytes(IS[1..].try_into().unwrap());
        assert_eq!((IS[0], (AT + 5).wrapping_add_signed(away as isize)), (0xE8, TO));
    }

    #[test]
    fn how_it_is_asked_for() {
        for (asked, is) in [(None, How::Always), (Some("1"), How::Always), (Some("0"), How::Never), (Some(" Off "), How::Never), (Some("turns"), How::Turns)] {
            assert_eq!(how(asked), is, "{asked:?}");
        }
    }

    /// Memory of the test's with words in it.
    struct Memory(Vec<u64>);
    impl Memory {
        fn new(bytes: usize) -> Memory {
            Memory(vec![0; bytes.div_ceil(8)])
        }
        fn at(&self) -> usize {
            self.0.as_ptr() as usize
        }
        fn put<T>(&mut self, at: usize, value: T) {
            assert!(at + size_of::<T>() <= 8 * self.0.len());
            // SAFETY: inside.
            unsafe { self.0.as_mut_ptr().cast::<u8>().add(at).cast::<T>().write_unaligned(value) }
        }
    }

    /// Reads nothing but what the engine would: of a thing not seen this frame nothing behind its own first lines, of a kind with a function of its own
    /// no model, and no pointer that is nought.
    #[test]
    fn it_reads_only_what_the_engine_reads() {
        const FRAME: u32 = 77;
        const BAD: usize = 0x10;
        let mut held = Vec::new();
        let mut thing = |seen: u32, place: u32, kind: u8, level: Option<usize>, parts: Option<bool>| {
            let mut chain = [Memory::new(0x40), Memory::new(0x40), Memory::new(0x40)];
            let (first, second) = (chain[1].at(), chain[2].at());
            chain[0].put(0, first);
            chain[1].put(0, second);
            let mut model = Memory::new(0x80);
            model.put(LEVEL, level.unwrap_or(chain[0].at()));
            let mut by = Memory::new(0x100);
            by.put(PARTS_THERE, chain[2].at());
            let mut t = Memory::new(0x400);
            t.put(super::thing::MODEL, if asks_model(kind) && seen == FRAME && place != u32::MAX { model.at() } else { BAD });
            t.put(super::thing::SEEN, seen);
            t.put(super::thing::PLACE, place);
            t.put(super::thing::KIND, kind);
            t.put(super::thing::PARTS_BY, if parts == Some(false) { by.at() } else { BAD });
            t.put(super::thing::PARTS, if parts == Some(true) { chain[2].at() } else { BAD });
            t.put(super::thing::PARTS_HOW, if parts == Some(true) { 0x10u8 } else { 0 });
            let at = t.at();
            held.push((chain, model, by, t));
            at
        };
        let kinds = [
            thing(FRAME, 1, 3, None, None),
            thing(FRAME - 1, 1, 3, None, None),
            thing(FRAME, u32::MAX, 6, None, None),
            thing(FRAME, 1, 0x19, None, None),
            thing(FRAME, 1, 3, Some(0), None),
            thing(FRAME, 1, 6, None, Some(true)),
            thing(FRAME, 1, 0x1B, None, Some(false)),
            0,
        ];
        for (first, second) in [(0, 0), (1, 0), (3, 8), (200, 61)] {
            let mut scene = Memory::new(0x460);
            let row = |n: usize| {
                let mut row = Memory::new((ENTRY * n).max(8));
                (0..n).for_each(|i| row.put(ENTRY * i, kinds[i % kinds.len()]));
                row
            };
            let rows = [row(first), row(second)];
            for ((at, count), (row, n)) in ROWS.into_iter().zip(rows.iter().zip([first, second])) {
                scene.put(at, if n == 0 { 0 } else { row.at() });
                scene.put(count, n as u32);
            }
            // SAFETY: things of the test's, as the engine has them.
            assert_eq!(unsafe { ahead(scene.at(), FRAME) }, (first + second) as u32);
        }
        // What is no row is left alone.
        let mut scene = Memory::new(0x460);
        scene.put(ROWS[0].0, BAD);
        scene.put(ROWS[0].1, u32::MAX);
        // SAFETY: as above.
        assert_eq!(unsafe { ahead(scene.at(), FRAME) }, 0);
    }
}
