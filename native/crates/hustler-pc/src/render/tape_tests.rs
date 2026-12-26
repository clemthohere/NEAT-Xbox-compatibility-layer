use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use super::*;

/// A tape with a player of its own that stops when told to.
struct Played {
    tape: &'static Tape,
    player: Option<std::thread::JoinHandle<()>>,
    over: Arc<AtomicBool>,
}

impl Played {
    fn new() -> Played {
        let tape: &'static Tape = Box::leak(Box::new(Tape::new()));
        let over = Arc::new(AtomicBool::new(false));
        let ends = over.clone();
        let player = std::thread::spawn(move || {
            let mut list = None;
            while !ends.load(Relaxed) {
                // SAFETY: the tape's one player.
                unsafe { tape.play(&mut list) };
            }
        });
        Played { tape, player: Some(player), over }
    }

    /// `f` with a copy of `with`, on the player.
    fn put<T>(&self, with: &[T], f: impl FnOnce(&[T]) + 'static, now: bool) {
        // SAFETY: this thread is the one that records; what `f` has is its own.
        unsafe { self.tape.put(with, move |_: &mut Option<Api>, with: &[T]| f(with), now) };
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        let over = self.over.clone();
        self.put::<u64>(&[], move |_| over.store(true, Relaxed), true);
        self.player.take().unwrap().join().unwrap();
    }
}

#[test]
fn everything_is_played_once_and_in_order_however_long_it_is() {
    let t = Played::new();
    let next = Arc::new(AtomicUsize::new(0));
    // (Lengths that leave the ring's end in every way; some twenty times round it.)
    let mut words = 0;
    let mut n = 0usize;
    while words < 20 * WORDS {
        let len = match n % 1000 {
            0 => LONGEST - 16,
            k => k * 7 % 61,
        };
        let with: Vec<u32> = (0..2 * len as u32).map(|i| i ^ n as u32).collect();
        let (seen, dropped) = (next.clone(), Arc::new(()));
        t.put(
            &with,
            move |with: &[u32]| {
                assert_eq!(seen.fetch_add(1, Relaxed), n);
                assert!(with.len() == 2 * len && with.iter().enumerate().all(|(i, w)| *w == i as u32 ^ n as u32));
                drop(dropped);
            },
            n % 5 == 0,
        );
        (words, n) = (words + len + 4, n + 1);
    }
    t.tape.settle();
    assert_eq!(next.load(Relaxed), n);
}

#[test]
fn a_player_that_slept_is_woken_and_whoever_needs_it_waits() {
    let t = Played::new();
    let done = Arc::new(AtomicUsize::new(0));
    for n in 1..=20 {
        std::thread::sleep(Duration::from_millis(3));
        let its = done.clone();
        let play = move |_: &[u64]| {
            std::thread::sleep(Duration::from_millis(2));
            its.store(n, Relaxed);
        };
        // What it was told of is played without another word, and what it was not told of when somebody needs it.
        t.put(&[], play, n % 2 == 0);
        if n % 2 == 0 {
            spin(|| done.load(Relaxed) == n);
        } else {
            t.tape.settle();
            assert_eq!(done.load(Relaxed), n);
        }
    }
}

#[test]
fn there_is_only_so_much_room() {
    let t = Played::new();
    let held = Arc::new(AtomicBool::new(true));
    let its = held.clone();
    t.put::<u64>(&[], move |_| spin(|| !its.load(Relaxed)), true);
    let done = Arc::new(AtomicUsize::new(0));
    let opens = held.clone();
    let key = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        opens.store(false, Relaxed);
    });
    // Five of these do not fit: the last ones wait until the first is played.
    let big = vec![7u64; LONGEST - 16];
    for _ in 0..5 {
        let (its, held) = (done.clone(), held.clone());
        let play = move |with: &[u64]| {
            assert!(!held.load(Relaxed) && with.iter().all(|w| *w == 7));
            its.fetch_add(1, Relaxed);
        };
        t.put(&big, play, false);
    }
    assert!(!held.load(Relaxed), "it wrote over what was not played");
    t.tape.settle();
    assert_eq!(done.load(Relaxed), 5);
    key.join().unwrap();
}
