//! For whoever wants to know what a frame of the game's own waits for: every job of the workers, with the jobs that wait for it, every wait of the
//! engine's threads and every call that ends one, for a number of frames, in a file.
//!
//! `LARP_PC_JOB_TRACE=<file>[,<seconds>[,<frames>]]`: from so many seconds (90) after the world was first drawn, for so many frames (40). Without it
//! nothing here is in the engine. The file is of 64-bit words: [`MAGIC`], the processor's ticks in a second, the program's base, how many threads;
//! then for each thread its number, how many words it wrote, and those. A record of theirs is five words, the first with its kind ([`Kind`]) in the
//! low byte and a number of its own above it; then when it began and ended, and two that go by the kind. A job's has the jobs behind it after that,
//! as many as its number says.
use std::arch::x86_64::_rdtsc;
use std::cell::Cell;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const MAGIC: u64 = u64::from_le_bytes(*b"JOBTRACE");

#[derive(Clone, Copy)]
#[repr(u8)]
enum Kind {
    /// Job, function (as a place in the program); behind it the jobs that wait for this one.
    Job = 1,
    /// Object, who waits (a place in the program); the number is what came of it.
    Wait = 2,
    /// Object, who calls.
    Set = 3,
    /// Object, who calls; the number is how many.
    Release = 4,
    /// Job, nought: it went into a queue, by nobody it had waited for.
    Queued = 5,
    /// Who sleeps; the number is how many milliseconds.
    Sleep = 6,
    /// The number says which ([`Mark`]).
    Mark = 7,
    /// Function (a place in the program), what it is called with: what a job of the engine's graphs or of its loops really does. They have a few
    /// functions between them that call this one.
    Inner = 8,
}

/// What the renderer's hooks say.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum Mark {
    /// The wait before a tick begins.
    Waits = 1,
    /// The tick begins.
    Tick = 2,
    /// It is over.
    Ticked = 3,
}

/// The words a thread has room for.
const ROOM: usize = 1 << 18;

struct Tape {
    thread: u32,
    used: AtomicUsize,
    words: Box<[AtomicU64]>,
}

static TAPES: Mutex<Vec<&'static Tape>> = Mutex::new(Vec::new());
static ON: AtomicBool = AtomicBool::new(false);
static BASE: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static MINE: Cell<Option<&'static Tape>> = const { Cell::new(None) };
}

fn ticks() -> u64 {
    // SAFETY: every processor of this kind has it.
    unsafe { _rdtsc() }
}

fn tape() -> &'static Tape {
    MINE.get().unwrap_or_else(|| {
        // SAFETY: a word that threads share is as large as another. (Asked for as noughts, the memory is the system's own until something is written.)
        let words = unsafe { Box::from_raw(Box::into_raw(vec![0u64; ROOM].into_boxed_slice()) as *mut [AtomicU64]) };
        // SAFETY: asks for the thread's number.
        let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let mine: &'static Tape = Box::leak(Box::new(Tape { thread, used: AtomicUsize::new(0), words }));
        TAPES.lock().unwrap_or_else(PoisonError::into_inner).push(mine);
        MINE.set(Some(mine));
        mine
    })
}

impl Tape {
    /// (Only its own thread writes. What finds no room is left out.)
    fn write(&self, kind: Kind, number: u32, from: u64, to: u64, what: [u64; 2], behind: &[u64]) {
        let at = self.used.load(Relaxed);
        let Some(room) = self.words.get(at..at + 5 + behind.len()) else { return };
        let first = [u64::from(number) << 8 | kind as u64, from, to, what[0], what[1]];
        for (word, is) in room.iter().zip(first.iter().chain(behind)) {
            word.store(*is, Relaxed);
        }
        self.used.store(at + room.len(), Release);
    }
}

fn place(at: usize) -> u64 {
    at.wrapping_sub(BASE.load(Relaxed)) as u64
}

/// What the renderer's hooks come by.
pub(crate) fn mark(mark: Mark) {
    if ON.load(Relaxed) {
        let now = ticks();
        tape().write(Kind::Mark, mark as u32, now, now, [0; 2], &[]);
    }
}

/// A worker runs a job: `mov rcx, rbx; call [rbx]` in the engine.
#[unsafe(naked)]
unsafe extern "system" fn runs() {
    core::arch::naked_asm!("mov rcx, rbx", "jmp {run}", run = sym run)
}

type Run = unsafe extern "system" fn(usize) -> u8;

/// A job begins with its function; how many jobs wait for it stands at +0xA, and they from +0x10 on.
unsafe extern "system" fn run(job: usize) -> u8 {
    // SAFETY: the job the worker took, whose function it would call.
    let function = unsafe { (job as *const usize).read() };
    // SAFETY: as above.
    let run = unsafe { std::mem::transmute::<usize, Run>(function) };
    if !ON.load(Relaxed) {
        // SAFETY: as above.
        return unsafe { run(job) };
    }
    let mut behind = [0u64; 255];
    // SAFETY: as above; it may be gone once it has run.
    let behind = unsafe {
        let count = ((job + 0xA) as *const u8).read() as usize;
        std::ptr::copy_nonoverlapping((job + 0x10) as *const u64, behind.as_mut_ptr(), count);
        &behind[..count]
    };
    let from = ticks();
    // SAFETY: as above.
    let done = unsafe { run(job) };
    tape().write(Kind::Job, behind.len() as u32, from, ticks(), [job as u64, place(function)], behind);
    done
}

/// A node of a graph runs: `and rcx, -16; call [rbx+0x50]`.
#[unsafe(naked)]
unsafe extern "system" fn node_runs() {
    core::arch::naked_asm!("and rcx, -16", "mov r8, [rbx + 0x50]", "jmp {inner}", inner = sym inner)
}
/// A piece of a loop runs: `and rcx, -16; call [rsi+0x30]`.
#[unsafe(naked)]
unsafe extern "system" fn piece_runs() {
    core::arch::naked_asm!("and rcx, -16", "mov r8, [rsi + 0x30]", "jmp {inner}", inner = sym inner)
}
/// Another kind of them: `call [rsi+0xB0]`.
#[unsafe(naked)]
unsafe extern "system" fn part_runs() {
    core::arch::naked_asm!("mov r8, [rsi + 0xB0]", "jmp {inner}", inner = sym inner)
}

unsafe extern "system" fn inner(with: usize, and: usize, function: usize) -> usize {
    // SAFETY: the function the engine would call here, with what it has in the registers for it.
    let it = || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize, usize) -> usize>(function)(with, and) };
    if !ON.load(Relaxed) {
        return it();
    }
    let from = ticks();
    let came = it();
    tape().write(Kind::Inner, 0, from, ticks(), [place(function), with as u64], &[]);
    came
}

type Queue = unsafe extern "system" fn(usize, usize);
static QUEUE: AtomicUsize = AtomicUsize::new(0);

/// A job goes into a queue.
unsafe extern "system" fn queue(queues: usize, job: usize) {
    if ON.load(Relaxed) {
        let now = ticks();
        tape().write(Kind::Queued, 0, now, now, [job as u64, 0], &[]);
    }
    // SAFETY: the function this stands in for, with its arguments.
    unsafe { std::mem::transmute::<usize, Queue>(QUEUE.load(Relaxed))(queues, job) }
}

/// One of the system's functions, by the place the program has its address at, and what stands in for it. The engine jumps to some of them, so who
/// called is on the stack in every case.
struct Imported {
    slot: usize,
    ours: unsafe extern "system" fn(),
    was: AtomicUsize,
}

static IMPORTED: [Imported; 5] = [
    Imported { slot: 0x0679_3B08, ours: releases, was: AtomicUsize::new(0) },
    Imported { slot: 0x0679_3B18, ours: sets, was: AtomicUsize::new(0) },
    Imported { slot: 0x0679_3B20, ours: waits, was: AtomicUsize::new(0) },
    Imported { slot: 0x0679_3B28, ours: waits_ex, was: AtomicUsize::new(0) },
    Imported { slot: 0x0679_3B98, ours: sleeps, was: AtomicUsize::new(0) },
];

#[unsafe(naked)]
unsafe extern "system" fn releases() {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {f}", f = sym release)
}
#[unsafe(naked)]
unsafe extern "system" fn sets() {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {f}", f = sym set)
}
#[unsafe(naked)]
unsafe extern "system" fn waits() {
    core::arch::naked_asm!("mov r8, [rsp]", "jmp {f}", f = sym wait)
}
#[unsafe(naked)]
unsafe extern "system" fn waits_ex() {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {f}", f = sym wait_ex)
}
#[unsafe(naked)]
unsafe extern "system" fn sleeps() {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {f}", f = sym sleep)
}

/// Calls `it`, and writes down what it was and how long it took.
fn timed<T: Copy>(kind: Kind, what: u64, by: usize, number: impl Fn(T) -> u32, it: impl FnOnce() -> T) -> T {
    if !ON.load(Relaxed) {
        return it();
    }
    let from = ticks();
    let came = it();
    let to = ticks();
    // SAFETY: only reads and writes the thread's own last error, which the engine may ask for next.
    let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    tape().write(kind, number(came), from, to, [what, place(by)], &[]);
    // SAFETY: as above.
    unsafe { windows_sys::Win32::Foundation::SetLastError(error) };
    came
}

unsafe extern "system" fn release(object: usize, count: i32, before: *mut i32, by: usize) -> i32 {
    // SAFETY: the function this stands in for, with its arguments (as in those below).
    timed(Kind::Release, object as u64, by, |_| count as u32, || unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, i32, *mut i32) -> i32>(IMPORTED[0].was.load(Relaxed))(object, count, before)
    })
}

unsafe extern "system" fn set(object: usize, by: usize) -> i32 {
    // SAFETY: as above.
    timed(Kind::Set, object as u64, by, |_| 0, || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> i32>(IMPORTED[1].was.load(Relaxed))(object) })
}

unsafe extern "system" fn wait(object: usize, most: u32, by: usize) -> u32 {
    // SAFETY: as above.
    timed(Kind::Wait, object as u64, by, |came| came, || unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, u32) -> u32>(IMPORTED[2].was.load(Relaxed))(object, most)
    })
}

unsafe extern "system" fn wait_ex(object: usize, most: u32, alertable: i32, by: usize) -> u32 {
    // SAFETY: as above.
    timed(Kind::Wait, object as u64, by, |came| came, || unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, u32, i32) -> u32>(IMPORTED[3].was.load(Relaxed))(object, most, alertable)
    })
}

unsafe extern "system" fn sleep(most: u32, by: usize) {
    // SAFETY: as above.
    timed(Kind::Sleep, 0, by, |()| most, || unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(u32)>(IMPORTED[4].was.load(Relaxed))(most) })
}

/// What was asked for.
#[derive(Debug, PartialEq)]
struct Asked {
    file: PathBuf,
    after: Duration,
    frames: u32,
}

fn asked(text: &str) -> Option<Asked> {
    let mut parts = text.split(',').map(str::trim);
    let file = parts.next().filter(|file| !file.is_empty())?.into();
    let mut number = |or: u32| parts.next().map_or(Some(or), |n| n.parse().ok());
    let (after, frames) = (Duration::from_secs(number(90)?.into()), number(40)?);
    (frames > 0 && parts.next().is_none()).then_some(Asked { file, after, frames })
}

struct State {
    asked: Asked,
    /// When the world was first drawn, by both clocks, and the frames written down so far.
    begun: Mutex<Option<(Instant, u64, u32)>>,
}

static STATE: OnceLock<State> = OnceLock::new();

/// A frame of the world's was shown.
pub(crate) fn frame() {
    let Some(state) = STATE.get() else { return };
    let mut begun = state.begun.lock().unwrap_or_else(PoisonError::into_inner);
    let (at, clock, done) = begun.get_or_insert_with(|| (Instant::now(), ticks(), 0));
    if *done > state.asked.frames || at.elapsed() < state.asked.after {
        return;
    }
    // (One more for the frame that is over when it begins.)
    if *done == 0 {
        ON.store(true, Relaxed);
    }
    *done += 1;
    if *done > state.asked.frames {
        ON.store(false, Relaxed);
        let second = (ticks() - *clock) as f64 / at.elapsed().as_secs_f64();
        let file = &state.asked.file;
        let _ = std::thread::Builder::new().name("job trace".into()).spawn(move || {
            // (A record begun before the end is written after it.)
            std::thread::sleep(Duration::from_millis(500));
            let tapes = TAPES.lock().unwrap_or_else(PoisonError::into_inner);
            match written(file, second as u64, &tapes) {
                Ok(words) => tracing::info!("the engine: its jobs and waits, {words} words of {} threads, are in {}", tapes.len(), file.display()),
                Err(e) => tracing::warn!("the engine: its jobs and waits cannot be written to {}: {e}", file.display()),
            }
        });
    }
}

fn written(file: &std::path::Path, second: u64, tapes: &[&Tape]) -> std::io::Result<usize> {
    let mut out = std::io::BufWriter::new(std::fs::File::create(file)?);
    let mut all = 0;
    for word in [MAGIC, second, BASE.load(Relaxed) as u64, tapes.len() as u64] {
        out.write_all(&word.to_le_bytes())?;
    }
    for tape in tapes {
        let used = tape.used.load(Acquire);
        for word in [u64::from(tape.thread), used as u64].into_iter().chain(tape.words[..used].iter().map(|word| word.load(Relaxed))) {
            out.write_all(&word.to_le_bytes())?;
        }
        all += used;
    }
    out.flush()?;
    Ok(all)
}

/// Where a job, or the function behind one, is run: the bytes there, and what is called instead.
const RUNS: [(usize, &[u8], unsafe extern "system" fn()); 5] = [
    (0x0221_C297, &[0x48, 0x89, 0xD9, 0xFF, 0x13], runs),
    (0x0006_3E71, &[0x48, 0x83, 0xE1, 0xF0, 0xFF, 0x53, 0x50], node_runs),
    (0x0257_0357, &[0x48, 0x83, 0xE1, 0xF0, 0xFF, 0x56, 0x30], piece_runs),
    (0x0256_FB7D, &[0xFF, 0x96, 0xB0, 0, 0, 0], part_runs),
    (0x0256_FBD9, &[0xFF, 0x96, 0xB0, 0, 0, 0], part_runs),
];
/// Where a job goes into a queue without another before it: calls of one function.
const QUEUES: [(usize, [u8; 5]); 3] = [(0x04DA_415C, [0xE8, 0x3F, 0, 0, 0]), (0x050F_6BE1, [0xE8, 0xBA, 0xD5, 0xCA, 0xFF]), (0x0527_1933, [0xE8, 0x68, 0x28, 0xB3, 0xFF])];
const QUEUES_TO: usize = 0x04DA_41A0;

/// # Safety
/// See [`super::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    let Ok(text) = std::env::var("LARP_PC_JOB_TRACE") else { return Ok(()) };
    let Some(asked) = asked(&text) else {
        tracing::warn!("the engine: LARP_PC_JOB_TRACE={text} says nothing: file[,seconds[,frames]]");
        return Ok(());
    };
    BASE.store(base, Relaxed);
    QUEUE.store(base + QUEUES_TO, Relaxed);
    let failed = |at: usize, e: larp_loader::DetourError| format!("the engine: its jobs at +{at:#x}: {e}");
    // SAFETY: by contract; the bytes are compared, and ours take and give what the engine's do. The addresses are the program's own of the system's.
    unsafe {
        for (at, is, ours) in RUNS {
            larp_loader::call_instead(base + at, is, ours as usize).map_err(|e| failed(at, e))?;
        }
        for (at, is) in &QUEUES {
            larp_loader::call_site(base + at, is, queue as *const () as usize).map_err(|e| failed(*at, e))?;
        }
        for import in &IMPORTED {
            let was = crate::title::get::<usize>(base + import.slot);
            if was < 1 << 32 {
                return Err(format!("the engine: at +{:#x} there is no function of the system's yet ({was:#x})", import.slot));
            }
            import.was.store(was, Relaxed);
            larp_loader::patch(base + import.slot, &was.to_le_bytes(), &(import.ours as usize).to_le_bytes()).map_err(|e| failed(import.slot, e))?;
        }
    }
    tracing::info!("the engine: its jobs and waits are written down: {asked:?}");
    let _ = STATE.set(State { asked, begun: Mutex::new(None) });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_asked() {
        let of = |file: &str, seconds, frames| Some(Asked { file: file.into(), after: Duration::from_secs(seconds), frames });
        assert_eq!(asked(r"C:\a\b.bin"), of(r"C:\a\b.bin", 90, 40));
        assert_eq!(asked("b.bin, 20"), of("b.bin", 20, 40));
        assert_eq!(asked("b.bin,20,5"), of("b.bin", 20, 5));
        for not in ["", ",3", "b,x", "b,1,0", "b,1,2,3"] {
            assert_eq!(asked(not), None, "{not}");
        }
    }

    #[test]
    fn the_calls_go_to_the_queues() {
        for (at, is) in QUEUES {
            let away = i32::from_le_bytes(is[1..].try_into().unwrap());
            assert_eq!((is[0], (at + 5).wrapping_add_signed(away as isize)), (0xE8, QUEUES_TO));
        }
    }

    #[test]
    fn a_record_that_finds_no_room_is_left_out() {
        let tape = Tape { thread: 1, used: AtomicUsize::new(0), words: (0..12).map(|_| AtomicU64::new(0)).collect() };
        tape.write(Kind::Job, 2, 10, 20, [30, 40], &[50, 60]);
        tape.write(Kind::Job, 1, 1, 2, [3, 4], &[5]);
        tape.write(Kind::Set, 0, 1, 2, [3, 4], &[]);
        let words: Vec<u64> = tape.words.iter().map(|word| word.load(Relaxed)).collect();
        assert_eq!(words, [2 << 8 | 1, 10, 20, 30, 40, 50, 60, 3, 1, 2, 3, 4]);
        assert_eq!(tape.used.load(Relaxed), 12);
    }

    /// A job as the engine has it, run as the engine does: with the job in `rbx`.
    #[test]
    fn a_job_runs_and_is_written_down() {
        unsafe extern "system" fn job(job: usize) -> u8 {
            unsafe { ((job + 8) as *mut u8).write(9) };
            7
        }
        let mut one = [job as *const () as usize, 0x2_0000, 0x111, 0x222];
        let at = one.as_mut_ptr() as usize;
        ON.store(true, Relaxed);
        let done: u8;
        // SAFETY: calls as the engine's worker does, with the stack as a function wants it.
        unsafe {
            std::arch::asm!("push rbx", "mov rbx, r12", "mov r12, rsp", "and rsp, -16", "sub rsp, 32", "call {f}", "mov rsp, r12", "pop rbx",
                f = sym runs, inout("r12") at => _, out("al") done, clobber_abi("system"));
        }
        ON.store(false, Relaxed);
        assert_eq!((done, one[1] & 0xFF), (7, 9));
        let tape = tape();
        let words: Vec<u64> = tape.words[..tape.used.load(Relaxed)].iter().map(|word| word.load(Relaxed)).collect();
        assert_eq!((words.len(), words[0], words[3], &words[5..]), (7, 2 << 8 | 1, at as u64, &[0x111, 0x222][..]));
        assert!(words[1] <= words[2]);
    }
}
