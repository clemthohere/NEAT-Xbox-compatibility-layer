//! The last word on the timecycle's numbers: what the light, the sky and the weather look like at this moment.
//!
//! Once a frame the engine works them all out anew, by the hour, the weather and the place. Then its clouds, its rain and its people read them, the
//! weather works out how wet the world is, and they are copied for everybody who draws the frame. Two places are ours: right after they are worked
//! out, for what everybody is to see ([`super::rain`] closes the sky there), and right before the copy, for what only the drawing is to see
//! ([`super::wet_ground`]). A scene can try out any of them (`set timecycle`), to see in one run and under the same clouds what a number does.
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

use larp_loader::callhook::{self, Regs};

/// The last step of working the numbers out, as the engine calls it once a frame (at +0x52A9590).
const WORKED_OUT_CALL: usize = 0x49_4C94;
const WORKED_OUT_IS: [u8; 5] = [0xE8, 0xF7, 0x48, 0xE1, 0x04];
/// The engine's function that copies the numbers of now for the frame, and its one call.
const COPY: usize = 0x22_9B00;
const COPY_CALL: usize = 0x22_99C3;
/// The numbers of now.
const NOW: Range<usize> = 0x0AB4_8D40..0x0AB4_A400;
/// How far behind them their copy is.
pub(super) const TO_THE_COPY: usize = NOW.end - NOW.start;
/// What the engine makes its kinds of clouds by. Nobody writes these anew.
const CLOUDS: Range<usize> = 0x0849_AE00..0x0849_B0C0;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// What a scene tries out. Empty but for tests, which `TRYING` says without the lock.
static TRIED: Mutex<Vec<Tried>> = Mutex::new(Vec::new());
static TRYING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq)]
enum To {
    Is(f32),
    Times(f32),
}

struct Tried {
    at: usize,
    to: To,
    /// What was there: it comes back afterwards where nobody else writes.
    was: f32,
}

/// `0xAB49F74 0`: that number is 0. `0xAB49F74 x0.3`: three tenths of what the engine has. `off`: all are the engine's again.
fn said(value: &str) -> Option<Option<(usize, To)>> {
    if value == "off" {
        return Some(None);
    }
    let (at, to) = value.split_once(' ')?;
    let at = usize::from_str_radix(at.strip_prefix("0x")?, 16).ok()?;
    let (times, to) = to.strip_prefix('x').map_or((false, to), |to| (true, to));
    let to = to.parse().ok().filter(|to: &f32| to.is_finite())?;
    let ours = (NOW.contains(&at) || CLOUDS.contains(&at)) && at.is_multiple_of(4);
    ours.then_some(Some((at, if times { To::Times(to) } else { To::Is(to) })))
}

#[cfg(test)]
pub(crate) fn can_be(value: &str) -> bool {
    said(value).is_some()
}

/// A scene's `set timecycle`.
pub(crate) fn try_out(value: &str) -> Result<(), String> {
    let wanted = said(value).ok_or("it is ADDRESS VALUE, ADDRESS xTIMES or off, as in 0xAB49F74 0")?;
    let base = BASE.load(Acquire);
    if base == 0 {
        return Err("the engine's numbers are not at hand".into());
    }
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    let put_back = |one: &Tried| {
        if CLOUDS.contains(&one.at) {
            // SAFETY: the number that was found there, in the program at `base`.
            unsafe { ((base + one.at) as *mut f32).write_volatile(one.was) };
        }
    };
    match wanted {
        None => tried.drain(..).for_each(|one| put_back(&one)),
        Some((at, to)) => {
            if let Some(i) = tried.iter().position(|one| one.at == at) {
                put_back(&tried.swap_remove(i));
            }
            // SAFETY: one of the engine's numbers in the program at `base`, only read.
            let was = unsafe { ((base + at) as *const f32).read_volatile() };
            tracing::info!("timecycle: +{at:#x} was {was} and is {to:?} from now on");
            tried.push(Tried { at, to, was });
        }
    }
    TRYING.store(!tried.is_empty(), Release);
    Ok(())
}

/// Once a frame, when the numbers are worked out and before anybody reads them.
fn worked_out(_: usize, base: usize) {
    // SAFETY: the engine's numbers in the program at `base`, on the thread that has just written them.
    unsafe {
        super::rain::close_the_sky(base);
        if TRYING.load(Acquire) {
            for one in TRIED.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                let at = (base + one.at) as *mut f32;
                at.write_volatile(match one.to {
                    To::Is(to) => to,
                    To::Times(times) if CLOUDS.contains(&one.at) => one.was * times,
                    To::Times(times) => at.read_volatile() * times,
                });
            }
        }
    }
}

unsafe extern "C" fn before_the_copy(_: *mut Regs) {
    // SAFETY: the numbers belong to this thread until the copy is made, the call that this stands before.
    unsafe { super::wet_ground::raise(BASE.load(Acquire)) };
}

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    BASE.store(base, Release);
    // SAFETY: by contract; both calls are compared with what they should be, and the functions return to them.
    unsafe {
        callhook::redirect_call(base + COPY_CALL, base + COPY, before_the_copy).map_err(|e| format!("the engine: the timecycle at +{COPY_CALL:#x}: {e}"))?;
        larp_loader::call_after(base + WORKED_OUT_CALL, &WORKED_OUT_IS, worked_out, base)
            .map_err(|e| format!("the engine: the timecycle at +{WORKED_OUT_CALL:#x}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_go_where_they_say() {
        assert!(callhook::is_call_to(&[0xE8, 0x38, 0x01, 0x00, 0x00], COPY_CALL, COPY));
        assert!(callhook::is_call_to(&WORKED_OUT_IS, WORKED_OUT_CALL, 0x052A_9590));
        assert_eq!(TO_THE_COPY, 0x16C0);
    }

    #[test]
    fn a_scene_names_a_number_and_what_it_is_to_be() {
        assert_eq!(said("off"), Some(None));
        assert_eq!(said("0xAB49F74 0"), Some(Some((0x0AB4_9F74, To::Is(0.0)))));
        assert_eq!(said("0xab48d40 x0.3"), Some(Some((0x0AB4_8D40, To::Times(0.3)))));
        assert_eq!(said("0x849AE10 -0.1"), Some(Some((0x0849_AE10, To::Is(-0.1)))));
        for wrong in ["", "0xAB49F74", "AB49F74 1", "0xAB49F74 x", "0xAB49F74 nan", "0xAB49F75 1", "0xAB48D3C 1", "0xAB4A400 1", "0xAB49F74 1 2"] {
            assert_eq!(said(wrong), None, "{wrong}");
        }
    }
}
