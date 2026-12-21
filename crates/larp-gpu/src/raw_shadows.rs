//! The shadows of the sun and of the lamps raw to DLSS Ray Reconstruction while that upscales, and
//! as before otherwise (`LARP_RAW_SHADOWS`).
//!
//! Ray Reconstruction averages the noise of single rays over the frames by itself, but takes for
//! part of the scene what a filter in front of it has smeared over several pixels. So while it
//! upscales, the programs of these shadows run in their raw versions (`shaders/replace/raw`):
//! compact traces with no history and no spatial filter, writing directly to the final shadow
//! targets, and the redundant blur/dilate passes after them are skipped before binding (`Chains::skip`).
//! Whenever it does not (off in the settings, the frames the layer upscales with DLSS SR in its
//! place, FSR or XeSS), the programs run as before: the replacements of `shaders/replace` and all
//! game post-passes.
//!
//! The game makes each of the two shadows with a chain of compute programs in one list, traces
//! first, then dilate/copy helpers and one or two blurs ([`Group`]). Which version is right changes
//! while the game runs: the player turns Ray Reconstruction on or off in the settings, and for some
//! frames at a load or a cut the layer itself upscales with DLSS SR in its place. So both versions
//! of each raw-compiled program are made into pipelines when the game has the program's made, and
//! `dispatch` / `execute_indirect` / `bind` pick or skip them (`crate::draw::State`). The
//! replacement is the host pipeline's own (`crate::shader_replace`); the raw version ([`Program`]) is
//! a second pipeline under the same root signature: only the code differs, so what is bound for the
//! one serves the other. Non-replaced post-passes skipped in raw mode carry a [`Program`] with
//! `raw: None` and build no second pipeline.
//!
//! What one program leaves for the next is not the same in the two ways. So the first trace of a
//! chain decides for all of it ([`Chain`]), the sun's and the lamps' each for itself ([`Chains`]).
//!
//! `LARP_RAW_SHADOWS`: `0` or `off`, never raw; `sun`, only the sun's, the lamps' as before; anything
//! else, or unset, both ([`Mode`]).

use std::sync::{Once, OnceLock};
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};

use larp_shader::emit::HostShader;
use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;
use windows::core::{IUnknown, Interface};

/// What `LARP_RAW_SHADOWS` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// `0` or `off`: never raw, the programs as before.
    Off,
    /// `sun`: the sun's shadows raw while Ray Reconstruction upscales, the lamps' as before.
    Sun,
    /// Anything else, or unset: both.
    Both,
}

impl Mode {
    /// The mode of the variable's value (`None`: not set).
    fn of(value: Option<&str>) -> Mode {
        match value.map(str::trim) {
            Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => Mode::Off,
            Some(v) if v.eq_ignore_ascii_case("sun") => Mode::Sun,
            _ => Mode::Both,
        }
    }

    /// Whether `group` goes raw in this mode while Ray Reconstruction upscales.
    pub(crate) fn covers(self, group: Group) -> bool {
        match self {
            Mode::Off => false,
            Mode::Sun => group == Group::Sun,
            Mode::Both => true,
        }
    }
}

/// `LARP_RAW_SHADOWS`, read once: at the start, where the replacements' folder is read
/// (`crate::shader_replace::open`), and logged then.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = Mode::of(std::env::var("LARP_RAW_SHADOWS").ok().as_deref());
        let what = match mode {
            Mode::Off => "off (LARP_RAW_SHADOWS), the sun's and the lamps' as before",
            Mode::Sun => {
                "the sun's raw while Ray Reconstruction upscales, the lamps' as before (LARP_RAW_SHADOWS=sun)"
            }
            Mode::Both => {
                "the sun's and the lamps' raw while Ray Reconstruction upscales, as before otherwise"
            }
        };
        tracing::info!("raw shadows: {what}");
        mode
    })
}

/// Parses `LARP_SUN_LEAF_SHADOWS` (`0` or `off` disables; default on).
fn sun_leaf_shadows_of(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), Some(v) if v == "0" || v.eq_ignore_ascii_case("off"))
}

/// Whether raw sun traces run per-triangle vertex-UV alpha testing on non-opaque near shadow
/// foliage (`LARP_SUN_LEAF_SHADOWS`, default on; `0` or `off` disables).
pub(crate) fn sun_leaf_shadows() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = sun_leaf_shadows_of(std::env::var("LARP_SUN_LEAF_SHADOWS").ok().as_deref());
        if !on {
            tracing::info!(
                "sun leaf shadows: off (LARP_SUN_LEAF_SHADOWS), committing class-3 near shadow triangles solid as before"
            );
        }
        on
    })
}

/// Logs once when raw sun shadows first activate vertex-UV alpha testing on near shadow foliage.
pub(crate) fn note_sun_leaf_active() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            "sun shadows: vertex-UV alpha testing near shadow foliage (LARP_SUN_LEAF_SHADOWS)"
        );
    });
}

/// The shadows that go raw, each made by a chain of programs of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Group {
    Sun,
    Lamps,
}

/// The sun's raw-compiled programs: three traces (at half, a quarter and an eighth of the rate),
/// the blur along the rows, and the blur down the columns. Their order gives their bits in
/// [`Run::made`]; [`Group::hashes`] returns only these.
///
/// The two blur passes run their raw PSOs (`shaders/replace/raw/raw.hlsli`) instead of being
/// skipped: non-SSS pixels pass through untouched for DLSS Ray Reconstruction, while skin/SSS
/// pixels get a separable depth+normal+material bilateral pre-filter before the game's pre-RR
/// SSSS pass.
const SUN: [(&str, Part); 5] = [
    ("ffd9788ba9fec033", Part::Trace),
    ("693d1d787d4a22eb", Part::Trace),
    ("7ec122fc9eedf367", Part::Trace),
    ("c256ba4a5ae07ebe", Part::First),
    ("58eaf4a171102e0a", Part::Last),
];

/// Non-replaced sun post-passes skipped in raw mode (no raw `.dxil`, no extra PSO).
const SUN_EXTRA: [(&str, Part); 1] = [
    // 3x blur radius dilate.
    ("7f2808ba4a8ce8ad", Part::Skip),
];

/// The lamps' raw-compiled programs: four traces (at an eighth, a quarter, half and full rate),
/// and the two forms of their blur (`b1eb5db3` unpacked, `c0782359` packed).
const LAMPS: [(&str, Part); 6] = [
    ("96ccb14ef981fd85", Part::Trace),
    ("0e64f14fae060d04", Part::Trace),
    ("002e93a6cc2aa355", Part::Trace),
    ("dbdbf36298727135", Part::Trace),
    ("b1eb5db361c10621", Part::SkipLast),
    ("c07823591d4c66c0", Part::Last),
];

/// Non-replaced lamp post-passes skipped in raw unpacked mode, plus the packed-mode trace sentinel
/// (`07c93bfb77fecebb`), which disables post-pass skipping whenever packed mode runs.
const LAMPS_EXTRA: [(&str, Part); 5] = [
    // Packed lamp trace: not dispatched in unpacked mode; disables post-pass skipping when run.
    ("07c93bfb77fecebb", Part::Packed),
    // Copy vtable.
    ("2818f3c910f74e70", Part::Skip),
    // 3x denoise dilate (must be skipped whenever b1eb5db3 is skipped).
    ("03546d9c50d82518", Part::Skip),
    // Copy denoise info.
    ("2f0101814913d7df", Part::Skip),
    // Clear denoise info (runs right after b1eb5db3).
    ("16a299aaa23d8bfb", Part::SkipAfter),
];

impl Group {
    pub(crate) const ALL: [Group; 2] = [Group::Sun, Group::Lamps];

    /// Its raw-compiled programs (compute), each with its place in the chain, in the order of
    /// their bits in [`Run::made`].
    fn programs(self) -> &'static [(&'static str, Part)] {
        match self {
            Group::Sun => &SUN,
            Group::Lamps => &LAMPS,
        }
    }

    /// Its non-raw-compiled passes: skippable game post-passes and the packed-mode sentinel.
    fn extras(self) -> &'static [(&'static str, Part)] {
        match self {
            Group::Sun => &SUN_EXTRA,
            Group::Lamps => &LAMPS_EXTRA,
        }
    }

    /// The hashes of its programs that have a raw version in `shader-replace/raw/`.
    pub(crate) fn hashes(self) -> impl Iterator<Item = &'static str> {
        self.programs().iter().map(|&(hash, _)| hash)
    }

    /// For the log.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Group::Sun => "sun shadows",
            Group::Lamps => "lamp shadows",
        }
    }

    fn run(self) -> &'static Run {
        &RUN[self as usize]
    }
}

/// The place of a program in its group's chain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    /// A trace with a raw version; begins a chain.
    Trace,
    /// Packed lamp trace (`07c93bfb77fecebb`): disables post-pass skipping for its chain so
    /// packed helpers and `c0782359` still run (while `c0782359` may still use its raw PSO).
    Packed,
    /// A non-replaced helper pass between traces and blur, skipped in raw mode.
    Skip,
    /// The sun's blur along the rows (`c256ba4a5ae07ebe`): runs its raw PSO (skin-only bilateral
    /// pre-filter + raw passthrough for non-SSS) and pins the chain state for [`Part::Last`] so a
    /// split-list RR toggle between blur X and blur Y never mixes raw and game blurs.
    First,
    /// A final blur skipped in raw mode (`b1eb5db361c10621`), ending the chain (`Chain::Over`).
    /// Retains its raw PSO as fallback when post-pass skipping is off.
    SkipLast,
    /// A final blur that is not skipped (`58eaf4a171102e0a`, `c07823591d4c66c0`), ending the
    /// chain and using its raw PSO when raw.
    Last,
    /// A non-replaced cleanup pass right after the final blur (`16a299aaa23d8bfb`), skipped when
    /// the chain is raw with post-pass skipping active.
    SkipAfter,
}

impl Part {
    /// Whether this pass can be skipped before binding when its chain runs raw.
    fn skippable(self) -> bool {
        matches!(self, Part::Skip | Part::SkipLast | Part::SkipAfter)
    }

    /// The group and the part of compute program `hash`, and its bit in the group's [`Run::made`]
    /// (`0` for non-raw-compiled extras).
    fn of(hash: &str) -> Option<(Group, Part, u8)> {
        Group::ALL.into_iter().find_map(|group| {
            if let Some(at) = group.programs().iter().position(|&(program, _)| program == hash) {
                return Some((group, group.programs()[at].1, 1 << at));
            }
            group
                .extras()
                .iter()
                .find(|&&(program, _)| program == hash)
                .map(|&(_, part)| (group, part, 0))
        })
    }
}

/// The bits of all of `group`'s raw-compiled programs.
fn all(group: Group) -> u8 {
    (1 << group.programs().len()) - 1
}

/// What a group's programs did in this run.
struct Run {
    /// The raw-compiled programs whose pipelines succeeded, a bit each ([`ready`]). A refused
    /// pipeline never sets its bit.
    made: AtomicU8,
    /// One of them could not be made for the raw way: the group stays as before for this run.
    refused: AtomicBool,
    /// How its last chain went ([`AS_BEFORE`], [`RAW`], or [`RAW_PACKED`]), 0 before the first.
    last: AtomicU8,
    /// Pinned decision of the last [`Part::First`] (`c256ba4a`, encoded as [`AS_BEFORE`],
    /// [`RAW`], or [`RAW_PACKED`]; `0` when none is pending), consumed by [`Part::Last`]
    /// (`58eaf4a1`) so a split-list RR toggle between blur X and blur Y can never run raw X with
    /// game Y (or vice versa).
    blur_skip: AtomicU8,
    /// The changes between raw and as-before, for the log.
    changes: AtomicU64,
}

impl Run {
    const fn new() -> Run {
        Run {
            made: AtomicU8::new(0),
            refused: AtomicBool::new(false),
            last: AtomicU8::new(0),
            blur_skip: AtomicU8::new(0),
            changes: AtomicU64::new(0),
        }
    }

    fn encode_state(raw: bool, skip_post: bool) -> u8 {
        match (raw, skip_post) {
            (false, _) => AS_BEFORE,
            (true, true) => RAW,
            (true, false) => RAW_PACKED,
        }
    }

    fn decode_state(code: u8) -> (bool, bool) {
        match code {
            RAW => (true, true),
            RAW_PACKED => (true, false),
            _ => (false, false),
        }
    }

    fn pin_blur(&self, raw: bool, skip_post: bool) {
        self.blur_skip.store(Self::encode_state(raw, skip_post), Release);
    }

    fn clear_blur(&self) {
        self.blur_skip.store(0, Release);
    }

    /// Last chain state for `part`: for [`Part::Last`], honours a pinned [`Part::First`] decision
    /// ahead of `self.last`.
    fn last_for(&self, part: Part) -> (bool, bool) {
        if part == Part::Last {
            let pinned = self.blur_skip.load(Acquire);
            if pinned != 0 {
                return Self::decode_state(pinned);
            }
        }
        Self::decode_state(self.last.load(Relaxed))
    }

    /// Records the build outcome of one raw-compiled program: sets its bit only on success, and
    /// marks the group refused on failure (both with `Release` ordering for [`Self::allowed`]).
    fn record_build(&self, bit: u8, ok: bool) {
        if ok {
            self.made.fetch_or(bit, Release);
        } else {
            self.refused.store(true, Release);
        }
    }

    /// Whether `group`'s pipelines built so far permit a chain to go raw.
    fn allowed(&self, group: Group) -> bool {
        ready(group, self.made.load(Acquire)) && !self.refused.load(Acquire)
    }
}

/// The sun's, then the lamps' ([`Group`] as an index).
static RUN: [Run; 2] = [Run::new(), Run::new()];
const AS_BEFORE: u8 = 1;
const RAW: u8 = 2;
const RAW_PACKED: u8 = 3;

/// Whether the pipelines of `group` made so far (`made`, [`Run::made`]) let a chain of it go raw.
///
/// The sun's: only once all five are made, so that no chain goes raw while one of its programs may
/// still turn out to have no usable raw version.
///
/// The lamps' are not waited for: at some settings the game may never have the pipeline of one of
/// their six programs made (`c07823591d4c66c0`, or a trace of a rate it does not use), and lamps that
/// waited for all six would then never go raw. That is safe because a program whose pipeline is not
/// made cannot be bound, so no chain runs it; one made later in the run is made with its raw version,
/// or that is refused and [`Run::refused`] holds the lamps as before from then on.
fn ready(group: Group, made: u8) -> bool {
    match group {
        Group::Sun => made == all(Group::Sun),
        Group::Lamps => true,
    }
}

/// One of the programs of a group, as its host pipeline keeps it.
pub(crate) struct Program {
    group: Group,
    part: Part,
    /// The pipeline of its raw version. None for non-raw-compiled post-passes/sentinels, where
    /// the same program serves both ways, or where the raw version could not be made (its group
    /// is then refused).
    raw: Option<(ID3D12PipelineState, Option<IUnknown>)>,
}

impl Program {
    /// Whether this program is one of the sun's three trace passes (`ffd9788b`, `693d1d78`,
    /// `7ec122fc`).
    pub(crate) fn is_sun_trace(&self) -> bool {
        self.group == Group::Sun && self.part == Part::Trace
    }

    /// What a host pipeline of compute program `hash` keeps for the choice: nothing for any other
    /// program, for a group `LARP_RAW_SHADOWS` leaves as before, or for one whose raw versions are not
    /// all in the replacements' folder (`crate::shader_replace::raw_ready`). `host` is the interface
    /// it was made with, `replaced` whether with its replacement; `make` makes a pipeline like it with
    /// other code.
    pub(crate) fn of(
        hash: &str,
        replaced: bool,
        host: &HostShader,
        make: impl FnOnce(&[u8]) -> windows::core::Result<ID3D12PipelineState>,
    ) -> Option<Box<Program>> {
        let (group, part, bit) = Part::of(hash)?;
        if !mode().covers(group) || !crate::shader_replace::raw_ready(group) {
            return None;
        }
        // Skippable-only passes and the packed-mode sentinel have no raw `.dxil` and need no
        // second pipeline; they never require `replaced` and never refuse their group.
        if bit == 0 {
            return Some(Box::new(Program { group, part, raw: None }));
        }
        // The raw version runs with what is bound for the replacement: with the translation in its
        // place, nothing it binds is known to be there.
        let code = if replaced {
            crate::shader_replace::raw_code(hash, host)
        } else {
            Err("the translation runs in place of the replacement".to_owned())
        };
        let built = code.and_then(|code| code.map(|code| make(code).map_err(|e| e.to_string())).transpose());
        let run = group.run();
        let raw = match built {
            Ok(raw) => {
                run.record_build(bit, true);
                raw
            }
            Err(why) => {
                run.record_build(bit, false);
                tracing::warn!(hash, "{}: never raw in this run, a program for that is not usable: {why}", group.name());
                None
            }
        };
        let raw = raw.map(|pso| {
            let unk = pso.cast::<IUnknown>().ok();
            (pso, unk)
        });
        Some(Box::new(Program { group, part, raw }))
    }
}

/// How the shadows a list makes now go: the chain of each group ([`Chain`]), apart, as the game may
/// run the sun's programs and the lamps' in one list.
///
/// Can a frame mix the two ways? Each chain goes one way. The chains of one frame, in one list or in
/// several that threads record side by side, differ only where [`crate::rr::cleans`] changes while the
/// frame's lists are recorded; where a blur runs in a list with no trace of its group before it (it
/// goes as the group's last chain did, which may be another list's, of the frame before); and where a
/// program made in the middle of the run has no usable raw version (the chain under way binds it as
/// before, and [`decide`] keeps every later chain as before). Each is the change of one moment: in the
/// next frame all chains of a group go the same way again, so a mix is not seen for more than one
/// frame. Nor is it garbage then: a raw blur passes on what the game's traces left, unblurred, and the
/// game's blur blurs the raw rays as it blurs its own traces' words; for the lamps, whose traces run
/// light by light, a mix between lights only gives one light's shadow more noise than another's.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Chains {
    sun: Chain,
    lamps: Chain,
}

impl Chains {
    /// Whether `program`'s dispatch should be skipped entirely (before binding and indirect-arg
    /// clamping) because its group's chain is currently raw with post-pass skipping active.
    ///
    /// Mutates the chain only when returning `true`. When returning `false`, the caller proceeds
    /// to `bind()` where [`Self::pipeline`] advances the chain once.
    pub(crate) fn skip(&mut self, program: &Program) -> bool {
        self.skip_with(program.group, program.part, program.group.run())
    }

    fn skip_with(&mut self, group: Group, part: Part, run: &Run) -> bool {
        self.try_skip(group, part, |_| run.last_for(part))
    }

    fn try_skip(
        &mut self,
        group: Group,
        part: Part,
        last: impl FnOnce(Group) -> (bool, bool),
    ) -> bool {
        let chain = match group {
            Group::Sun => &mut self.sun,
            Group::Lamps => &mut self.lamps,
        };
        let (next, skipped) = chain.try_skip(part, || last(group));
        *chain = next;
        skipped
    }

    /// The pipeline to bind for `program` in place of its host pipeline's own: that of its raw
    /// version, where its group's chain goes raw and the program has one.
    pub(crate) fn pipeline<'p>(
        &mut self,
        program: &'p Program,
    ) -> Option<&'p (ID3D12PipelineState, Option<IUnknown>)> {
        let raw = self.step_with(program.group, program.part, program.group.run(), |group, skip_post| {
            decide(group, skip_post)
        });
        program.raw.as_ref().filter(|_| raw)
    }

    fn step_with(
        &mut self,
        group: Group,
        part: Part,
        run: &Run,
        decide_fn: impl FnOnce(Group, bool) -> bool,
    ) -> bool {
        let skip_post = part != Part::Packed;
        let raw = self.step(
            group,
            part,
            |group| decide_fn(group, skip_post),
            |_| run.last_for(part),
        );
        if part == Part::Packed && raw {
            let _ = run.last.compare_exchange(RAW, RAW_PACKED, Relaxed, Relaxed);
        }
        if part == Part::First {
            let chain = match group {
                Group::Sun => self.sun,
                Group::Lamps => self.lamps,
            };
            let skip_post = match chain {
                Chain::Runs { skip_post, .. } | Chain::Over { skip_post, .. } => skip_post,
                Chain::Before => false,
            };
            run.pin_blur(raw, skip_post);
        } else if part == Part::Last {
            run.clear_blur();
        }
        raw
    }

    /// [`Chain::step`] of `group`'s chain, for a program of it that is bound as `part`.
    fn step(
        &mut self,
        group: Group,
        part: Part,
        decide: impl FnOnce(Group) -> bool,
        last: impl FnOnce(Group) -> (bool, bool),
    ) -> bool {
        let chain = match group {
            Group::Sun => &mut self.sun,
            Group::Lamps => &mut self.lamps,
        };
        let (next, raw) = chain.step(part, || decide(group), || last(group));
        *chain = next;
        raw
    }
}

/// How the programs of one group's shadows go that a list runs now.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Chain {
    /// None ran yet.
    #[default]
    Before,
    /// The chain is on its way: whether raw, and whether skippable post-passes are skipped.
    Runs { raw: bool, skip_post: bool },
    /// Its last blur ran (or was skipped): whether raw, and whether post-passes (including
    /// `SkipAfter`) are skipped.
    Over { raw: bool, skip_post: bool },
}

impl Chain {
    /// Checks whether `part` should be skipped before binding. Mutates the chain only when
    /// returning `true`; returning `false` leaves `self` unchanged so [`Self::step`] in `bind()`
    /// advances the chain exactly once.
    fn try_skip(self, part: Part, last: impl FnOnce() -> (bool, bool)) -> (Chain, bool) {
        if !part.skippable() {
            return (self, false);
        }
        let (raw, skip_post) = match (self, part) {
            (Chain::Runs { raw, skip_post }, _) => (raw, skip_post),
            (Chain::Over { raw, skip_post }, Part::SkipLast | Part::SkipAfter) => (raw, skip_post),
            (Chain::Before | Chain::Over { .. }, _) => last(),
        };
        if !(raw && skip_post) {
            return (self, false);
        }
        let next = if matches!(part, Part::SkipLast | Part::SkipAfter) {
            Chain::Over { raw: true, skip_post: true }
        } else {
            Chain::Runs { raw: true, skip_post: true }
        };
        (next, true)
    }

    /// The chain once `part` is bound, and whether that goes raw. A trace that begins a chain asks
    /// `decide`; a blur/helper with no trace before it in its list goes as the `last` chain did,
    /// whose traces it most likely follows. A last blur or cleanup bound after a last blur keeps
    /// the way: the same one bound again (its dispatch was dropped, or comes in parts), the lamps'
    /// second form after the first, or `16a299aa` right after `b1eb5db3`.
    fn step(
        self,
        part: Part,
        decide: impl FnOnce() -> bool,
        last: impl FnOnce() -> (bool, bool),
    ) -> (Chain, bool) {
        let (raw, skip_post) = match (self, part) {
            (Chain::Runs { raw, .. }, Part::Packed) => (raw, false),
            (_, Part::Packed) => (decide(), false),
            (Chain::Runs { raw, skip_post }, _) => (raw, skip_post),
            (Chain::Over { raw, skip_post }, Part::Last | Part::SkipLast | Part::SkipAfter) => {
                (raw, skip_post)
            }
            (_, Part::Trace) => (decide(), true),
            (_, Part::Skip | Part::First | Part::SkipLast | Part::Last | Part::SkipAfter) => {
                last()
            }
        };
        let next = if matches!(part, Part::Last | Part::SkipLast | Part::SkipAfter) {
            Chain::Over { raw, skip_post }
        } else {
            Chain::Runs { raw, skip_post }
        };
        (next, raw)
    }
}

/// Whether a chain of `group` that begins now goes raw: while Ray Reconstruction upscales
/// ([`crate::rr::cleans`]), once its pipelines are [`ready`] and none was refused.
fn decide(group: Group, skip_post: bool) -> bool {
    let run = group.run();
    let raw = run.allowed(group) && crate::rr::cleans();
    let now = Run::encode_state(raw, skip_post);
    let prev = run.last.swap(now, Relaxed);
    if prev == 0 || (prev != AS_BEFORE) != raw {
        let changes = run.changes.fetch_add(1, Relaxed) + 1;
        if changes <= 10 || changes.is_multiple_of(100) {
            let way = if raw { "raw, Ray Reconstruction cleans them" } else { "as before" };
            tracing::info!(changes, "{}: {way}", group.name());
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::{Chain, Chains, Group, Mode, Part, Run, all, ready, sun_leaf_shadows_of};

    /// What a dispatch does under `draw.rs`'s `skip()` -> `bind()/pipeline()` flow.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Action {
        /// Skipped before `bind()` and indirect-arg clamping.
        Skipped,
        /// Bound and dispatched; `true` selects raw PSO (if present), `false` normal PSO.
        Run(bool),
    }

    /// Runs `parts` of one group in one list through `try_skip` then `step` (if not skipped),
    /// matching `State::dispatch` / `State::execute_indirect` + `State::bind`.
    fn run_dispatch(parts: &[Part], answers: &[bool], last: (bool, bool)) -> Vec<Action> {
        let mut answers = answers.iter();
        let mut chain = Chain::default();
        let went = parts
            .iter()
            .map(|&part| {
                let (next, skipped) = chain.try_skip(part, || last);
                chain = next;
                if skipped {
                    return Action::Skipped;
                }
                let (next, raw) =
                    chain.step(part, || *answers.next().expect("asked once a chain"), || last);
                chain = next;
                Action::Run(raw)
            })
            .collect();
        assert!(answers.next().is_none(), "every answer was asked for");
        went
    }

    #[test]
    fn the_programs_have_their_groups_parts_and_a_bit_each() {
        use Part::{First, Last, Packed, Skip, SkipAfter, SkipLast, Trace};
        let sun = ["ffd9788ba9fec033", "693d1d787d4a22eb", "7ec122fc9eedf367", "c256ba4a5ae07ebe", "58eaf4a171102e0a"];
        let lamps = [
            "96ccb14ef981fd85",
            "0e64f14fae060d04",
            "002e93a6cc2aa355",
            "dbdbf36298727135",
            "b1eb5db361c10621",
            "c07823591d4c66c0",
        ];
        let of = |hashes: &[&str], group: Group| {
            let found: Vec<_> = hashes.iter().map(|hash| Part::of(hash).expect("one of the group's")).collect();
            assert!(found.iter().all(|&(g, _, _)| g == group), "{group:?}");
            assert_eq!(found.iter().fold(0u8, |bits, &(_, _, bit)| bits | bit), all(group));
            assert_eq!(found.iter().map(|(_, _, bit)| bit.count_ones()).sum::<u32>() as usize, hashes.len());
            assert_eq!(Group::hashes(group).collect::<Vec<_>>(), hashes);
            found.into_iter().map(|(_, part, _)| part).collect::<Vec<_>>()
        };
        assert_eq!(of(&sun, Group::Sun), [Trace, Trace, Trace, First, Last]);
        assert_eq!(of(&lamps, Group::Lamps), [Trace, Trace, Trace, Trace, SkipLast, Last]);
        assert_eq!((all(Group::Sun), all(Group::Lamps)), (0x1f, 0x3f));

        // Non-raw-compiled extras: bit 0, not in Group::hashes().
        let extras = [
            ("7f2808ba4a8ce8ad", Group::Sun, Skip),
            ("07c93bfb77fecebb", Group::Lamps, Packed),
            ("2818f3c910f74e70", Group::Lamps, Skip),
            ("03546d9c50d82518", Group::Lamps, Skip),
            ("2f0101814913d7df", Group::Lamps, Skip),
            ("16a299aaa23d8bfb", Group::Lamps, SkipAfter),
        ];
        let all_raw: Vec<_> = Group::ALL.into_iter().flat_map(Group::hashes).collect();
        for (hash, group, part) in extras {
            assert_eq!(Part::of(hash), Some((group, part, 0)), "{hash}");
            assert!(!all_raw.contains(&hash), "{hash} must not be in Group::hashes()");
        }
        assert!(Part::of("191ecaed66eea3b1").is_none());
    }

    #[test]
    fn the_sun_waits_for_its_five_pipelines_and_the_lamps_for_none() {
        assert!(ready(Group::Sun, 0x1f));
        for made in [0, 0x0f, 0x1e, 0x17] {
            assert!(!ready(Group::Sun, made), "{made:#x}");
        }
        for made in [0, 0x01, 0x0f, 0x2f, 0x3f] {
            assert!(ready(Group::Lamps, made), "{made:#x}");
        }
    }

    #[test]
    fn refused_program_never_sets_made_bit_or_allows_raw() {
        let sun = Run::new();
        for i in 0..4 {
            sun.record_build(1 << i, true);
        }
        assert!(!sun.allowed(Group::Sun));
        // 5th sun program fails: bit 4 must NOT be set and refused must block raw.
        sun.record_build(1 << 4, false);
        assert_eq!(sun.made.load(std::sync::atomic::Ordering::Acquire), 0x0f);
        assert!(!sun.allowed(Group::Sun));

        let sun_ok = Run::new();
        for i in 0..5 {
            sun_ok.record_build(1 << i, true);
        }
        assert!(sun_ok.allowed(Group::Sun));

        let lamps = Run::new();
        assert!(lamps.allowed(Group::Lamps));
        lamps.record_build(1 << 2, false);
        assert_eq!(lamps.made.load(std::sync::atomic::Ordering::Acquire), 0);
        assert!(!lamps.allowed(Group::Lamps));
    }

    #[test]
    fn sun_chain_skips_dilate_and_runs_raw_blurs_when_raw() {
        use Action::{Run, Skipped};
        use Part::{First, Last, Skip, Trace};
        let frame = [Trace, Trace, Trace, Skip, Skip, Skip, First, Last];
        assert_eq!(
            run_dispatch(&frame, &[true], (false, false)),
            [Run(true), Run(true), Run(true), Skipped, Skipped, Skipped, Run(true), Run(true)]
        );
        assert_eq!(run_dispatch(&frame, &[false], (true, true)), [Run(false); 8]);

        // Two frames in one list: raw then non-raw; repeated Last does not ask anew.
        let two = [Trace, Skip, First, Last, Last, Trace, Skip, First, Last];
        assert_eq!(
            run_dispatch(&two, &[true, false], (false, false)),
            [Run(true), Skipped, Run(true), Run(true), Run(true), Run(false), Run(false), Run(false), Run(false)]
        );
    }

    #[test]
    fn lamps_unpacked_chain_skips_all_seven_post_passes_when_raw() {
        use Action::{Run, Skipped};
        use Part::{Skip, SkipAfter, SkipLast, Trace};
        let frame = [
            Trace, Trace, Trace, Trace, // 96cc, 0e64, 002e, dbdb
            Skip, Skip, Skip, Skip, Skip, // 2818, 3x 0354, 2f01
            SkipLast,  // b1eb5db3
            SkipAfter, // 16a299aa
        ];
        assert_eq!(
            run_dispatch(&frame, &[true], (false, false)),
            [Run(true), Run(true), Run(true), Run(true), Skipped, Skipped, Skipped, Skipped, Skipped, Skipped, Skipped]
        );
        assert_eq!(run_dispatch(&frame, &[false], (true, true)), [Run(false); 11]);

        // Next frame starts with Trace and asks anew.
        let two = [Trace, Skip, SkipLast, SkipAfter, Trace, Skip, SkipLast, SkipAfter];
        assert_eq!(
            run_dispatch(&two, &[true, false], (false, false)),
            [Run(true), Skipped, Skipped, Skipped, Run(false), Run(false), Run(false), Run(false)]
        );
    }

    #[test]
    fn packed_sentinel_disables_post_pass_skipping_while_keeping_c0782359_raw() {
        use Action::Run;
        use Part::{Last, Packed, Skip, SkipAfter, SkipLast, Trace};
        // Packed trace starts the chain: helpers and 16a299aa run; c0782359 still uses raw PSO.
        let packed = [Packed, Skip, Skip, Skip, Skip, Skip, Last, SkipAfter];
        assert_eq!(run_dispatch(&packed, &[true], (true, true)), [Run(true); 8]);
        assert_eq!(run_dispatch(&packed, &[false], (true, true)), [Run(false); 8]);

        // Packed trace after an unpacked trace in the same chain: disables skip_post without re-asking.
        let mixed = [Trace, Packed, Skip, SkipLast, Last, SkipAfter];
        assert_eq!(run_dispatch(&mixed, &[true], (false, false)), [Run(true); 6]);
    }

    #[test]
    fn split_list_post_passes_follow_last_chain_state() {
        use Action::{Run, Skipped};
        use Part::{First, Last, Skip, SkipAfter, SkipLast, Trace};
        // Raw unpacked from previous list -> Skip/SkipLast/SkipAfter skipped, First/Last run raw.
        assert_eq!(run_dispatch(&[Skip, First, Last], &[], (true, true)), [Skipped, Run(true), Run(true)]);
        assert_eq!(run_dispatch(&[SkipLast, SkipAfter], &[], (true, true)), [Skipped; 2]);
        assert_eq!(run_dispatch(&[SkipAfter], &[], (true, true)), [Skipped]);
        assert_eq!(
            run_dispatch(&[First, Last, Trace, First, Last], &[false], (true, true)),
            [Run(true), Run(true), Run(false), Run(false), Run(false)]
        );

        // Non-raw from previous list -> run normally.
        assert_eq!(run_dispatch(&[Skip, First, Last], &[], (false, false)), [Run(false); 3]);
        assert_eq!(run_dispatch(&[SkipLast, SkipAfter], &[], (false, false)), [Run(false); 2]);
        assert_eq!(run_dispatch(&[SkipAfter], &[], (false, false)), [Run(false)]);

        // Raw packed from previous list -> do not skip helpers, keep Last raw.
        assert_eq!(run_dispatch(&[Skip, Last, SkipAfter], &[], (true, false)), [Run(true); 3]);
    }

    #[test]
    fn the_sun_and_the_lamps_chain_apart() {
        use Action::{Run, Skipped};
        use Part::{First, Last, Skip, SkipAfter, SkipLast, Trace};
        let mut chains = Chains::default();
        let mut asked = Vec::new();
        let mut dispatch = |group, part| {
            if chains.try_skip(group, part, |_| panic!("every post-pass follows a trace")) {
                return Skipped;
            }
            let raw = chains.step(
                group,
                part,
                |group| {
                    asked.push(group);
                    group == Group::Sun
                },
                |_| panic!("every post-pass follows a trace"),
            );
            Run(raw)
        };
        let went = [
            dispatch(Group::Sun, Trace),
            dispatch(Group::Lamps, Trace),
            dispatch(Group::Sun, Skip),
            dispatch(Group::Lamps, Skip),
            dispatch(Group::Sun, First),
            dispatch(Group::Lamps, SkipLast),
            dispatch(Group::Sun, Last),
            dispatch(Group::Lamps, SkipAfter),
        ];
        assert_eq!(
            went,
            [Run(true), Run(false), Skipped, Run(false), Run(true), Run(false), Run(true), Run(false)]
        );
        assert_eq!(asked, [Group::Sun, Group::Lamps]);
    }

    #[test]
    fn larp_raw_shadows_names_the_groups() {
        for (value, mode) in [
            (None, Mode::Both),
            (Some(""), Mode::Both),
            (Some("1"), Mode::Both),
            (Some("on"), Mode::Both),
            (Some("lamps"), Mode::Both),
            (Some("0"), Mode::Off),
            (Some(" 0 "), Mode::Off),
            (Some("off"), Mode::Off),
            (Some("OFF"), Mode::Off),
            (Some("sun"), Mode::Sun),
            (Some("Sun "), Mode::Sun),
        ] {
            assert_eq!(Mode::of(value), mode, "{value:?}");
        }
        let covered = |mode: Mode| Group::ALL.map(|group| mode.covers(group));
        assert_eq!(covered(Mode::Off), [false, false]);
        assert_eq!(covered(Mode::Sun), [true, false]);
        assert_eq!(covered(Mode::Both), [true, true]);
    }

    #[test]
    fn larp_sun_leaf_shadows_parses_env_values() {
        for (value, expected) in [
            (None, true),
            (Some(""), true),
            (Some("1"), true),
            (Some("on"), true),
            (Some("true"), true),
            (Some("0"), false),
            (Some(" 0 "), false),
            (Some("off"), false),
            (Some("OFF"), false),
            (Some(" Off "), false),
        ] {
            assert_eq!(sun_leaf_shadows_of(value), expected, "{value:?}");
        }
    }

    #[test]
    fn split_list_rr_toggle_between_sun_blur_x_and_y_keeps_raw_decision_pinned() {
        use std::sync::atomic::Ordering::Relaxed;
        use Action::{Run as ActRun, Skipped};
        use Part::{First, Last, Trace};

        let dispatch = |chains: &mut Chains, run: &Run, part: Part, rr_on: bool| -> Action {
            if chains.skip_with(Group::Sun, part, run) {
                return Skipped;
            }
            let raw = chains.step_with(Group::Sun, part, run, |_, skip_post| {
                run.last.store(Run::encode_state(rr_on, skip_post), Relaxed);
                rr_on
            });
            ActRun(raw)
        };

        // Case 1: RR is ON when blur X (First) runs on list 1 -> X runs raw.
        // RR toggles OFF before blur Y (Last) runs on list 2 -> Y must ALSO run raw.
        let run = Run::new();
        let mut list1 = Chains::default();
        let mut list2 = Chains::default();
        assert_eq!(dispatch(&mut list1, &run, Trace, true), ActRun(true));
        assert_eq!(dispatch(&mut list1, &run, First, true), ActRun(true));
        // Simulate another list toggling RR off before list 2 reaches Last.
        run.last.store(super::AS_BEFORE, Relaxed);
        assert_eq!(dispatch(&mut list2, &run, Last, false), ActRun(true));
        assert_eq!(run.blur_skip.load(Relaxed), 0, "pin is consumed after Last");

        // Case 2: RR is OFF when blur X runs on list 1 -> X runs non-raw.
        // RR toggles ON before blur Y runs on list 2 -> Y must ALSO run non-raw.
        let mut list3 = Chains::default();
        let mut list4 = Chains::default();
        assert_eq!(dispatch(&mut list3, &run, Trace, false), ActRun(false));
        assert_eq!(dispatch(&mut list3, &run, First, false), ActRun(false));
        run.last.store(super::RAW, Relaxed);
        assert_eq!(dispatch(&mut list4, &run, Last, true), ActRun(false));
        assert_eq!(run.blur_skip.load(Relaxed), 0, "pin is consumed after Last runs");
    }
}
