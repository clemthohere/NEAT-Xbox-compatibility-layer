//! Reflex: the input of a frame is read as late as it can be. The wait that takes is this renderer's own ([`super::tickpace`]), timed from the
//! engine's threads and the card; or it is that of NVIDIA's low latency mode, called through NVAPI (`nvapi64.dll`).
//!
//! The driver's costs frames: it starts a tick for when the card has finished the frame before, and this engine gives the card its lists all through
//! a frame. So it is only asked where NVIDIA's frame generation makes frames, whose pace is made for it, or by name (`LARP_REFLEX_PACE=driver`);
//! see [`title_paces`]. While it is not, its mode is given as off (left on without its sleep, it holds frames back inside the present
//! instead), and the markers go on, for whoever measures with them. What follows is about the driver's.
//!
//! The driver holds the engine's update thread at the start of a game tick until the card can
//! take the frame that tick makes, so the frame's input is read as late as it can be and no frame
//! waits in a queue behind another. The driver needs three things: the mode itself
//! (`NvAPI_D3D_SetSleepMode`: off, on, or on with boost, which also holds the card at its highest
//! clock), a sleep just before a frame's simulation (`NvAPI_D3D_Sleep`), and markers that say
//! where a frame's simulation, its submission and its present begin and end, each with the
//! frame's number (`NvAPI_D3D_SetLatencyMarker`). Ported from the old renderer's
//! `larp_gpu::reflex` (which also routed Reflex through Streamline for frame generation; that
//! routing is here too, for Skodar: see below).
//!
//! Where Hustler stands for those in the old renderer:
//!
//! * The sleep and the simulation markers stand around the engine's in-game tick
//!   (`frame_game_state_ingame_tick_q`, `larp_game::hooks::Hooks::ingame_tick`), hooked in
//!   [`super::hooks`]: the tick reads the pads, updates the game and builds the frame's draws.
//! * The submission marker stands where command lists go to the card
//!   (`Submission::flush` in [`super::submit`], the one place ours execute), once for a frame:
//!   the first flush opens it, the present closes it, as the old renderer's `submit_begin` /
//!   `present_begin` did. Hustler has no single submit thread or origin event to hang it on, so
//!   one submission is open at a time: a frame whose lists are flushed while the frame before
//!   still awaits its present misses its `SubmitStart`, and its present carries its own number.
//! * The present markers stand around the swap chain's present in [`super::screen`].
//!
//! A frame's number comes from [`super::frames`]: the count of frames begun (`frames::now`),
//! or, before the first of those, the next present (`frames::so_far` + 1), so it is never 0
//! (the driver takes 0 as none). The tick's number is kept for the submission and present that
//! follow it on their own threads. Two ticks with no frame begun between them share a number;
//! the old renderer's frame-number queue through the heaps' flip and the frame token is not
//! ported, and neither are its PCL latency polling and ETW ping, which the mode itself does not
//! need. Reflex is not Hustler's frame-rate cap either (`minimum_interval_us` stays 0):
//! [`super::pace`] already caps frames, and the driver's sleep only defers a tick.
//!
//! NVAPI is the driver's own library on Windows, loaded from `System32` only, and only where
//! the host device is sure to be there: not loaded at all while the mode is off, and loaded
//! once, after the card's device is made ([`arm`]). Where it or the mode is refused the game
//! runs without Reflex: that is logged once and everything here goes quiet. A mode chosen
//! while the game runs is given to the driver at once where the device is there (the sleep
//! mode can be re-set); before that it waits for [`arm`].
//!
//! With Skodar's Streamline frame generation in ([`super::skodar`]), NVAPI Reflex never
//! loads: Streamline owns pacing at the swap chain, and the two would fight over the same
//! sleep. [`arm`] and [`set_value`] then give the mode asked for to Streamline instead
//! ([`super::skodar::reflex_mode`]), said once, and the tick, submission and present below
//! drive its sleep and markers through it ([`super::skodar::reflex_sleep`] /
//! [`super::skodar::reflex_marker`]): the sleep only while the mode is on, the markers
//! whenever Streamline's Reflex took the mode. The NVAPI path below is untouched while
//! Skodar is not in.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering::{AcqRel, Relaxed}};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{Interface as _, s, w};

/// `NvAPI_D3D_SetSleepMode`, `NvAPI_D3D_Sleep` and `NvAPI_D3D_SetLatencyMarker`, by their numbers
/// for `nvapi_QueryInterface`; `NvAPI_Initialize` first, as NVAPI asks.
const SET_SLEEP_MODE: u32 = 0xAC1C_A9E0;
const SLEEP: u32 = 0x852C_D1D2;
const SET_LATENCY_MARKER: u32 = 0xD998_4C05;
const INITIALIZE: u32 = 0x0150_E828;

/// `NV_SET_SLEEP_MODE_PARAMS_V1`.
#[repr(C)]
struct SleepMode {
    version: u32,
    low_latency: u8,
    boost: u8,
    /// The shortest frame the driver's sleep allows, 0 for no limit (see the module's).
    minimum_interval_us: u32,
    use_markers: u8,
    use_min_queue_time: u8,
    reserved: [u8; 30],
}

/// `NV_LATENCY_MARKER_PARAMS_V1`.
#[repr(C)]
struct Marker {
    version: u32,
    frame: u64,
    kind: u32,
    reserved0: u64,
    reserved: [u8; 56],
}

const _: () = assert!(size_of::<SleepMode>() == 44 && size_of::<Marker>() == 88);

/// A structure's version word: its size, and version 1 above it.
const fn version<T>() -> u32 {
    size_of::<T>() as u32 | 1 << 16
}

/// `NV_LATENCY_MARKER_TYPE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Kind {
    SimulationStart = 0,
    SimulationEnd = 1,
    SubmitStart = 2,
    SubmitEnd = 3,
    PresentStart = 4,
    PresentEnd = 5,
}

/// What the driver's low latency mode is asked to be, as the `reflex` setting's choices say:
/// 0 off, 1 on, 2 on with boost. Nothing set is the layer's default (`larp_game` says "on").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Mode {
    Off = 0,
    On = 1,
    Boost = 2,
}

impl Mode {
    fn from_value(value: Option<f64>) -> Mode {
        match value {
            None => Mode::On,
            Some(v) if v < 0.5 => Mode::Off,
            Some(v) if v < 1.5 => Mode::On,
            Some(_) => Mode::Boost,
        }
    }

    fn from_repr(mode: u8) -> Mode {
        match mode {
            0 => Mode::Off,
            2 => Mode::Boost,
            _ => Mode::On,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::On => "on",
            Mode::Boost => "boost",
        }
    }

    const fn on(self) -> bool {
        !matches!(self, Mode::Off)
    }
}

/// The sleep mode `mode` asks the driver for. The markers are used, so the driver is told;
/// the frame interval is none (see the module's).
fn sleep_mode(mode: Mode) -> SleepMode {
    SleepMode {
        version: version::<SleepMode>(),
        low_latency: u8::from(mode.on()),
        boost: u8::from(mode == Mode::Boost),
        minimum_interval_us: 0,
        use_markers: u8::from(mode.on()),
        use_min_queue_time: 0,
        reserved: [0; 30],
    }
}

type SetSleepModeFn = unsafe extern "C" fn(*mut c_void, *mut SleepMode) -> i32;
type SleepFn = unsafe extern "C" fn(*mut c_void) -> i32;
type MarkerFn = unsafe extern "C" fn(*mut c_void, *mut Marker) -> i32;

/// NVAPI's calls and the device they are made on (the card's, which lives for good).
struct Api {
    device: usize,
    set_sleep_mode: SetSleepModeFn,
    sleep: SleepFn,
    marker: MarkerFn,
}

/// Loads NVAPI from `System32` and finds the three functions. `device` is the host device,
/// kept as NVAPI takes it.
fn load(device: usize) -> Result<Api, String> {
    // SAFETY: the driver's library from Windows' folder, for good; what is queried has the
    // signatures used below (`nvapi.h`), and null answers are refused before they are called.
    unsafe {
        let library = LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| format!("nvapi64.dll: {e}"))?;
        let query_raw = GetProcAddress(library, s!("nvapi_QueryInterface")).ok_or("nvapi64.dll has no nvapi_QueryInterface")?;
        let query: unsafe extern "C" fn(u32) -> *const c_void =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn(u32) -> *const c_void>(query_raw);
        let find = |id: u32, name: &str| -> Result<*const c_void, String> {
            let at = query(id);
            if at.is_null() { Err(format!("NVAPI has no {name}")) } else { Ok(at) }
        };
        let begin: unsafe extern "C" fn() -> i32 = std::mem::transmute(find(INITIALIZE, "NvAPI_Initialize")?);
        let status = begin();
        if status != 0 {
            return Err(format!("NvAPI_Initialize: status {status}"));
        }
        Ok(Api {
            device,
            set_sleep_mode: std::mem::transmute::<*const c_void, SetSleepModeFn>(find(SET_SLEEP_MODE, "NvAPI_D3D_SetSleepMode")?),
            sleep: std::mem::transmute::<*const c_void, SleepFn>(find(SLEEP, "NvAPI_D3D_Sleep")?),
            marker: std::mem::transmute::<*const c_void, MarkerFn>(find(SET_LATENCY_MARKER, "NvAPI_D3D_SetLatencyMarker")?),
        })
    }
}

/// NVAPI, once loaded where it could be; the load is tried once for good.
static API: OnceLock<Result<Api, String>> = OnceLock::new();
/// The mode asked for, and the one last given to the driver (`u8::MAX`: none yet).
static WANTED: AtomicU8 = AtomicU8::new(Mode::On as u8);
/// (As [`both`] has it, like the next but one.)
static GIVEN: AtomicU8 = AtomicU8::new(u8::MAX);
/// Whether the driver has the mode on: the gate every sleep and marker stands behind, so
/// while Reflex is off (or was refused) their callers pay one load of one word.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The mode last given to Streamline's Reflex (Skodar), and whether it took it.
static STREAMLINE_GIVEN: AtomicU8 = AtomicU8::new(u8::MAX);
static STREAMLINE_ACTIVE: AtomicBool = AtomicBool::new(false);
/// One thread at a time gives a mode to the driver.
static APPLY: Mutex<()> = Mutex::new(());
/// Said once, of the load failing.
static SAID_UNAVAILABLE: AtomicBool = AtomicBool::new(false);

fn wanted() -> Mode {
    Mode::from_repr(WANTED.load(Relaxed))
}

/// Whether Reflex is asked for, whoever then paces.
pub(super) fn asked_for() -> bool {
    wanted().on()
}

/// Whether the wait before a tick is [`super::tickpace`]'s and not the driver's: while Reflex is asked for, unless NVIDIA's frame generation makes
/// frames, or the driver's was asked for by name. (Intel's has a wait of its own at the present, where no input is read. This one goes with it.)
pub(super) fn title_paces() -> bool {
    use super::skodar;
    asked_for() && super::tickpace::by_title() && !(skodar::reflex_ready() && skodar::asked() && skodar::wanted_count() > 0)
}

/// What the driver is told while `mode` is asked for.
fn drivers(mode: Mode) -> Mode {
    if title_paces() { Mode::Off } else { mode }
}

/// A mode that was asked for, and what the driver was told, in one.
fn both(mode: Mode, driver: Mode) -> u8 {
    mode as u8 | (driver as u8) << 4
}

/// Who holds a tick back, for the log.
fn who(driver: Mode) -> &'static str {
    if driver.on() { "the update thread sleeps before each game tick for as long as the driver says" } else { "the wait before each game tick is timed from the engine's threads and the card" }
}

fn api() -> Option<&'static Api> {
    if ACTIVE.load(Relaxed) { API.get()?.as_ref().ok() } else { None }
}

/// Which Reflex backend a sleep or marker goes through: NVAPI's, or, while
/// Skodar's Streamline is in and took the mode ([`give_streamline`]), its.
#[derive(Clone, Copy)]
enum Backend {
    Nvapi(&'static Api),
    Streamline,
}

fn backend() -> Option<Backend> {
    if super::skodar::reflex_ready() && STREAMLINE_ACTIVE.load(Relaxed) {
        Some(Backend::Streamline)
    } else {
        api().map(Backend::Nvapi)
    }
}

/// Said once, of Skodar's Streamline owning pacing instead.
static SAID_SKODAR: AtomicBool = AtomicBool::new(false);

/// With Skodar's Streamline in, NVAPI Reflex is deferred: said once here, and
/// true. Streamline is in once its feature functions are fetched at the
/// device ([`super::skodar::device_made`]), which is before [`arm`] is called
/// from there; before the device, this is false and the mode waits.
fn skodar_deferred() -> bool {
    if !super::skodar::reflex_ready() {
        return false;
    }
    if !SAID_SKODAR.swap(true, Relaxed) {
        tracing::info!("Reflex: Skodar (Streamline) is in, so Streamline owns pacing; NVAPI Reflex is deferred and not loaded");
    }
    true
}

/// Gives `mode` to Streamline's Reflex (Skodar in), one thread at a time, as
/// [`apply`] gives it to NVAPI. Streamline took it or refused it is kept in
/// `STREAMLINE_ACTIVE`; a refusal leaves the tick's sleep and markers undriven.
fn give_streamline(mode: Mode) {
    let _held = APPLY.lock().unwrap_or_else(PoisonError::into_inner);
    let driver = drivers(mode);
    if STREAMLINE_GIVEN.load(Relaxed) == both(mode, driver) && STREAMLINE_ACTIVE.load(Relaxed) {
        return;
    }
    let code = super::skodar::reflex_mode(driver as u32);
    STREAMLINE_GIVEN.store(both(mode, driver), Relaxed);
    STREAMLINE_ACTIVE.store(code == 0, Relaxed);
    if code == 0 {
        if mode.on() {
            tracing::info!(mode = mode.name(), driver = driver.name(), "Reflex: on, with Streamline (Skodar) in; {}, and the tick stamps its markers", who(driver));
        }
    } else {
        tracing::warn!(code, "Reflex: Streamline refused the mode; no sleep and no markers through it");
    }
}

/// Asks for the mode `value` says (see [`Mode`]), from any thread at any time. Where the
/// card's device is there the driver hears of it at once; before that [`arm`] gives it.
/// With Skodar in, the mode is remembered and NVAPI is not touched (see the module's).
pub(crate) fn set_value(value: Option<f64>) {
    let mode = Mode::from_value(value);
    WANTED.store(mode as u8, Relaxed);
    if skodar_deferred() {
        give_streamline(mode);
        return;
    }
    apply(mode);
}

/// The card's device is made: give the mode asked for to the driver, once. Only called from
/// there, where a device is sure to be. With Skodar in, deferred instead (see the module's).
pub(crate) fn arm() {
    if skodar_deferred() {
        give_streamline(wanted());
        return;
    }
    apply(wanted());
}

/// Re-gives the mode asked for, as [`apply`] gives it now: the frame
/// generator changed, and with XeSS FG in it rests (see [`apply`]); with
/// Skodar's Streamline in, who paces may be another now ([`title_paces`]).
pub(crate) fn rest() {
    arm();
}

/// Gives `mode` to the driver, as far as what is there allows. Nothing here may fail the game:
/// a driver without NVAPI, or one that refuses a call, leaves Reflex off.
fn apply(mode: Mode) {
    // (Intel's XeSS FG has a wait of its own through XeLL, and both would be in each other's way.)
    let mode = if super::xess::generating() { Mode::Off } else { mode };
    if skodar_deferred() {
        return;
    }
    let _held = APPLY.lock().unwrap_or_else(PoisonError::into_inner);
    if !mode.on() {
        // (Off is given only where NVAPI was loaded for an on: it is not loaded for an off.)
        let was = ACTIVE.swap(false, Relaxed);
        GIVEN.store(Mode::Off as u8, Relaxed);
        SLEEP_REFUSALS.store(0, Relaxed);
        TICK.store(0, Relaxed);
        SIM_OPEN.store(0, Relaxed);
        SUBMIT_OPEN.store(0, Relaxed);
        if let Some(Ok(api)) = API.get() {
            send_sleep_mode(api, mode);
            if was {
                tracing::info!("Reflex: low latency mode off");
            }
        }
        return;
    }
    let driver = drivers(mode);
    if GIVEN.load(Relaxed) == both(mode, driver) && ACTIVE.load(Relaxed) {
        return;
    }
    // (No device yet: the mode waits in `WANTED` for `arm`.)
    let Some(card) = super::card::get() else { return };
    let device = card.device.as_raw() as usize;
    match API.get_or_init(|| load(device)) {
        Err(why) => {
            GIVEN.store(both(mode, driver), Relaxed);
            if !SAID_UNAVAILABLE.swap(true, Relaxed) {
                let without = if driver.on() { "the game runs without it" } else { who(driver) };
                tracing::info!("Reflex: the driver's is not available ({why}); {without}");
            }
        }
        Ok(api) => {
            let status = send_sleep_mode(api, driver);
            GIVEN.store(both(mode, driver), Relaxed);
            if status == 0 {
                ACTIVE.store(true, Relaxed);
                SLEEP_REFUSALS.store(0, Relaxed);
                tracing::info!(mode = mode.name(), driver = driver.name(), "Reflex: low latency mode on; {}", who(driver));
            } else {
                ACTIVE.store(false, Relaxed);
            }
        }
    }
}

/// `NvAPI_D3D_SetSleepMode` for `mode` on the device. A refusal is said once per answer.
fn send_sleep_mode(api: &Api, mode: Mode) -> i32 {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let mut params = sleep_mode(mode);
    // SAFETY: the host device, which lives for good, and a structure of the version it names.
    // The mode is the device's: a swap chain made later takes it.
    let status = unsafe { (api.set_sleep_mode)(api.device as *mut c_void, &mut params) };
    note_refused("NvAPI_D3D_SetSleepMode", status, &SAID);
    status
}

/// A refusal, said in the log once for each answer it has.
fn note_refused(call: &'static str, status: i32, said: &AtomicI32) {
    if status != 0 && said.swap(status, Relaxed) != status {
        tracing::warn!(call, status, "Reflex: NVAPI refused a call (NvAPI_Status)");
    }
}

/// Stamps a marker of `kind` on `frame`, through `backend`.
fn mark(backend: Backend, frame: u64, kind: Kind) {
    if frame == 0 {
        return;
    }
    match backend {
        Backend::Nvapi(api) => {
            static SAID: AtomicI32 = AtomicI32::new(0);
            let mut marker = Marker { version: version::<Marker>(), frame, kind: kind as u32, reserved0: 0, reserved: [0; 56] };
            // SAFETY: the host device and a structure of the version it names.
            let status = unsafe { (api.marker)(api.device as *mut c_void, &mut marker) };
            note_refused("NvAPI_D3D_SetLatencyMarker", status, &SAID);
        }
        Backend::Streamline => {
            static SAID: AtomicI32 = AtomicI32::new(0);
            let status = super::skodar::reflex_marker(kind as u32, frame);
            note_refused("slPCLSetMarker", status, &SAID);
        }
    }
}

/// A frame's number, from [`super::frames`]: the frame begun now, or before the first one the
/// next present. Never 0.
fn frame_number() -> u64 {
    let begun = super::frames::now();
    if begun != 0 { begun } else { super::frames::so_far().saturating_add(1) }
}

/// The frame of the last tick (kept after it, for the submission and present of it, which
/// follow on other threads), the one whose simulation is still open, and the one whose
/// submission is open (0: none of either).
static TICK: AtomicU64 = AtomicU64::new(0);
static SIM_OPEN: AtomicU64 = AtomicU64::new(0);
static SUBMIT_OPEN: AtomicU64 = AtomicU64::new(0);

/// How many sleeps in a row the driver may refuse before Reflex gives up for this run (until
/// the mode is chosen again, which re-arms it). A driver that will not sleep will not pace a
/// frame either, and calling it fails every tick for nothing.
const SLEEP_REFUSALS_TO_LATCH: u32 = 3;
static SLEEP_REFUSALS: AtomicU32 = AtomicU32::new(0);

/// The engine's update thread is about to run a game tick: the wait before it, ours or the
/// driver's, then the simulation of a new frame begins.
pub(crate) fn tick_begin() {
    let ours = title_paces();
    if ours {
        super::tickpace::wait();
    }
    let before = Instant::now();
    let slept = || {
        if !ours {
            super::tickpace::driver_waited(before.elapsed());
        }
    };
    let Some(backend) = backend() else {
        TICK.store(0, Relaxed);
        SIM_OPEN.store(0, Relaxed);
        return slept();
    };
    let frame = match backend {
        _ if ours => frame_number(),
        // (Numbered first: Streamline's sleep is for the frame about to begin, and takes
        // that frame's token. The sleep only while the mode is on.)
        Backend::Streamline => {
            let frame = frame_number();
            if wanted().on() {
                let _ = super::skodar::reflex_sleep(frame);
            }
            frame
        }
        Backend::Nvapi(api) => {
            static SAID: AtomicI32 = AtomicI32::new(0);
            // SAFETY: the host device.
            let status = unsafe { (api.sleep)(api.device as *mut c_void) };
            if status == 0 {
                SLEEP_REFUSALS.store(0, Relaxed);
            } else {
                note_refused("NvAPI_D3D_Sleep", status, &SAID);
                if SLEEP_REFUSALS.fetch_add(1, Relaxed) + 1 >= SLEEP_REFUSALS_TO_LATCH {
                    ACTIVE.store(false, Relaxed);
                    TICK.store(0, Relaxed);
                    SIM_OPEN.store(0, Relaxed);
                    SUBMIT_OPEN.store(0, Relaxed);
                    tracing::warn!("Reflex: NvAPI_D3D_Sleep refused {SLEEP_REFUSALS_TO_LATCH} times in a row; Reflex is off until the mode is chosen again. The game runs without it");
                    return;
                }
            }
            frame_number()
        }
    };
    slept();
    TICK.store(frame, Relaxed);
    SIM_OPEN.store(frame, Relaxed);
    mark(backend, frame, Kind::SimulationStart);
}

/// The game tick [`tick_begin`] opened has returned. The tick's number stays in [`TICK`] for
/// the submission and present that follow; only its open simulation ends here.
pub(crate) fn tick_end() {
    let frame = SIM_OPEN.swap(0, Relaxed);
    if frame != 0 && let Some(backend) = backend() {
        mark(backend, frame, Kind::SimulationEnd);
    }
}

/// Our lists are about to go to the card ([`super::submit`]): the first flush of a frame
/// opens its submission. Later flushes of the frame (other queues, other batches) do not
/// stamp it again.
pub(crate) fn submit_begin() {
    let Some(backend) = backend() else { return };
    let tick = TICK.load(Relaxed);
    let frame = if tick != 0 { tick } else { frame_number() };
    if SUBMIT_OPEN.compare_exchange(0, frame, AcqRel, Relaxed).is_ok() {
        mark(backend, frame, Kind::SubmitStart);
    }
}

/// The picture is about to be presented ([`super::screen`]): its submission ends and its
/// present begins, with the frame the submission opened (or the tick's, or a number of the
/// counters' own where no tick built the frame). The frame, for [`present_end`]; 0 without
/// the mode.
pub(crate) fn present_begin() -> u64 {
    let Some(backend) = backend() else { return 0 };
    let open = SUBMIT_OPEN.swap(0, AcqRel);
    let tick = TICK.load(Relaxed);
    let frame = if open != 0 { open } else if tick != 0 { tick } else { frame_number() };
    if open == frame {
        mark(backend, frame, Kind::SubmitEnd);
    }
    mark(backend, frame, Kind::PresentStart);
    frame
}

/// The present [`present_begin`] opened has been made.
pub(crate) fn present_end(frame: u64) {
    if frame != 0 && let Some(backend) = backend() {
        mark(backend, frame, Kind::PresentEnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflex_modes_follow_the_settings_choices_and_their_default() {
        assert_eq!(Mode::from_value(None), Mode::On);
        assert_eq!(Mode::from_value(Some(0.0)), Mode::Off);
        assert_eq!(Mode::from_value(Some(1.0)), Mode::On);
        assert_eq!(Mode::from_value(Some(2.0)), Mode::Boost);
        assert_eq!(Mode::from_value(Some(99.0)), Mode::Boost);
        assert_eq!((Mode::Off.name(), Mode::On.name(), Mode::Boost.name()), ("off", "on", "boost"));
    }

    #[test]
    fn a_mode_and_who_paces_are_given_anew_when_either_changes() {
        let all = [Mode::Off, Mode::On, Mode::Boost];
        let mut seen: Vec<_> = all.iter().flat_map(|&m| all.map(|d| both(m, d))).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 9);
        assert!(!seen.contains(&u8::MAX));
    }

    #[test]
    fn reflex_sleep_modes_carry_nvapiss_versions_and_flags() {
        for (mode, low_latency, boost) in [(Mode::Off, 0, 0), (Mode::On, 1, 0), (Mode::Boost, 1, 1)] {
            let params = sleep_mode(mode);
            assert_eq!((params.version, params.low_latency, params.boost), (44 | 1 << 16, low_latency, boost), "{mode:?}");
            assert_eq!((params.minimum_interval_us, params.use_min_queue_time), (0, 0));
            assert_eq!(params.use_markers, low_latency);
            assert_eq!(params.reserved, [0; 30]);
        }
        assert_eq!(version::<Marker>(), 88 | 1 << 16);
        assert_eq!(
            (
                Kind::SimulationStart as u32,
                Kind::SimulationEnd as u32,
                Kind::SubmitStart as u32,
                Kind::SubmitEnd as u32,
                Kind::PresentStart as u32,
                Kind::PresentEnd as u32,
            ),
            (0, 1, 2, 3, 4, 5)
        );
    }

    #[test]
    fn reflex_frame_numbers_come_from_the_frames_counters_and_are_never_none() {
        assert_ne!(frame_number(), 0);
        assert!(frame_number() > super::super::frames::so_far() || frame_number() == super::super::frames::now());
    }

    #[test]
    fn reflex_stays_quiet_while_there_is_no_api() {
        // (No card is made in the tests, so no mode can be given to a driver: every entry
        // point is a no-op and the game would run as it does without Reflex.)
        for value in [None, Some(0.0), Some(1.0), Some(2.0)] {
            set_value(value);
            tick_begin();
            tick_end();
            submit_begin();
            assert_eq!(present_begin(), 0);
            present_end(0);
            present_end(41);
        }
        set_value(None);
    }
}
