//! Lists written by two threads, one behind the other.
//!
//! The frame's recording is over when its longest job is, the lighting's, and more than half of that job's time was the driver's: 6.8 of 12.2 ms went into
//! the calls that fill the list. None of them has an answer. So in a long job the recorder puts its calls on a tape and goes on, and a thread
//! of ours plays them into the list: the same calls in the same order, one thread to a list.
//!
//! A recorder has a [`List`], which looks like the API's. What it is told goes on the tape, if there is one; whoever needs the API's list itself gets it
//! by dereferencing, as soon as all that was told before is in it. When a recorder ends its list, the list gets its place in the engine's order at once
//! ([`Later`]), and whoever hands it to the card waits until it is played.
//!
//! What a call names has to be there until the card is through with the list, and the list is on its way only when it is played: so whatever is kept for the card's
//! sake is kept for the tape's as well. What the API reads only during the call is copied onto the tape. Descriptors of targets are neither:
//! [`caught_up`].
//!
//! `LARP_PC_RENDER_TAPE=0`: whoever records a job makes the calls (and the driver is asked anew how big each structure for rays gets), as before there was
//! this. `=2`: every list goes over a tape, however short its job, for tests. While something looks at the calls themselves ([`crash`], [`clock`],
//! [`listing`], [`slow`]) no list does.
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::mem::{MaybeUninit, align_of, size_of};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*, fence};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{
    GetCurrentThread, INFINITE, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL, WaitOnAddress, WakeByAddressSingle,
};
use windows::core::Interface;

use super::recorder::Open;
use super::slow::{self, On};
use super::submit::lock;
use super::{clock, crash, listing};
use crate::engine::order;

/// So many lists are played at the same time at the most. (Three or four jobs of a frame are long, and a job begins its next list while the last one is
/// still played.)
const PLAYERS: usize = 6;
/// A PC with fewer processors has none to spare.
const PROCESSORS: usize = 12;
/// A job that takes so many microseconds is worth it.
const LONG: u32 = 2_000;
/// The words of a tape: some five hundred draws. And of the longest entry that goes there.
const WORDS: usize = 1 << 16;
const MASK: u64 = WORDS as u64 - 1;
const LONGEST: usize = WORDS / 4;
/// How often a player looks for more before it goes to sleep: some fifty microseconds.
const LOOKS: u32 = 4_000;

type Api = ID3D12GraphicsCommandList7;
/// What plays an entry: where its bytes are, how many things follow them, and the list it goes to.
type Play = unsafe fn(*const u64, usize, &mut Option<Api>);

// ---------------------------------------------------------------------------
// A list somebody still writes.
// ---------------------------------------------------------------------------

/// A list with a place in the engine's order that is not written to its end yet.
pub(crate) struct Later {
    state: Mutex<State>,
    over: Condvar,
}

enum State {
    Writing,
    Written(Result<Open, Open>),
    Taken,
}

impl Later {
    pub(super) fn new() -> Arc<Later> {
        Arc::new(Later { state: Mutex::new(State::Writing), over: Condvar::new() })
    }

    pub(super) fn is(&self, written: Result<Open, Open>) {
        *lock(&self.state) = State::Written(written);
        self.over.notify_all();
    }

    /// The list, as soon as it is written; as an error if it cannot run. (None: somebody had it.)
    pub(crate) fn take(&self) -> Option<Result<Open, Open>> {
        let mut state = lock(&self.state);
        if matches!(*state, State::Writing) {
            let since = Instant::now();
            while matches!(*state, State::Writing) {
                state = self.over.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            QUEUES[0].fetch_add(1, Relaxed);
            QUEUES[1].fetch_add(since.elapsed().as_micros() as u64, Relaxed);
            slow::spent(On::Tapes, since.elapsed());
        }
        match std::mem::replace(&mut *state, State::Taken) {
            State::Written(open) => Some(open),
            State::Writing | State::Taken => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The tape.
// ---------------------------------------------------------------------------

/// Something in a line of the processor's cache of its own.
#[repr(align(128))]
struct Alone<T>(T);

/// What only the thread that records has to do with.
struct Front {
    /// Up to where it has written, and up to where the player was when it last looked.
    at: u64,
    seen: u64,
}

/// A ring of entries, from one thread to one other. Places in it are counted on and on; the ring's is what is left of one by [`WORDS`].
pub(crate) struct Tape {
    words: Box<[UnsafeCell<u64>]>,
    front: Alone<UnsafeCell<Front>>,
    /// Up to here the entries are there for the player.
    told: Alone<AtomicU64>,
    /// Up to here they are played.
    played: Alone<AtomicU64>,
    asleep: Alone<AtomicU32>,
}

// SAFETY: the words up to `told` are the player's to read and those behind it the front's to write; `front` is one thread's at a time, and goes to the next
// one by way of [`IDLE`].
unsafe impl Sync for Tape {}
// SAFETY: as above.
unsafe impl Send for Tape {}

static ALL: OnceLock<Vec<&'static Tape>> = OnceLock::new();
/// Those nobody records on.
static IDLE: Mutex<Vec<&'static Tape>> = Mutex::new(Vec::new());
static ON: AtomicBool = AtomicBool::new(false);
static ALWAYS: AtomicBool = AtomicBool::new(false);

/// Since the start: lists played; jobs that found no tape idle; how often a recorder waited until all was played, and until there was room, and queues for a
/// list, each with the microseconds it took.
static PLAYED: AtomicU64 = AtomicU64::new(0);
static NONE_IDLE: AtomicU64 = AtomicU64::new(0);
static SETTLED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static FULL: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static QUEUES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The players are there from now on, unless the switch says that nobody wants them or the PC has no processors for them.
pub(super) fn start() -> std::io::Result<()> {
    let wish = std::env::var("LARP_PC_RENDER_TAPE").ok().and_then(|v| v.trim().parse::<u8>().ok());
    let many = std::thread::available_parallelism().map_or(1, |n| n.get()) >= PROCESSORS;
    match wish {
        Some(0) => Ok(()),
        None if !many => Ok(()),
        _ => begin(wish == Some(2)),
    }
}

/// The same, whatever the switch says. `always`: for every list. (To be called by one thread.)
pub(super) fn begin(always: bool) -> std::io::Result<()> {
    ALWAYS.store(always, Relaxed);
    ON.store(true, Relaxed);
    if ALL.get().is_some() {
        return Ok(());
    }
    let all: Vec<&'static Tape> = (0..PLAYERS).map(|_| &*Box::leak(Box::new(Tape::new()))).collect();
    for (i, tape) in all.iter().copied().enumerate() {
        std::thread::Builder::new().name(format!("pc-tape-{i}")).spawn(move || {
            // SAFETY: this thread's own. (It does half of what a recording thread does in a long job, and those stand as high meanwhile.)
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
            let mut list = None;
            loop {
                // SAFETY: the tape's one player.
                unsafe { tape.play(&mut list) };
            }
        })?;
    }
    lock(&IDLE).extend(&all);
    let _ = ALL.set(all);
    Ok(())
}

pub(super) fn on() -> bool {
    ON.load(Relaxed)
}

/// No list goes over a tape from now on.
#[cfg(test)]
pub(super) fn over() {
    ON.store(false, Relaxed);
}

/// So many lists were played so far.
#[cfg(test)]
pub(super) fn played() -> u64 {
    PLAYED.load(Relaxed)
}

/// Every call that any recorder has told of by now (the calling thread's own: by way of [`List::settle`]) is in its list when this is over: what those
/// read during the call, and not on the tape, may change.
pub(super) fn caught_up() {
    for tape in ALL.get().into_iter().flatten() {
        let told = tape.told.0.load(Acquire);
        tape.until(told);
    }
}

pub(super) fn line() -> String {
    if !on() {
        return "each written by whoever records it".into();
    }
    let n = |v: &AtomicU64| v.load(Relaxed);
    let both = |v: &[AtomicU64; 2]| format!("{} times, {:.1} ms", n(&v[0]), n(&v[1]) as f64 / 1000.0);
    format!(
        "{} played from tapes ({} found none idle); a recorder waited for its player {}, for room {}, and queues for a list {}",
        n(&PLAYED),
        n(&NONE_IDLE),
        both(&SETTLED),
        both(&FULL),
        both(&QUEUES)
    )
}

/// Waits for `over`, first awake.
fn spin(over: impl Fn() -> bool) {
    let mut n = 0u32;
    while !over() {
        n += 1;
        if n < 2_000 { std::hint::spin_loop() } else { std::thread::yield_now() }
    }
}

impl Tape {
    fn new() -> Tape {
        Tape {
            words: (0..WORDS).map(|_| UnsafeCell::new(0)).collect(),
            front: Alone(UnsafeCell::new(Front { at: 0, seen: 0 })),
            told: Alone(AtomicU64::new(0)),
            played: Alone(AtomicU64::new(0)),
            asleep: Alone(AtomicU32::new(0)),
        }
    }

    fn word(&self, at: u64) -> *mut u64 {
        // SAFETY: a place in the ring.
        unsafe { UnsafeCell::raw_get(self.words.as_ptr().add((at & MASK) as usize)) }
    }

    /// Puts an entry on the tape: `f`, to be called with the list and a copy of `with`. `now`: the player is told of it at once, with all before it.
    ///
    /// # Safety
    /// The calling thread is the one that records; whatever `f` and `with` point to is there until it is played.
    #[inline]
    unsafe fn put<T, F: FnOnce(&mut Option<Api>, &[T])>(&self, with: &[T], f: F, now: bool) {
        unsafe fn play<T, F: FnOnce(&mut Option<Api>, &[T])>(at: *const u64, count: usize, list: &mut Option<Api>) {
            // SAFETY: what [`Tape::put`] wrote for these two types: `F`, once, and `count` of `T` behind it.
            unsafe {
                let f = at.cast::<F>().read();
                f(list, std::slice::from_raw_parts(at.add(size_of::<F>().div_ceil(8)).cast::<T>(), count));
            }
        }
        const { assert!(align_of::<F>() <= 8 && align_of::<T>() <= 8) };
        let own = size_of::<F>().div_ceil(8);
        let words = 2 + own + size_of_val(with).div_ceil(8);
        assert!(words <= LONGEST, "an entry of {words} words");
        // SAFETY: by contract; the words behind `told` are this thread's as far as the player has played what was there.
        unsafe {
            let front = &mut *self.front.0.get();
            let left = WORDS as u64 - (front.at & MASK);
            let skips = if (left as usize) < words { left } else { 0 };
            let end = front.at + skips + words as u64;
            if end - front.seen > WORDS as u64 {
                self.room(front, end - WORDS as u64);
            }
            if skips != 0 {
                // (The next one begins at the ring's beginning.)
                self.word(front.at).write(0);
                front.at += skips;
            }
            let at = self.word(front.at);
            at.write(play::<T, F> as Play as usize as u64);
            at.add(1).write(words as u64 | (with.len() as u64) << 32);
            at.add(2).cast::<F>().write(f);
            std::ptr::copy_nonoverlapping(with.as_ptr(), at.add(2 + own).cast::<T>(), with.len());
            front.at = end;
        }
        if now {
            self.tell();
        }
    }

    /// The player has everything up to here.
    #[inline]
    fn tell(&self) {
        // SAFETY: the front's own ([`Self::put`]).
        let at = unsafe { (*self.front.0.get()).at };
        if self.told.0.load(Relaxed) == at {
            return;
        }
        self.told.0.store(at, Release);
        // (Either this sees that it sleeps, or it sees that there is more before it does.)
        fence(SeqCst);
        if self.asleep.0.load(Relaxed) != 0 {
            // SAFETY: an address is all this is.
            unsafe { WakeByAddressSingle(self.told.0.as_ptr().cast()) };
        }
    }

    #[cold]
    fn room(&self, front: &mut Front, from: u64) {
        front.seen = self.played.0.load(Acquire);
        if front.seen >= from {
            return;
        }
        let since = Instant::now();
        self.tell();
        self.until(from);
        front.seen = self.played.0.load(Acquire);
        FULL[0].fetch_add(1, Relaxed);
        FULL[1].fetch_add(since.elapsed().as_micros() as u64, Relaxed);
    }

    fn until(&self, at: u64) {
        spin(|| self.played.0.load(Acquire) >= at);
    }

    /// Everything that is on it is in the list when this is over.
    fn settle(&self) {
        self.tell();
        // SAFETY: the front's own.
        let at = unsafe { (*self.front.0.get()).at };
        if self.played.0.load(Acquire) == at {
            return;
        }
        let since = Instant::now();
        self.until(at);
        SETTLED[0].fetch_add(1, Relaxed);
        SETTLED[1].fetch_add(since.elapsed().as_micros() as u64, Relaxed);
    }

    /// Plays what is there, and waits if there is nothing.
    ///
    /// # Safety
    /// On the tape's one player.
    unsafe fn play(&self, list: &mut Option<Api>) {
        let mut at = self.played.0.load(Relaxed);
        let told = self.more(at);
        while at != told {
            // SAFETY: an entry the front has told of: nobody writes there until it is played.
            unsafe {
                let entry = self.word(at);
                match entry.read() {
                    0 => at = (at | MASK) + 1,
                    play => {
                        let size = entry.add(1).read();
                        // SAFETY: written by [`Self::put`] as what it is.
                        let play = std::mem::transmute::<usize, Play>(play as usize);
                        play(entry.add(2), (size >> 32) as usize, list);
                        at += size & u64::from(u32::MAX);
                    }
                }
            }
            self.played.0.store(at, Release);
        }
    }

    /// Up to where there is something, once there is something behind `at`.
    fn more(&self, at: u64) -> u64 {
        for _ in 0..LOOKS {
            let told = self.told.0.load(Acquire);
            if told != at {
                return told;
            }
            std::hint::spin_loop();
        }
        self.asleep.0.store(1, Relaxed);
        fence(SeqCst);
        loop {
            let told = self.told.0.load(Acquire);
            if told != at {
                self.asleep.0.store(0, Relaxed);
                return told;
            }
            // SAFETY: the word, and what it was, for as long as the call takes. (It comes back at once if that is not there any more.)
            let _ = unsafe { WaitOnAddress(self.told.0.as_ptr().cast(), (&raw const at).cast(), 8, Some(INFINITE)) };
        }
    }

    /// The list on it is written to its end: it closes, and the tape is free for another.
    ///
    /// # Safety
    /// On the thread that records, which has nothing more to do with either.
    pub(super) unsafe fn end(&'static self, open: Open) -> Arc<Later> {
        let later = Later::new();
        let its = later.clone();
        let close = move |list: &mut Option<Api>, _: &[u64]| {
            *list = None;
            // SAFETY: a list of ours that nobody else writes.
            let closed = unsafe { open.list.Close() };
            if let Err(e) = &closed {
                tracing::warn!("PC renderer: a list that does not close: {e}");
            }
            PLAYED.fetch_add(1, Relaxed);
            its.is(if closed.is_ok() { Ok(open) } else { Err(open) });
        };
        // SAFETY: by contract; it has what it needs with it.
        unsafe { self.put(&[], close, true) };
        lock(&IDLE).push(self);
        later
    }

    /// Nobody wants the list on it: the tape is free for another, and the list is the caller's.
    ///
    /// # Safety
    /// As [`Self::end`].
    pub(super) unsafe fn leave(&'static self) {
        // SAFETY: by contract.
        unsafe { self.put(&[], |list: &mut Option<Api>, _: &[u64]| *list = None, true) };
        self.settle();
        lock(&IDLE).push(self);
    }
}

/// A tape for a list that begins, if the job this thread records is long enough and nobody has the last one.
pub(super) fn take(list: &Api) -> Option<&'static Tape> {
    if !on() || order::takes() < LONG && !ALWAYS.load(Relaxed) {
        return None;
    }
    if listing::on() || crash::on() || clock::running().is_some() || slow::times_calls() {
        return None;
    }
    let tape = {
        // (One whose last list is played, if there is one; else what is put on it waits for that.)
        let mut idle = lock(&IDLE);
        match idle.iter().rposition(|t| t.played.0.load(Relaxed) == t.told.0.load(Relaxed)) {
            Some(n) => Some(idle.remove(n)),
            None if idle.is_empty() => None,
            None => Some(idle.remove(0)),
        }
    };
    let Some(tape) = tape else {
        NONE_IDLE.fetch_add(1, Relaxed);
        return None;
    };
    let list = list.clone();
    // SAFETY: it is this thread's until its list ends. It keeps the list as long as it plays into it.
    unsafe { tape.put(&[], move |now: &mut Option<Api>, _: &[u64]| *now = Some(list), true) };
    Some(tape)
}

// ---------------------------------------------------------------------------
// The list a recorder has.
// ---------------------------------------------------------------------------

/// An object of the API's by its address alone: what a list names is there until the card is through with it.
struct Bare<T>(*mut c_void, PhantomData<T>);

impl<T: Interface> Bare<T> {
    fn of(object: &T) -> Bare<T> {
        Bare(object.as_raw(), PhantomData)
    }
    fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        // SAFETY: the address of a live object of this kind, by the promise of whoever told the list of it.
        f(unsafe { T::from_raw_borrowed(&self.0) }.expect("an object"))
    }
}

/// A list that is open. See the module.
#[derive(Clone, Copy)]
pub(crate) struct List<'a> {
    /// (Not counted: the player has the line with the count all the time.)
    api: *mut c_void,
    tape: Option<&'static Tape>,
    of: PhantomData<&'a Api>,
}

/// The API's own, once all that this one was told is in it.
impl Deref for List<'_> {
    type Target = Api;
    fn deref(&self) -> &Api {
        self.settle();
        self.itself()
    }
}

/// One without a tape.
impl<'a> From<&'a Api> for List<'a> {
    fn from(api: &'a Api) -> List<'a> {
        List { api: api.as_raw(), tape: None, of: PhantomData }
    }
}

impl<'a> From<&List<'a>> for List<'a> {
    fn from(list: &List<'a>) -> List<'a> {
        *list
    }
}

/// The calls whose arguments are all there is to them.
macro_rules! calls {
    ($($(#[$doc:meta])* $now:literal $name:ident($($arg:ident: $t:ty),*);)*) => {
        $(
            $(#[$doc])*
            #[inline]
            pub(crate) unsafe fn $name(&self, $($arg: $t),*) {
                // SAFETY: the caller's: what the API's own wants.
                unsafe { self.tell(&[], move |l, _: &[u64]| l.$name($($arg),*), $now) }
            }
        )*
    };
}

/// (Each `unsafe` one wants what the API's of the same name does.)
#[allow(non_snake_case, clippy::too_many_arguments)]
impl<'a> List<'a> {
    /// # Safety
    /// The list is there for as long as this is, and the tape, if there is one, is the calling thread's and has this list on it.
    pub(crate) unsafe fn new(api: &Api, tape: Option<&'static Tape>) -> List<'a> {
        List { api: api.as_raw(), tape, of: PhantomData }
    }

    fn itself(&self) -> &Api {
        // SAFETY: a list that is there ([`Self::new`]).
        unsafe { Api::from_raw_borrowed(&self.api) }.expect("a list")
    }

    pub(crate) fn settle(&self) {
        if let Some(tape) = self.tape {
            tape.settle();
        }
    }

    /// `f` with the list and `with`: now, or when the tape has come that far, with a copy of it.
    ///
    /// # Safety
    /// On the thread that records. What `f` and `with` point to is there until the card is through with the list.
    #[inline]
    pub(crate) unsafe fn tell<T>(&self, with: &[T], f: impl FnOnce(&Api, &[T]), now: bool) {
        match self.tape {
            None => f(self.itself(), with),
            // (What is so long is told directly.)
            Some(_) if size_of_val(with) > LONGEST * 4 => f(self, with),
            // SAFETY: the caller's. (Between a tape's beginning and its end there is a list on it.)
            Some(tape) => unsafe { tape.put(with, move |l: &mut Option<Api>, with: &[T]| f(l.as_ref().expect("a list"), with), now) },
        }
    }

    calls! {
        false SetGraphicsRootConstantBufferView(param: u32, at: u64);
        false SetGraphicsRootShaderResourceView(param: u32, at: u64);
        false SetGraphicsRootUnorderedAccessView(param: u32, at: u64);
        false SetGraphicsRootDescriptorTable(param: u32, at: D3D12_GPU_DESCRIPTOR_HANDLE);
        false SetComputeRootConstantBufferView(param: u32, at: u64);
        false SetComputeRootShaderResourceView(param: u32, at: u64);
        false SetComputeRootUnorderedAccessView(param: u32, at: u64);
        false SetComputeRootDescriptorTable(param: u32, at: D3D12_GPU_DESCRIPTOR_HANDLE);
        false OMSetStencilRef(to: u32);
        false OMSetDepthBounds(from: f32, to: f32);
        false IASetPrimitiveTopology(to: D3D_PRIMITIVE_TOPOLOGY);
        true DrawInstanced(count: u32, instances: u32, first: u32, first_instance: u32);
        true DrawIndexedInstanced(count: u32, instances: u32, first: u32, base: i32, first_instance: u32);
        true DispatchMesh(x: u32, y: u32, z: u32);
        true Dispatch(x: u32, y: u32, z: u32);
        true CopyRaytracingAccelerationStructure(to: u64, from: u64, how: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE);
    }

    /// (One of the title's programs' is set by [`super::pipelines::Made::set`].)
    pub(crate) unsafe fn SetPipelineState(&self, to: &ID3D12PipelineState) {
        let to = Bare::of(to);
        // SAFETY: the caller's, here and below.
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| l.SetPipelineState(to)), false) }
    }

    pub(crate) unsafe fn SetPipelineState1(&self, to: &ID3D12StateObject) {
        let to = Bare::of(to);
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| l.SetPipelineState1(to)), false) }
    }

    /// One call of `Barrier`, for memory and for textures.
    pub(crate) unsafe fn barriers(&self, memory: &[D3D12_GLOBAL_BARRIER], textures: &[D3D12_TEXTURE_BARRIER]) {
        /// Nobody has more than so many for memory.
        const MOST: usize = 2;
        let (count, mut all) = (memory.len(), [D3D12_GLOBAL_BARRIER::default(); MOST]);
        all[..count].copy_from_slice(memory);
        let call = move |l: &Api, textures: &[D3D12_TEXTURE_BARRIER]| {
            let groups = [
                D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_GLOBAL,
                    NumBarriers: count as u32,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: all.as_ptr() },
                },
                D3D12_BARRIER_GROUP {
                    Type: D3D12_BARRIER_TYPE_TEXTURE,
                    NumBarriers: textures.len() as u32,
                    Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr() },
                },
            ];
            let which = usize::from(count == 0)..1 + usize::from(!textures.is_empty());
            // SAFETY: the caller's; the arrays live for the call.
            unsafe { l.Barrier(&groups[which]) };
        };
        if !memory.is_empty() || !textures.is_empty() {
            // SAFETY: the caller's: the textures are there. (A barrier lends its own.)
            unsafe { self.tell(textures, call, false) }
        }
    }

    pub(crate) unsafe fn SetGraphicsRootSignature(&self, to: &ID3D12RootSignature) {
        let to = Bare::of(to);
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| l.SetGraphicsRootSignature(to)), false) }
    }

    pub(crate) unsafe fn SetComputeRootSignature(&self, to: &ID3D12RootSignature) {
        let to = Bare::of(to);
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| l.SetComputeRootSignature(to)), false) }
    }

    /// (`at`: how many of the parameter's stay as they are in front of these.)
    pub(crate) unsafe fn SetGraphicsRoot32BitConstants(&self, param: u32, words: &[u32], at: u32) {
        unsafe { self.tell(words, move |l, w| l.SetGraphicsRoot32BitConstants(param, w.len() as u32, w.as_ptr().cast(), at), false) }
    }

    /// (`at`: how many of the parameter's stay as they are in front of these.)
    pub(crate) unsafe fn SetComputeRoot32BitConstants(&self, param: u32, words: &[u32], at: u32) {
        unsafe { self.tell(words, move |l, w| l.SetComputeRoot32BitConstants(param, w.len() as u32, w.as_ptr().cast(), at), false) }
    }

    pub(crate) unsafe fn RSSetViewports(&self, to: &[D3D12_VIEWPORT]) {
        unsafe { self.tell(to, |l, to| l.RSSetViewports(to), false) }
    }

    pub(crate) unsafe fn RSSetScissorRects(&self, to: &[RECT]) {
        unsafe { self.tell(to, |l, to| l.RSSetScissorRects(to), false) }
    }

    pub(crate) unsafe fn OMSetBlendFactor(&self, to: Option<&[f32; 4]>) {
        let to = to.copied();
        unsafe { self.tell(&[], move |l, _: &[u64]| l.OMSetBlendFactor(to.as_ref()), false) }
    }

    pub(crate) unsafe fn IASetIndexBuffer(&self, to: Option<D3D12_INDEX_BUFFER_VIEW>) {
        unsafe { self.tell(&[], move |l, _: &[u64]| l.IASetIndexBuffer(to.as_ref().map(std::ptr::from_ref)), false) }
    }

    pub(crate) unsafe fn IASetVertexBuffers(&self, first: u32, views: &[D3D12_VERTEX_BUFFER_VIEW]) {
        unsafe { self.tell(views, move |l, views| l.IASetVertexBuffers(first, Some(views)), false) }
    }

    /// (The descriptors are read when it is played: whoever writes over one waits for that, [`caught_up`].)
    pub(crate) unsafe fn OMSetRenderTargets(&self, colours: &[D3D12_CPU_DESCRIPTOR_HANDLE], depth: Option<D3D12_CPU_DESCRIPTOR_HANDLE>) {
        let set = move |l: &Api, colours: &[D3D12_CPU_DESCRIPTOR_HANDLE]| unsafe {
            l.OMSetRenderTargets(colours.len() as u32, (!colours.is_empty()).then_some(colours.as_ptr()), false, depth.as_ref().map(std::ptr::from_ref));
        };
        unsafe { self.tell(colours, set, false) }
    }

    pub(crate) unsafe fn ExecuteIndirect(&self, what: &ID3D12CommandSignature, most: u32, from: &ID3D12Resource, at: u64) {
        let (what, from) = (Bare::of(what), Bare::of(from));
        unsafe { self.tell(&[], move |l, _: &[u64]| what.with(|what| from.with(|from| l.ExecuteIndirect(what, most, from, at, None, 0))), true) }
    }

    pub(crate) unsafe fn ClearRenderTargetView(&self, view: D3D12_CPU_DESCRIPTOR_HANDLE, to: &[f32; 4]) {
        let to = *to;
        unsafe { self.tell(&[], move |l, _: &[u64]| l.ClearRenderTargetView(view, &to, None), true) }
    }

    pub(crate) unsafe fn ClearDepthStencilView(&self, view: D3D12_CPU_DESCRIPTOR_HANDLE, what: D3D12_CLEAR_FLAGS, depth: f32, stencil: u8) {
        unsafe { self.tell(&[], move |l, _: &[u64]| l.ClearDepthStencilView(view, what, depth, stencil, None), true) }
    }

    pub(crate) unsafe fn CopyBufferRegion(&self, to: &ID3D12Resource, to_at: u64, from: &ID3D12Resource, from_at: u64, bytes: u64) {
        let (to, from) = (Bare::of(to), Bare::of(from));
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| from.with(|from| l.CopyBufferRegion(to, to_at, from, from_at, bytes))), true) }
    }

    pub(crate) unsafe fn CopyResource(&self, to: &ID3D12Resource, from: &ID3D12Resource) {
        let (to, from) = (Bare::of(to), Bare::of(from));
        unsafe { self.tell(&[], move |l, _: &[u64]| to.with(|to| from.with(|from| l.CopyResource(to, from))), true) }
    }

    pub(crate) unsafe fn CopyTextureRegion(
        &self,
        to: &D3D12_TEXTURE_COPY_LOCATION,
        [x, y, z]: [u32; 3],
        from: &D3D12_TEXTURE_COPY_LOCATION,
        part: Option<D3D12_BOX>,
    ) {
        // (They hold their textures by address, without a count of it.)
        let mut both = [const { MaybeUninit::<D3D12_TEXTURE_COPY_LOCATION>::uninit() }; 2];
        unsafe {
            std::ptr::copy_nonoverlapping(to, both[0].as_mut_ptr(), 1);
            std::ptr::copy_nonoverlapping(from, both[1].as_mut_ptr(), 1);
            let copy = move |l: &Api, _: &[u64]| l.CopyTextureRegion(both[0].as_ptr(), x, y, z, both[1].as_ptr(), part.as_ref().map(std::ptr::from_ref));
            self.tell(&[], copy, true);
        }
    }

    pub(crate) unsafe fn BeginQuery(&self, heap: &ID3D12QueryHeap, kind: D3D12_QUERY_TYPE, n: u32) {
        let heap = Bare::of(heap);
        unsafe { self.tell(&[], move |l, _: &[u64]| heap.with(|heap| l.BeginQuery(heap, kind, n)), false) }
    }

    pub(crate) unsafe fn EndQuery(&self, heap: &ID3D12QueryHeap, kind: D3D12_QUERY_TYPE, n: u32) {
        let heap = Bare::of(heap);
        unsafe { self.tell(&[], move |l, _: &[u64]| heap.with(|heap| l.EndQuery(heap, kind, n)), false) }
    }

    pub(crate) unsafe fn ResolveQueryData(&self, heap: &ID3D12QueryHeap, kind: D3D12_QUERY_TYPE, first: u32, count: u32, to: &ID3D12Resource, at: u64) {
        let (heap, to) = (Bare::of(heap), Bare::of(to));
        unsafe { self.tell(&[], move |l, _: &[u64]| heap.with(|heap| to.with(|to| l.ResolveQueryData(heap, kind, first, count, to, at))), true) }
    }
}

#[cfg(test)]
#[path = "tape_tests.rs"]
mod tests;
