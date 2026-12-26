//! Which shift of less than a pixel each picture gets (`docs/PC_RENDER.md`, "Shifts").
//!
//! A picture that is enlarged gets its detail from the shifts of the pictures before it: 32 different ones for twice the size, one after the other. The
//! title asks for them by a number that it counts on by itself. In some stretches of a run that number goes on by two from one picture to the next. The
//! shifts to the side lie in turn in the left and in the right half of a pixel, so all pictures got the same half then: every second column of the large
//! picture had no samples of its own, edges had steps, and fine texture was gone. (Measured in pictures of the same scene, sharp in one run and soft in
//! the next.)
//!
//! So how far the title's number went is read from the shifts it hands back with its pictures, and each picture gets the next one, whatever that step is.
//! With a step of one the answer is the title's number, as it always was.
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

/// Pictures in a row that agree on the step before it counts.
const AGREE: usize = 8;
/// Answers kept to know a shift by that comes back.
const KEPT: usize = 32;

pub(super) struct Shifts {
    /// How many shifts there are.
    count: i32,
    /// The title's number as it asked last, and how far it has gone in all.
    asked: Option<(i32, i64)>,
    /// What was given lately: the shift's size to both sides, and how far the number had gone.
    given: VecDeque<([u32; 2], i64)>,
    /// How far it had gone at the last picture that came back, and the last steps between two of them.
    used: Option<i64>,
    steps: VecDeque<i64>,
    /// How far it goes for each picture, and the answer it had at one place, from which all others follow.
    step: i64,
    from: (i64, i64),
}

impl Shifts {
    pub(super) const fn new() -> Shifts {
        Shifts { count: 0, asked: None, given: VecDeque::new(), used: None, steps: VecDeque::new(), step: 1, from: (0, 0) }
    }

    /// Which of the `count` shifts is the one for the title's number `index`: from 0.
    pub(super) fn which(&mut self, index: i32, count: i32) -> i32 {
        if self.count != count {
            *self = Shifts { count, ..Shifts::new() };
        }
        // (Whether the title begins again at 0 after `count` or not is the same here.)
        let gone = match self.asked {
            None => i64::from(index.rem_euclid(count)),
            Some((last, gone)) => {
                let on = i64::from(index.wrapping_sub(last).rem_euclid(count));
                gone + if on > i64::from(count) / 2 { on - i64::from(count) } else { on }
            }
        };
        self.asked = Some((index, gone));
        (self.at(gone).rem_euclid(i64::from(count))) as i32
    }

    fn at(&self, gone: i64) -> i64 {
        self.from.1 + (gone - self.from.0).div_euclid(self.step)
    }

    /// The answer to the last [`Shifts::which`] was `shift`.
    pub(super) fn gave(&mut self, shift: [f32; 2]) {
        let Some((_, gone)) = self.asked else { return };
        if self.given.back().is_some_and(|&(_, last)| last == gone) {
            return;
        }
        if self.given.len() == KEPT {
            self.given.pop_front();
        }
        self.given.push_back((size(shift), gone));
    }

    /// A picture came back that was drawn with `shift` (with its signs turned, or not).
    pub(super) fn came(&mut self, shift: [f32; 2]) {
        // (The first with this shift after the last picture: while a step of two is taken for what is one, two numbers have the same.)
        let after = |gone: i64| self.used.is_none_or(|used| gone > used);
        let Some(&(_, gone)) = self.given.iter().find(|&&(of, gone)| of == size(shift) && after(gone)) else { return };
        let Some(last) = self.used.replace(gone) else { return };
        if self.steps.len() == AGREE {
            self.steps.pop_front();
        }
        self.steps.push_back(gone - last);
        let step = gone - last;
        if step >= 1 && step != self.step && self.steps.len() == AGREE && self.steps.iter().all(|&s| s == step) {
            // (It goes on from the last answer, so no picture jumps.)
            let now = self.asked.map_or(gone, |(_, asked)| asked);
            self.from = (now, self.at(now));
            self.step = step;
            tracing::debug!(step, "DLSS: the title's number of the shift goes on by this much from picture to picture");
        }
    }

    fn line(&self) -> String {
        format!("the title's number goes on by {:?}, taken as {}", self.steps, self.step)
    }
}

fn size(shift: [f32; 2]) -> [u32; 2] {
    shift.map(|s| s.abs().to_bits())
}

static SHIFTS: Mutex<Shifts> = Mutex::new(Shifts::new());

/// The shift for the title's number `index` of `count`: `of` makes it from which one it is.
pub(super) fn ask(index: i32, count: i32, of: impl Fn(i32) -> [f32; 2]) -> [f32; 2] {
    let mut shifts = SHIFTS.lock().unwrap_or_else(PoisonError::into_inner);
    let shift = of(shifts.which(index, count));
    shifts.gave(shift);
    shift
}

/// A picture came that was drawn with `shift`.
pub(super) fn came(shift: [f32; 2]) {
    SHIFTS.lock().unwrap_or_else(PoisonError::into_inner).came(shift);
}

/// For the log.
pub(super) fn line() -> String {
    SHIFTS.lock().unwrap_or_else(PoisonError::into_inner).line()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shift of its own for each of them, with both signs (as the real ones have).
    fn of(which: i32) -> [f32; 2] {
        [which as f32 / 32.0 - 0.45, 0.4 - which as f32 / 40.0]
    }

    /// Pictures whose number goes on as `steps` says, two of them asked for ahead of the one that comes back. Which shifts they were drawn with.
    fn pictures(shifts: &mut Shifts, index: &mut i32, steps: impl Iterator<Item = i32>, wraps: bool, sign: f32) -> Vec<i32> {
        let (mut under_way, mut drawn) = (VecDeque::new(), Vec::new());
        for step in steps {
            *index += step;
            let which = shifts.which(if wraps { *index % 32 } else { *index }, 32);
            shifts.gave(of(which));
            under_way.push_back(which);
            if under_way.len() > 2 {
                let which = under_way.pop_front().unwrap();
                shifts.came(of(which).map(|s| s * sign));
                drawn.push(which);
            }
        }
        drawn
    }

    #[test]
    fn with_a_step_of_one_the_titles_number_is_the_answer() {
        let (mut shifts, mut index) = (Shifts::new(), 40);
        let drawn = pictures(&mut shifts, &mut index, std::iter::repeat_n(1, 100), false, -1.0);
        assert!(drawn.iter().enumerate().all(|(i, &w)| w == (41 + i as i32) % 32), "{drawn:?}");
    }

    #[test]
    fn whatever_the_step_all_shifts_come_in_their_order() {
        for (step, wraps, sign) in [(2, false, -1.0), (2, true, 1.0), (3, false, 1.0), (4, true, -1.0)] {
            let (mut shifts, mut index) = (Shifts::new(), 5);
            pictures(&mut shifts, &mut index, std::iter::repeat_n(step, 20), wraps, sign);
            assert_eq!(shifts.step, i64::from(step));
            let drawn = pictures(&mut shifts, &mut index, std::iter::repeat_n(step, 66), wraps, sign);
            assert!(drawn.windows(2).all(|w| w[1] == (w[0] + 1) % 32), "step {step}: {drawn:?}");
            // Back to one: the same again after a few pictures.
            pictures(&mut shifts, &mut index, std::iter::repeat_n(1, 20), wraps, sign);
            let drawn = pictures(&mut shifts, &mut index, std::iter::repeat_n(1, 66), wraps, sign);
            assert!(drawn.windows(2).all(|w| w[1] == (w[0] + 1) % 32), "back from {step}: {drawn:?}");
        }
    }

    #[test]
    fn a_number_asked_for_twice_has_one_answer_and_a_single_leap_changes_nothing() {
        let mut shifts = Shifts::new();
        assert_eq!((shifts.which(7, 32), shifts.which(7, 32), shifts.which(8, 32), shifts.which(7, 32)), (7, 7, 8, 7));
        let (mut shifts, mut index) = (Shifts::new(), 0);
        let steps = (0..100).map(|i| if i % 9 == 0 { 5 } else { 1 });
        pictures(&mut shifts, &mut index, steps, false, 1.0);
        assert_eq!((shifts.step, shifts.which(index + 1, 32)), (1, (index + 1) % 32));
        // Another number of shifts: it begins anew.
        assert_eq!(shifts.which(3, 16), 3);
    }
}
