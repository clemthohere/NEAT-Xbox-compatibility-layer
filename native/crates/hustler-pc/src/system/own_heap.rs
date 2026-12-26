//! What our own code has from its heap, and who took it (`LARP_PC_OWN_HEAP=1`): the library's allocator goes through [`Counted`], which writes
//! down every block while the switch says so. Off, it costs one look at a word.
use std::alloc::{GlobalAlloc, Layout};
use std::backtrace::Backtrace;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};
use std::time::Instant;

use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};

use super::tasks::lock;

/// The library's allocator, with a look at what goes through it.
pub struct Counted<A>(pub A);

static ON: AtomicBool = AtomicBool::new(false);
/// Blocks from this size on are written down one by one, with who took them; smaller ones are counted.
const NAMED: usize = 4 << 10;
/// Bytes and blocks of the smaller ones, by the power of two they need.
static SMALL: [[AtomicI64; 2]; 13] = [const { [AtomicI64::new(0), AtomicI64::new(0)] }; 13];
/// The blocks that are out: whose, and how large.
static BOOKS: [Mutex<BTreeMap<usize, (u64, usize)>>; 64] = [const { Mutex::new(BTreeMap::new()) }; 64];
/// Everybody who took some: what is out, the most that was, and the first of the calls.
static TAKERS: Mutex<BTreeMap<u64, Taker>> = Mutex::new(BTreeMap::new());

struct Taker {
    bytes: usize,
    blocks: usize,
    most: usize,
    from: Backtrace,
}

/// How many callers tell one taker from another.
const CALLERS: usize = 12;
/// How often they are named at most, and how many of them.
const SECONDS: u64 = 60;
const TOLD: usize = 24;

thread_local! {
    /// This thread writes something down: what it takes for that is not looked at.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` unless this thread is in here already.
fn aside(f: impl FnOnce()) {
    // (A thread that ends has none any more.)
    let _ = BUSY.try_with(|busy| {
        if !busy.replace(true) {
            f();
            busy.set(false);
        }
    });
}

fn small(size: usize) -> &'static [AtomicI64; 2] {
    &SMALL[size.max(1).next_power_of_two().trailing_zeros() as usize]
}

fn book(at: usize) -> &'static Mutex<BTreeMap<usize, (u64, usize)>> {
    &BOOKS[at >> 12 & (BOOKS.len() - 1)]
}

#[cold]
fn took(at: *mut u8, size: usize) {
    if size < NAMED {
        let [bytes, blocks] = small(size);
        bytes.fetch_add(size as i64, Relaxed);
        blocks.fetch_add(1, Relaxed);
        return;
    }
    aside(|| {
        let mut by = [0usize; CALLERS];
        // SAFETY: the callers' addresses go into a list of ours.
        unsafe { RtlCaptureStackBackTrace(2, CALLERS as u32, by.as_mut_ptr().cast::<*mut c_void>(), std::ptr::null_mut()) };
        let who = by.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &a| (h ^ a as u64).wrapping_mul(0x0100_0000_01b3).rotate_left(23));
        {
            let mut all = lock(&TAKERS);
            let t = all.entry(who).or_insert_with(|| Taker { bytes: 0, blocks: 0, most: 0, from: Backtrace::force_capture() });
            t.bytes += size;
            t.blocks += 1;
            t.most = t.most.max(t.bytes);
        }
        lock(book(at as usize)).insert(at as usize, (who, size));
    });
}

#[cold]
fn gave(at: *mut u8, size: usize) {
    if size < NAMED {
        let [bytes, blocks] = small(size);
        bytes.fetch_sub(size as i64, Relaxed);
        blocks.fetch_sub(1, Relaxed);
        return;
    }
    aside(|| {
        // (Blocks from before the switch was looked at are in no book.)
        let Some((who, size)) = lock(book(at as usize)).remove(&(at as usize)) else { return };
        if let Some(t) = lock(&TAKERS).get_mut(&who) {
            t.bytes -= size;
            t.blocks -= 1;
        }
    });
}

// SAFETY: every call goes to the allocator within as it came.
unsafe impl<A: GlobalAlloc> GlobalAlloc for Counted<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's.
        let at = unsafe { self.0.alloc(layout) };
        if ON.load(Relaxed) && !at.is_null() {
            took(at, layout.size());
        }
        at
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's.
        let at = unsafe { self.0.alloc_zeroed(layout) };
        if ON.load(Relaxed) && !at.is_null() {
            took(at, layout.size());
        }
        at
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // (Before it goes back: right after, the place may be another thread's.)
        if ON.load(Relaxed) {
            gave(at, layout.size());
        }
        // SAFETY: the caller's.
        unsafe { self.0.dealloc(at, layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let on = ON.load(Relaxed);
        if on {
            gave(at, layout.size());
        }
        // SAFETY: the caller's.
        let to = unsafe { self.0.realloc(at, layout, size) };
        if on {
            // (None: the old one is still there.)
            if to.is_null() { took(at, layout.size()) } else { took(to, size) }
        }
        to
    }
}

/// Looks at the switch. Before anything else of ours runs: what was taken before is in no book.
pub fn begin() {
    ON.store(std::env::var("LARP_PC_OWN_HEAP").is_ok_and(|v| v.trim() == "1"), Relaxed);
}

/// What the heap has from Windows where these blocks lie: the memory behind each stretch it reserved, by its beginning.
fn from_windows(blocks: impl Iterator<Item = usize>) -> BTreeMap<usize, usize> {
    let ask = |at: usize| {
        // SAFETY: all noughts is one; a query of our own process writes no more than it is given.
        unsafe {
            let mut m: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            (VirtualQuery(at as *const c_void, &mut m, size_of_val(&m)) != 0).then_some(m)
        }
    };
    let mut all: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    for at in blocks {
        if all.range(..=at).next_back().is_some_and(|(from, (len, _))| at < from + len) {
            continue;
        }
        let Some(from) = ask(at).map(|m| m.AllocationBase as usize) else { continue };
        let (mut next, mut has) = (from, 0);
        while let Some(m) = ask(next).filter(|m| m.AllocationBase as usize == from && m.RegionSize != 0) {
            has += if m.State == MEM_COMMIT { m.RegionSize } else { 0 };
            next += m.RegionSize;
        }
        all.insert(from, (next - from, has));
    }
    all.into_iter().map(|(from, (_, has))| (from, has)).collect()
}

/// The calls of a trace that say something: ours and the libraries', without the way into this file and the allocator's.
fn way(trace: &str) -> String {
    let names = trace.lines().filter_map(|l| {
        let (n, name) = l.trim_start().split_once(": ")?;
        n.parse::<u32>().ok().map(|_| name)
    });
    let dull = |n: &str| ["own_heap", "backtrace", "alloc::", "<alloc", "__rust", "core::", "<core", "std::", "hashbrown"].iter().any(|d| n.contains(d));
    names.filter(|n| !dull(n)).take(5).collect::<Vec<_>>().join(" < ")
}

/// What is out, if somebody asked: not more often than once a minute, for the names take their time.
pub(crate) fn lines() -> Vec<String> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !ON.load(Relaxed) {
        return Vec::new();
    }
    {
        let mut last = lock(&LAST);
        if last.is_some_and(|last| last.elapsed().as_secs() < SECONDS) {
            return Vec::new();
        }
        *last = Some(Instant::now());
    }
    let mut out = Vec::new();
    aside(|| out = told());
    out
}

fn told() -> Vec<String> {
    let mib = |bytes: usize| bytes >> 20;
    let mut blocks: Vec<usize> = BOOKS.iter().flat_map(|b| lock(b).keys().copied().collect::<Vec<_>>()).collect();
    blocks.sort_unstable();
    let windows = from_windows(blocks.iter().copied());
    let mut all: Vec<_> = lock(&TAKERS).values().filter(|t| t.bytes != 0).map(|t| (t.bytes, t.blocks, t.most, t.from.to_string())).collect();
    all.sort_unstable_by_key(|(bytes, ..)| std::cmp::Reverse(*bytes));
    let out: usize = all.iter().map(|(bytes, ..)| bytes).sum();
    let counted: Vec<_> = SMALL.iter().map(|s| s.each_ref().map(|n| n.load(Relaxed).max(0) as usize)).collect();
    let little: usize = counted.iter().map(|[bytes, _]| bytes).sum();
    let sizes = counted.iter().enumerate().filter(|(_, [bytes, _])| *bytes >> 20 != 0).map(|(i, [bytes, n])| format!("{n} up to {} bytes: {}", 1u32 << i, mib(*bytes)));
    let from = windows.iter().map(|(at, has)| format!("{at:#x}: {}", mib(*has)));
    let mut lines = vec![format!(
        "our own heap: {} MiB out, {} of them in {} blocks from {NAMED} bytes on, {} in smaller ones ({}); from Windows {} MiB ({})",
        mib(out + little),
        mib(out),
        blocks.len(),
        mib(little),
        sizes.collect::<Vec<_>>().join(", "),
        mib(windows.values().sum()),
        from.collect::<Vec<_>>().join(", ")
    )];
    lines.extend(all.iter().take(TOLD).map(|(bytes, n, most, trace)| format!("our own heap: {} MiB in {n} blocks, at most {}: {}", mib(*bytes), mib(*most), way(trace))));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::System;

    #[test]
    fn what_is_out_is_counted_and_what_came_back_is_not() {
        let heap = Counted(System);
        let of = |size| Layout::from_size_align(size, 16).unwrap();
        ON.store(true, Relaxed);
        // SAFETY: blocks of the system's heap, given back as they were taken.
        unsafe {
            let (a, b, c) = (heap.alloc(of(3 << 20)), heap.alloc_zeroed(of(5 << 20)), heap.alloc(of(100)));
            let a = heap.realloc(a, of(3 << 20), 4 << 20);
            let known = |at: *mut u8| lock(book(at as usize)).get(&(at as usize)).map(|(_, size)| *size);
            assert_eq!((known(a), known(b), known(c)), (Some(4 << 20), Some(5 << 20), None));
            assert!(small(100)[1].load(Relaxed) >= 1);
            let mut said = Vec::new();
            aside(|| said = told());
            // (Whether they are one taker's or two's is the compiler's to say.)
            assert!(said[0].starts_with("our own heap: 9 MiB out, 9 of them in 2 blocks") && said.len() > 1, "{said:#?}");
            assert!(from_windows([a as usize, b as usize].into_iter()).values().sum::<usize>() >= 9 << 20);
            heap.dealloc(a, of(4 << 20));
            heap.dealloc(b, of(5 << 20));
            heap.dealloc(c, of(100));
            assert_eq!((known(a), known(b)), (None, None));
        }
        ON.store(false, Relaxed);
    }

    #[test]
    fn a_way_leaves_out_what_every_block_goes_through() {
        let trace = "   0: hustler_pc::system::own_heap::took\n             at C:\\x\\own_heap.rs:9\n   1: alloc::raw_vec::finish_grow\n   2: hustler_pc::render::files::read\n   \
                     3: hustler_pc::render::files::Files::new\n";
        assert_eq!(way(trace), "hustler_pc::render::files::read < hustler_pc::render::files::Files::new");
    }
}
