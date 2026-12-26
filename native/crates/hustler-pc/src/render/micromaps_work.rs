//! Who works out micromaps, and what is worked out already. The part without the card ([`super::micromaps`]).
//!
//! A place the player comes to has some hundred structures with leaves, and one of them may be a tree that takes as long as fifty others. So
//! several threads take them, the smallest first: whatever is quick is there soon, and nothing waits behind a large one for long.
//!
//! Many are the same: each tree that moves in the wind has a structure of its own, out of the same triangles with the same picture. So
//! what was made is kept for a while, known by a number for all it was made of, and one that comes while its like is being made waits for that.
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

use super::micromaps_bake::Mask;

/// What was made and nobody asked for again is kept up to so many bytes, and so many of them.
const KEPT: u64 = 64 << 20;
const MANY: usize = 2048;

/// The triangles of a structure's geometries with holes, as places in the texture of their corners, and each one's texture.
pub(super) type Leaves = Vec<(Vec<[f32; 6]>, Arc<Mask>)>;

/// Whose micromaps are to be made.
pub(super) struct Work {
    pub(super) entry: u32,
    pub(super) id: u64,
    pub(super) leaves: Leaves,
    /// There as long as the structure is: nothing is made for one that went meanwhile.
    pub(super) there: Weak<()>,
}

impl Work {
    fn triangles(&self) -> usize {
        self.leaves.iter().map(|(t, _)| t.len()).sum()
    }

    /// A number for all that its micromaps depend on.
    fn sum(&self) -> u64 {
        let mut sum = DefaultHasher::new();
        for (triangles, mask) in &self.leaves {
            sum.write_usize(triangles.len());
            sum.write_u64(mask.sum);
            for t in triangles {
                // SAFETY: six numbers without anything between them.
                sum.write(unsafe { std::slice::from_raw_parts(t.as_ptr().cast(), size_of_val(t)) });
            }
        }
        sum.finish()
    }
}

/// The smallest first; of two that are alike the one that came first.
struct Waits(Work, u64);

impl Ord for Waits {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let of = |w: &Waits| (w.0.triangles(), w.1);
        of(other).cmp(&of(self))
    }
}
impl PartialOrd for Waits {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Waits {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Waits {}

/// What became of some work: whose it was, the number of what it was made of, and what was made (`None`: it is not worth any).
pub(super) struct Done<R> {
    pub(super) entry: u32,
    pub(super) id: u64,
    pub(super) sum: u64,
    pub(super) made: Result<Option<Arc<R>>, String>,
}

enum Is<R> {
    /// Somebody makes it, and these want it too.
    Comes(Vec<(u32, u64)>),
    There(Option<Arc<R>>, u64),
}

struct Books<R> {
    waits: BinaryHeap<Waits>,
    came: u64,
    made: HashMap<u64, Is<R>>,
    /// The numbers of what is there, those asked for last at the end; and its bytes.
    order: VecDeque<u64>,
    bytes: u64,
    done: Vec<Done<R>>,
    over: bool,
}

/// See the module.
pub(super) struct Works<R> {
    books: Mutex<Books<R>>,
    more: Condvar,
}

impl<R> Works<R> {
    pub(super) fn new() -> Works<R> {
        let books = Books { waits: BinaryHeap::new(), came: 0, made: HashMap::new(), order: VecDeque::new(), bytes: 0, done: Vec::new(), over: false };
        Works { books: Mutex::new(books), more: Condvar::new() }
    }

    fn books(&self) -> MutexGuard<'_, Books<R>> {
        self.books.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn give(&self, work: Work) {
        let mut b = self.books();
        b.came += 1;
        let turn = b.came;
        b.waits.push(Waits(work, turn));
        drop(b);
        self.more.notify_one();
    }

    /// What was done since the last time.
    pub(super) fn done(&self) -> Vec<Done<R>> {
        std::mem::take(&mut self.books().done)
    }

    /// How many wait for a thread.
    pub(super) fn waiting(&self) -> usize {
        self.books().waits.len()
    }

    /// Whoever works here goes.
    pub(super) fn end(&self) {
        self.books().over = true;
        self.more.notify_all();
    }

    /// Works until the end. `make` answers with what it made and its bytes.
    pub(super) fn work(&self, make: impl Fn(&Work) -> Result<Option<(R, u64)>, String>) {
        loop {
            let work = {
                let mut b = self.books();
                loop {
                    if b.over {
                        return;
                    }
                    if let Some(Waits(work, _)) = b.waits.pop() {
                        if work.there.strong_count() == 0 {
                            continue;
                        }
                        break work;
                    }
                    b = self.more.wait(b).unwrap_or_else(|e| e.into_inner());
                }
            };
            let sum = work.sum();
            {
                let mut b = self.books();
                let b = &mut *b;
                match b.made.get_mut(&sum) {
                    Some(Is::Comes(others)) => {
                        others.push((work.entry, work.id));
                        continue;
                    }
                    Some(Is::There(made, _)) => {
                        b.done.push(Done { entry: work.entry, id: work.id, sum, made: Ok(made.clone()) });
                        b.order.retain(|s| *s != sum);
                        b.order.push_back(sum);
                        continue;
                    }
                    None => _ = b.made.insert(sum, Is::Comes(Vec::new())),
                }
            }
            // (A panic, whatever it were, must not end the thread.)
            let made = catch_unwind(AssertUnwindSafe(|| make(&work))).unwrap_or_else(|_| Err("the making of micromaps panicked".into()));
            let made = made.map(|made| made.map_or((None, 0), |(made, bytes)| (Some(Arc::new(made)), bytes)));
            self.books().is_made(&work, sum, made);
        }
    }
}

impl<R> Books<R> {
    fn is_made(&mut self, work: &Work, sum: u64, made: Result<(Option<Arc<R>>, u64), String>) {
        let others = if let Some(Is::Comes(others)) = self.made.remove(&sum) { others } else { Vec::new() };
        if let Ok((made, bytes)) = &made {
            self.made.insert(sum, Is::There(made.clone(), *bytes));
            self.order.push_back(sum);
            self.bytes += bytes;
        }
        while self.order.len() > 1
            && (self.bytes > KEPT || self.order.len() > MANY)
            && let Some(first) = self.order.pop_front()
        {
            if let Some(Is::There(_, bytes)) = self.made.remove(&first) {
                self.bytes -= bytes;
            }
        }
        for (entry, id) in std::iter::once((work.entry, work.id)).chain(others) {
            self.done.push(Done { entry, id, sum, made: made.clone().map(|m| m.0) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::micromaps_bake::MASK_WORDS;
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    fn mask(word: u32) -> Arc<Mask> {
        let mut words = vec![word; MASK_WORDS + 1];
        words[MASK_WORDS] = 1;
        Arc::new(Mask::new(&words).expect("a texture"))
    }
    fn work(entry: u32, triangles: usize, mask: &Arc<Mask>) -> Work {
        static THERE: std::sync::LazyLock<Arc<()>> = std::sync::LazyLock::new(Arc::default);
        Work { entry, id: u64::from(entry) + 100, leaves: vec![(vec![[0.5; 6]; triangles], mask.clone())], there: Arc::downgrade(&THERE) }
    }
    /// What is done when `many` are.
    fn when(all: &Works<usize>, many: usize) -> Vec<Done<usize>> {
        let mut done = Vec::new();
        while done.len() < many {
            done.extend(all.done());
            std::thread::yield_now();
        }
        done
    }

    #[test]
    fn the_smallest_come_first_and_the_same_is_made_once() {
        let all = Works::<usize>::new();
        let (leaf, other) = (mask(1), mask(2));
        for w in [work(0, 50, &leaf), work(1, 7, &leaf), work(2, 30, &leaf), work(3, 7, &leaf), work(4, 7, &other), work(5, 3, &leaf), work(6, 1, &leaf), work(7, 50, &leaf)] {
            all.give(w);
        }
        // (And one whose structure is gone.)
        all.give(Work { there: Weak::new(), ..work(10, 2, &leaf) });
        assert_eq!(all.waiting(), 9);
        let made = AtomicU32::new(0);
        let make = |w: &Work| {
            made.fetch_add(1, SeqCst);
            match w.triangles() {
                1 => panic!("on purpose"),
                3 => Ok(None),
                n => Ok(Some((n, 1000))),
            }
        };
        std::thread::scope(|s| {
            s.spawn(|| all.work(make));
            let done = when(&all, 8);
            assert_eq!(done.iter().map(|d| d.entry).collect::<Vec<_>>(), [6, 5, 1, 3, 4, 2, 0, 7]);
            assert!(done.iter().all(|d| d.id == u64::from(d.entry) + 100));
            assert!(done[0].made.is_err() && matches!(done[1].made, Ok(None)));
            let is = |i: usize| done[i].made.clone().unwrap().unwrap();
            assert!(Arc::ptr_eq(&is(2), &is(3)) && done[2].sum == done[3].sum && Arc::ptr_eq(&is(6), &is(7)));
            // (The same triangles of another picture are something else.)
            assert!(done[4].sum != done[2].sum && *is(4) == 7);
            assert_eq!(made.load(SeqCst), 6);
            // One that failed is tried again; one that is not worth it stays so.
            all.give(work(8, 1, &leaf));
            all.give(work(9, 3, &leaf));
            when(&all, 2);
            assert_eq!(made.load(SeqCst), 7);
            all.end();
        });
    }

    #[test]
    fn who_comes_while_it_is_made_waits_for_it() {
        let all = Works::<usize>::new();
        let leaf = mask(1);
        let go = std::sync::Barrier::new(2);
        let made = AtomicU32::new(0);
        let make = |w: &Work| {
            if w.triangles() == 9 {
                made.fetch_add(1, SeqCst);
                go.wait();
                go.wait();
            }
            Ok(Some((w.triangles(), KEPT / 2 + 1)))
        };
        std::thread::scope(|s| {
            (0..2).for_each(|_| _ = s.spawn(|| all.work(make)));
            all.give(work(1, 9, &leaf));
            go.wait();
            // The other thread goes on: with the same, which it leaves to the first, and with another.
            all.give(work(2, 9, &leaf));
            all.give(work(3, 20, &leaf));
            assert_eq!(when(&all, 1).iter().map(|d| d.entry).collect::<Vec<_>>(), [3]);
            go.wait();
            assert_eq!(when(&all, 2).iter().map(|d| d.entry).collect::<Vec<_>>(), [1, 2]);
            assert_eq!(made.load(SeqCst), 1);
            // There is not room for both: the one that was there first is gone.
            let b = all.books();
            assert_eq!((b.bytes, b.order.len(), b.made.len()), (KEPT / 2 + 1, 1, 1));
            drop(b);
            all.end();
        });
    }
}
