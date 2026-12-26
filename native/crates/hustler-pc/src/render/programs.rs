//! The pipelines of the engine's pipeline objects ([`super::pipelines`] has them by description).
//!
//! The engine draws with an object of its device's; what it described when it created the object was written down then
//! ([`super::device::described`]). An object's address is used again when it is gone, so the description decides: another one at the same address
//! is another pipeline.
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::ahead::{Beside, Drawn, Wanted};
use super::created;
use super::desc::Pipeline;
use super::fast::Map;
use super::pipelines::{Made, Pipelines};
use super::raw_shadows::Raw;
use super::slow::{self, On};

/// After so many turns (seconds) what was drawn with in them is written down ([`Drawn::lately`]). What a session draws with after the last time is not
/// made ahead in the next one: where the player stopped, a frame then waited a fifth of a second for some fifty pipelines from disk.
const LATELY: u32 = 30;

/// Whether a compute/pixel pair is one of the night-window programs of
/// larp-more-better #437: the distance culling
/// (`CS_DistanceWindowEmissivesCulling`) or one of the five
/// detailed/distant window draws, by exact hash (their names are shared
/// with unrelated materials).
fn window_protected(compute: Option<u64>, pixel: Option<u64>) -> bool {
    compute == Some(0xa1f6_cdf8_8749_60a9)
        || matches!(
            pixel,
            Some(
                0x8174_9e9d_e9a4_8b7b
                    | 0x5661_fc67_ffee_fd94
                    | 0x2dee_c721_a63f_e8a5
                    | 0x7bde_fdfd_e461_f6e3
                    | 0xee41_ebc3_eb3f_bbdc
            )
        )
}

/// What the engine's object stands for.
pub(crate) struct Program {
    pub(super) of: Pipeline,
    /// The engine's words for it.
    words: Arc<[u8]>,
    /// As drawn as a rule, and the form that leaves out pixels of each four ([`super::engine::quad_pixels`]).
    whole: Arc<Made>,
    quad: OnceLock<Arc<Made>>,
    pub(crate) samples: u32,
    pub(crate) sample_mask: u32,
}

/// The words the engine described an object with.
pub(crate) type Describe = Box<dyn Fn(usize) -> Option<Arc<[u8]>> + Send + Sync>;

type Known = (Arc<[u8]>, Option<Arc<Program>>);

pub(crate) struct Programs {
    pub(crate) pipelines: Pipelines,
    pub(crate) raw: Raw,
    describe: Describe,
    by_object: RwLock<Map<usize, Known>>,
    /// Draws wait this long for a pipeline that is not made yet; then they are left out.
    wait: Duration,
    /// The list of what is drawn with, for the next start.
    drawn: Option<Drawn>,
    beside: OnceLock<Beside>,
    pub(crate) counts: Counts,
    failed: Mutex<Vec<String>>,
}

#[derive(Default)]
pub(crate) struct Counts {
    objects: AtomicU64,
    /// Objects nobody described, or whose description says something new.
    unknown: AtomicU64,
    /// Draws and dispatches left out because their pipeline was not there yet, and because there never will be one.
    pub(crate) late: AtomicU64,
    pub(crate) without: AtomicU64,
    /// Draws without their quad mask, because the pipeline for that was not there yet.
    whole: AtomicU64,
    waited_us: AtomicU64,
    /// Asked for because they were drawn with beside one that a draw missed.
    beside: AtomicU64,
}

impl Program {
    /// Its programs' hashes: the compute program's, the mesh or vertex program's, the pixel program's.
    pub(super) fn hashes(&self) -> [Option<u64>; 3] {
        [self.of.compute, self.of.mesh.or(self.of.vertex), self.of.pixel]
    }

    /// Its compute program's hash, where it has one.
    pub(crate) fn compute(&self) -> Option<u64> {
        self.of.compute
    }

    /// Whether this is one of the night-window programs of larp-more-better
    /// #437 (see [`window_protected`]).
    fn window_protected(&self) -> bool {
        window_protected(self.of.compute, self.of.pixel)
    }

    /// Its programs' hashes, for people.
    pub(crate) fn names(&self) -> String {
        let of = &self.of;
        let mut names: Vec<String> = Vec::new();
        for (stage, hash) in [("cs", of.compute), ("ms", of.mesh), ("vs", of.vertex), ("ps", of.pixel)] {
            names.extend(hash.map(|h| format!("{stage}={h:016x}")));
        }
        names.join(" ")
    }
}

impl Programs {
    pub(crate) fn new(pipelines: Pipelines, describe: Describe, wait: Duration) -> Programs {
        Programs { raw: Raw::of(&pipelines), pipelines, describe, by_object: RwLock::default(), wait, drawn: None, beside: OnceLock::new(), counts: Counts::default(), failed: Mutex::default() }
    }

    /// Writes down from now on what is drawn with.
    pub(crate) fn noted_in(self, drawn: Option<Drawn>) -> Programs {
        Programs { drawn, ..self }
    }

    /// Makes what was drawn with in earlier runs, the first of `before` first, and leaves room for what is new. (Behind what a draw waits for.)
    /// `there`: so many were asked for this way already. Returned: how many are now.
    pub(crate) fn ahead(&self, before: &[Wanted], there: usize) -> usize {
        let room = (self.pipelines.most() * 3 / 4).saturating_sub(there);
        before.iter().take(room).for_each(|(of, quad)| drop(self.pipelines.prepare(of, *quad)));
        there + before.len().min(room)
    }

    /// What was drawn with in earlier runs, side by side: a draw that misses one of them has those beside it made too.
    pub(crate) fn were_beside<'a>(&self, all: impl Iterator<Item = &'a Wanted>) {
        let _ = self.beside.set(Beside::new(all, &self.pipelines));
    }

    /// Has the driver compile what is in this PC's own list ([`super::met`]) and not kept yet: some pipelines more after each run. How many that were.
    pub(crate) fn keep(&self, list: &Path) -> usize {
        let all = created::pipelines(list).unwrap_or_default();
        all.iter().filter(|of| self.pipelines.keep(of, false) == Ok(true)).count()
    }

    /// A turn of the pipelines is over ([`Pipelines::turn`]). Now and then it is written down what was drawn with lately.
    ///
    /// # Safety
    /// As there.
    pub(crate) unsafe fn turn(&self, through: &dyn Fn(Instant) -> bool) {
        // SAFETY: the caller's.
        let now = unsafe { self.pipelines.turn(through) };
        if now.is_multiple_of(LATELY)
            && let Some(d) = &self.drawn
        {
            d.lately(&self.pipelines.wanted_since(now - LATELY));
        }
    }

    fn note(&self, of: &Pipeline, quad: bool, words: &[u8]) {
        if let Some(d) = &self.drawn {
            d.note(of, quad, words);
        }
    }

    /// What an API object of the engine's draws with. `None`: nobody knows it.
    pub(crate) fn of(&self, object: usize) -> Option<Arc<Program>> {
        let words = (self.describe)(object)?;
        if let Some((w, p)) = self.by_object.read().unwrap_or_else(|e| e.into_inner()).get(&object)
            && Arc::ptr_eq(w, &words)
        {
            return p.clone();
        }
        let program = match created::pipeline(&words) {
            Ok(of) => {
                let whole = self.pipelines.get(&of, false);
                self.note(&of, false, &words);
                let (samples, sample_mask) = of.graphics.as_ref().map_or((1, 1), |g| (g.samples.Count.max(1), g.sample_mask));
                self.counts.objects.fetch_add(1, Relaxed);
                Some(Arc::new(Program { of, words: words.clone(), whole, quad: OnceLock::new(), samples, sample_mask }))
            }
            Err(why) => {
                self.counts.unknown.fetch_add(1, Relaxed);
                self.say(&format!("a pipeline's description: {why}"));
                None
            }
        };
        self.by_object.write().unwrap_or_else(|e| e.into_inner()).insert(object, (words, program.clone()));
        program
    }

    /// The pipeline to draw with now. `None`: not yet, or never (counted).
    ///
    /// The night-window programs (larp-more-better #437) are waited for
    /// without the bound below: the culling dispatch writes the indirect
    /// window draws' counts, and a skipped one leaves them another frame's,
    /// so the distant windows flicker. Their pixel programs share names
    /// with unrelated surface materials, so they are named by hash here
    /// (the exact Series X programs of `emit::window_rooms` in
    /// `larp-shader`, plus its culling compute program). A protected
    /// pipeline that fails to make is still left out at once (above).
    pub(crate) fn ready<'a>(&self, p: &'a Program, quad: bool) -> Option<&'a Arc<Made>> {
        let with_mask = || {
            self.note(&p.of, true, &p.words);
            self.pipelines.get(&p.of, true)
        };
        let made = if quad { p.quad.get_or_init(with_mask) } else { &p.whole };
        if self.pipelines.want(made) {
            return Some(made);
        }
        if let Some(why) = made.failed() {
            self.counts.without.fetch_add(1, Relaxed);
            self.say(why);
            return None;
        }
        // (It may only have been asked for ahead of its time, or its state went because nobody wanted it for long: now it is wanted.)
        let _ = self.pipelines.get(&p.of, quad);
        // Something begins to fade: until its form for that is there it is drawn whole, for a few frames, and nobody waits.
        if quad && self.pipelines.want(&p.whole) {
            self.counts.whole.fetch_add(1, Relaxed);
            return Some(&p.whole);
        }
        let began = Instant::now();
        // The draws behind this one miss what was drawn with beside it, as a rule, and would wait for one after the other.
        if let Some(beside) = self.beside.get() {
            self.counts.beside.fetch_add(beside.ask(made, &self.pipelines), Relaxed);
        }
        let there = if p.window_protected() {
            // Waited for outright, in slices so a failed making still ends
            // the wait (its maker always finishes, failed or not).
            loop {
                if made.wait(Duration::from_secs(60)).is_some() {
                    break true;
                }
                if made.failed().is_some() {
                    break false;
                }
            }
        } else {
            !self.wait.is_zero() && made.wait(self.wait).is_some()
        };
        self.counts.waited_us.fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        slow::spent(On::Programs, began.elapsed());
        if !there {
            self.counts.late.fetch_add(1, Relaxed);
        }
        there.then_some(made)
    }

    /// Waits for an object's form with the quad mask: a test looks at the first picture, not at one a few frames later.
    #[cfg(test)]
    pub(crate) fn masked_is_there(&self, object: usize) -> bool {
        self.of(object).is_some_and(|p| p.quad.get_or_init(|| self.pipelines.get(&p.of, true)).wait(self.wait).is_some())
    }

    /// Waits for an object's pipeline: without it a dispatch does nothing, and a test would take that for an answer of the card's.
    #[cfg(test)]
    pub(crate) fn is_there(&self, object: usize) -> Result<(), String> {
        let p = self.of(object).ok_or("an object nobody knows")?;
        let there = p.whole.wait(self.wait).is_some();
        there.then_some(()).ok_or_else(|| p.whole.failed().unwrap_or("no pipeline in time").into())
    }

    fn say(&self, why: &str) {
        let mut f = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if f.len() < 40 && !f.iter().any(|w| w == why) {
            tracing::warn!(why, "PC renderer: a pipeline that will not draw");
            f.push(why.to_owned());
        }
    }

    pub(crate) fn waiting(&self) -> u64 {
        self.pipelines.stats().waiting
    }

    pub(crate) fn line(&self) -> String {
        let (c, s) = (&self.counts, self.pipelines.stats());
        let n = |v: &AtomicU64| v.load(Relaxed);
        format!(
            "pipelines: {} objects of the engine's ({} not understood), {} made in {:.0} ms of threads (longest {:.0} ms), {} of them from disk in {:.0} ms, {} gone again ({} \
             may stay), {} waiting, {} failed; \
             {} draws left out until theirs is there, {} for good, {} whole meanwhile; waited {} ms, and {} were made with one that was missed; {} root signatures; {}; {} drawn with so far, in all runs; {}; {}, {}",
            n(&c.objects),
            n(&c.unknown),
            s.made,
            s.milliseconds,
            s.longest_milliseconds,
            s.from_disk,
            s.from_disk_milliseconds,
            s.gone,
            self.pipelines.most(),
            s.waiting,
            s.failed,
            n(&c.late),
            n(&c.without),
            n(&c.whole),
            n(&c.waited_us) / 1000,
            n(&c.beside),
            s.signatures,
            self.pipelines.kept(),
            self.drawn.as_ref().map_or(0, Drawn::len),
            self.raw.line(),
            super::meshtrim::line(),
            super::through::line(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::window_protected;

    /// The night-window programs (larp-more-better #437) and no neighbours.
    #[test]
    fn the_window_programs_are_protected_by_hash() {
        assert!(window_protected(Some(0xa1f6_cdf8_8749_60a9), None));
        for hash in [0x8174_9e9d_e9a4_8b7b, 0x5661_fc67_ffee_fd94, 0x2dee_c721_a63f_e8a5, 0x7bde_fdfd_e461_f6e3, 0xee41_ebc3_eb3f_bbdc] {
            assert!(window_protected(None, Some(hash)), "{hash:016x}");
        }
        assert!(!window_protected(None, Some(0xee41_ebc3_eb3f_bbdd)));
        assert!(!window_protected(Some(0xa1f6_cdf8_8749_60a8), None));
        assert!(!window_protected(None, None));
    }
}
