//! `LARP_HEAP_PAGES_BEHIND` (on unless `0` where the layer's threads have
//! processors of their own, off elsewhere): the transient pages a batch
//! releases are read by threads of ours (`crate::behind`) in place of the
//! title thread that enqueues the batch.
//!
//! The title's render thread enqueues the lists of a frame, and copying the
//! pages they read was 1.08 of the 4.0 ms it runs a frame in the open world
//! (Ryzen 9 8940HX, scripted route, 2026-12-22).
//!
//! When they are read: from the enqueue on, and before the last take of the
//! heap's copies by the next host submission ([`settle`]), so ahead of the
//! cut of each submission whose lists read them, as if the title thread had
//! read them itself. The bytes are final from the enqueue until the card has
//! run the batch, when the title may give the page away again. Were a page
//! given away sooner, by a batch that runs nothing, its next owner's bytes
//! would go up early and, once they are announced, again: an announcement
//! reads title memory as it is when it runs, so the last one of some bytes
//! never holds older ones than those before it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::Event;

/// Bytes from which a page is left to our threads: a smaller one is copied
/// in about the time it takes to hand it over.
const LEAST: usize = 16 << 10;

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::draw::opt_flag("LARP_HEAP_PAGES_BEHIND") && crate::behind::ready();
        if on {
            tracing::info!(
                "the fed graphics heap: threads of ours read the pages a batch releases (LARP_HEAP_PAGES_BEHIND=0: \
                 the thread that enqueues it does)"
            );
        }
        on
    })
}

/// Pages left to our threads and not yet read.
static LEFT: AtomicU32 = AtomicU32::new(0);

/// One of [`LEFT`], until its bytes are read.
struct Page;

impl Page {
    fn new() -> Self {
        LEFT.fetch_add(1, Ordering::SeqCst);
        Page
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        if LEFT.fetch_sub(1, Ordering::SeqCst) == 1 {
            crate::fence::wake_address(LEFT.as_ptr().cast());
        }
    }
}

/// Since the last line: pages left to our threads, their bytes, how many of
/// them the submission read itself, and the microseconds it took to have
/// them all read.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn count(at: usize, n: u64) {
    COUNTS[at].fetch_add(n, Ordering::Relaxed);
}

/// As [`super::written`], for a page whose bytes stay as they are until the
/// card has run the batch the title is about to enqueue.
pub(super) fn released(address: usize, len: usize, event: Event) {
    // The check compares title memory with what went up at the enqueue.
    #[cfg(feature = "diagnostics")]
    if super::check_on() {
        return super::written(address, len, event);
    }
    if len < LEAST || !on() || !super::made() {
        return super::written(address, len, event);
    }
    count(0, 1);
    count(1, len as u64);
    leave(move || super::written(address, len, event));
}

fn leave(read: impl FnOnce() + Send + 'static) {
    let page = Page::new();
    crate::behind::leave(move || {
        if !crate::behind::on_ours() {
            count(2, 1);
        }
        read();
        drop(page);
    });
}

/// Returns once every page left before is read. For a submission, with none
/// of the feed's locks held.
pub(super) fn settle() {
    if LEFT.load(Ordering::SeqCst) == 0 {
        return;
    }
    let began = std::time::Instant::now();
    loop {
        let left = LEFT.load(Ordering::SeqCst);
        if left == 0 {
            break;
        }
        if crate::behind::help_one() {
            continue;
        }
        // SAFETY: both values are live, aligned and of one width for the call.
        unsafe {
            crate::fence::wait_on_address(LEFT.as_ptr().cast(), std::ptr::from_ref(&left).cast(), size_of::<u32>(), 1);
        }
    }
    count(3, began.elapsed().as_micros() as u64);
}

/// With the frame line, when in use.
pub(super) fn line(frames: f64) {
    let [left, bytes, helped, us] = std::array::from_fn(|i| COUNTS[i].swap(0, Ordering::Relaxed) as f64 / frames);
    if left > 0.0 {
        tracing::debug!(
            "the fed graphics heap: released pages read by threads of ours per frame: {left:.1} ({:.3} MB), {helped:.1} of them by \
             the submission that waited for them, {us:.0} microseconds",
            bytes / 1e6,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// No thread of ours is started here: the submission that waits reads
    /// the pages, and one another thread is still reading is waited for.
    #[test]
    fn a_submission_goes_on_once_every_page_left_is_read() {
        let read = Arc::new(AtomicU32::new(0));
        settle();
        for _ in 0..3 {
            let read = read.clone();
            leave(move || _ = read.fetch_add(1, Ordering::SeqCst));
        }
        settle();
        assert_eq!(read.load(Ordering::SeqCst), 3);

        let (began, begun) = std::sync::mpsc::channel();
        let slow = read.clone();
        leave(move || {
            began.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            slow.fetch_add(1, Ordering::SeqCst);
        });
        let other = std::thread::spawn(crate::behind::help);
        begun.recv().unwrap();
        settle();
        assert_eq!(read.load(Ordering::SeqCst), 4);
        other.join().unwrap();
    }
}
