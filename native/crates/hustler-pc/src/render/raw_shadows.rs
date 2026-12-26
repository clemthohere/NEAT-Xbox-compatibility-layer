//! The shadows of the sun and of the lamps while DLSS Ray Reconstruction makes the picture, and as the title has them otherwise.
//!
//! Ray Reconstruction averages the noise of single rays over the frames by itself, but takes for part of the scene what a filter in front of
//! it has smeared over several pixels. So while it makes the picture, the programs of these shadows run in their raw versions
//! (`shaders/replace/raw`, form [`super::pack`]'s `RAW`): traces with no history and no filter, written straight to where the light reads
//! them. The passes that only smooth are left out ([`Chains::skips`]). Whenever it does not (off in the settings, Super Resolution in its
//! place for some frames), everything runs as before.
//!
//! The title makes each of the two shadows with a chain of compute programs in one list: traces first, then helpers, then one or two blurs.
//! What one program leaves for the next is not the same in the two ways. So the first trace of a chain decides for all of it ([`Chain`]),
//! the sun's and the lamps' each for itself. The raw version runs under the root signature of the program it stands in for, with what is
//! bound for that one: only the code is another.
//!
//! The sun's programs at the full rate have no raw version: they are written by hand with a way for Ray Reconstruction in them, which a word
//! of ours turns on ([`word`], `shaders/replace/sun_rr.hlsli`).
//!
//! `LARP_RAW_SHADOWS`: `0` or `off`, never raw; `sun`, only the sun's; else both. `LARP_SUN_LEAF_SHADOWS`: `0` or `off`, near leaves throw
//! the shadow of their whole triangles.
//!
//! (From NEAT's `larp-gpu/src/raw_shadows.rs`.)
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use super::desc::Pipeline;
use super::pipelines::{Made, Pipelines};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Group {
    Sun,
    Lamps,
}

/// The place of a program in its group's chain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    /// A trace with a raw version. It begins a chain.
    Trace,
    /// A trace without one: the chain that begins with it goes as before.
    Plain,
    /// The lamps' trace into packed words. The passes behind it are wanted then.
    Packed,
    /// A helper between traces and blur, left out where the chain is raw.
    Helper,
    /// The sun's blur along the rows. Raw, it smooths skin alone. What it does the blur down the columns does too, in whatever list.
    First,
    /// The lamps' blur, left out where the chain is raw.
    Blur,
    /// The last blur, which runs either way.
    Last,
    /// What clears up behind the lamps' blur, left out with it.
    Behind,
}
use Part::{Behind, Blur, First, Helper, Last, Packed, Plain, Trace};

/// Every program of the two chains, by hash. Those with a raw version: [`Part::raw`].
const PROGRAMS: [(u64, Group, Part); 34] = [
    (0x002e93a6cc2aa355, Group::Lamps, Trace),
    (0x03546d9c50d82518, Group::Lamps, Helper),
    (0x07c93bfb77fecebb, Group::Lamps, Packed),
    (0x0e64f14fae060d04, Group::Lamps, Trace),
    (0x1250dc0656b3c091, Group::Sun, Plain),
    (0x16a299aaa23d8bfb, Group::Lamps, Behind),
    (0x221925bf9ed4e06e, Group::Sun, Plain),
    (0x22f3f0f74693bff9, Group::Sun, Plain),
    (0x2818f3c910f74e70, Group::Lamps, Helper),
    (0x2f0101814913d7df, Group::Lamps, Helper),
    (0x43ce3255529b200a, Group::Sun, Plain),
    (0x534b3645dd344ab2, Group::Sun, Plain),
    (0x58eaf4a171102e0a, Group::Sun, Last),
    (0x693d1d787d4a22eb, Group::Sun, Trace),
    (0x7ec122fc9eedf367, Group::Sun, Trace),
    (0x7f2808ba4a8ce8ad, Group::Sun, Helper),
    (0x813783478ebb80e6, Group::Sun, Plain),
    (0x881646f629ed5b13, Group::Sun, Plain),
    (0x96ccb14ef981fd85, Group::Lamps, Trace),
    (0x9701445db7a7e2f9, Group::Sun, Plain),
    (0x9ad3577822ed8af2, Group::Sun, Plain),
    (0xa41f0b553a07e79d, Group::Sun, Plain),
    (0xa96bb7e19625fc8d, Group::Sun, Plain),
    (0xb1e1f8b58b12a8bb, Group::Sun, Plain),
    (0xb1eb5db361c10621, Group::Lamps, Blur),
    (0xc07823591d4c66c0, Group::Lamps, Last),
    (0xc256ba4a5ae07ebe, Group::Sun, First),
    (0xc2d3fdeffa839418, Group::Sun, Plain),
    (0xd50c03da6d935d87, Group::Sun, Plain),
    (0xdbdbf36298727135, Group::Lamps, Trace),
    (0xe9c39e7efe3c508d, Group::Sun, Plain),
    (0xf656e96a62bb116b, Group::Sun, Plain),
    (0xfb515ca95d694c18, Group::Sun, Plain),
    (0xffd9788ba9fec033, Group::Sun, Trace),
];

/// The sun's traces at the full rate, by hash, which read [`word`]'s two.
const READ_A_WORD: [u64; 8] = [
    0x1250dc0656b3c091,
    0x43ce3255529b200a,
    0x534b3645dd344ab2,
    0x813783478ebb80e6,
    0x881646f629ed5b13,
    0xb1e1f8b58b12a8bb,
    0xe9c39e7efe3c508d,
    0xfb515ca95d694c18,
];

impl Part {
    /// Whether the program has a raw version.
    fn raw(self) -> bool {
        matches!(self, Trace | First | Blur | Last)
    }

    /// Whether it is left out where its chain is raw.
    fn left_out(self) -> bool {
        matches!(self, Helper | Blur | Behind)
    }
}

/// A program of one of the chains.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Of {
    group: Group,
    part: Part,
}

/// What compute program `hash` is here. None for all but a few.
#[inline]
pub(crate) fn of(hash: u64) -> Option<Of> {
    let (_, group, part) = PROGRAMS[PROGRAMS.binary_search_by_key(&hash, |p| p.0).ok()?];
    Some(Of { group, part })
}

/// The words of ours that program `hash` reads, by their numbers among those the engine hands it (it reads nothing of the engine's there).
/// `raw`: it runs in its raw version.
#[inline]
pub(crate) fn word(hash: u64, of: Of, raw: bool, frame: u64) -> [(u32, u32); 2] {
    /// `SUN_RR_ON` of `sun_rr.hlsli`, and beside it a seed that is another one in each frame.
    const ON: u32 = 0x5252_3170;
    if of.group == Group::Sun && of.part == Trace && raw {
        return [(0, u32::from(leaves())), NO_WORD];
    }
    if READ_A_WORD.binary_search(&hash).is_err() {
        return [NO_WORD; 2];
    }
    if wanted(Group::Sun) && covers(Group::Sun) { [(0, ON), (1, frame as u32)] } else { [(0, 0), (1, 0)] }
}

/// Whether the picture is one for raw shadows. Not the sun's while path traced light lays a ray of its own over the engine's shadow: of two
/// single rays one upon the other each penumbra would come out too dark.
fn wanted(group: Group) -> bool {
    super::rrhit::raw() && !(group == Group::Sun && super::paths::running())
}

/// A word nobody reads.
pub(crate) const NO_WORD: (u32, u32) = (u32::MAX, 0);

fn is_off(value: &str) -> bool {
    value.trim() == "0" || value.trim().eq_ignore_ascii_case("off")
}

/// Whether a group is raw by a value of `LARP_RAW_SHADOWS`.
fn covered(value: Option<&str>, group: Group) -> bool {
    match value {
        Some(v) if is_off(v) => false,
        Some(v) if v.trim().eq_ignore_ascii_case("sun") => group == Group::Sun,
        _ => true,
    }
}

fn covers(group: Group) -> bool {
    static BOTH: OnceLock<[bool; 2]> = OnceLock::new();
    BOTH.get_or_init(|| {
        let value = std::env::var("LARP_RAW_SHADOWS").ok();
        [Group::Sun, Group::Lamps].map(|g| covered(value.as_deref(), g))
    })[group as usize]
}

fn leaves() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !std::env::var("LARP_SUN_LEAF_SHADOWS").is_ok_and(|v| is_off(&v)))
}

/// The pipelines of the raw versions, made ahead of their first use.
#[derive(Default)]
pub(crate) struct Raw {
    /// By hash. Of a group all or none.
    all: Vec<(u64, Group, Arc<Made>)>,
    /// How the last chain of each group went ([`Way::kept`]), nought before the first.
    last: [AtomicU8; 2],
    /// What the sun's last blur along the rows did, until the one down the columns has done the same.
    blurs: AtomicU8,
    chains: [[AtomicU64; 2]; 2],
    left_out: AtomicU64,
    /// It was said why a group never goes raw.
    said: [AtomicBool; 2],
}

/// The raw versions' pipelines, to be compiled before play: no list of the engine's has them.
pub(super) fn pipelines(of: &Pipelines) -> Vec<(Pipeline, bool)> {
    PROGRAMS.iter().filter(|p| p.2.raw() && of.has_raw(p.0)).map(|p| (described(p.0), true)).collect()
}

fn described(hash: u64) -> Pipeline {
    Pipeline { compute: Some(hash), mesh: None, vertex: None, pixel: None, graphics: None }
}

impl Raw {
    pub(crate) fn of(pipelines: &Pipelines) -> Raw {
        let mut all = Vec::new();
        for group in [Group::Sun, Group::Lamps].into_iter().filter(|g| covers(*g)) {
            let these: Vec<u64> = PROGRAMS.iter().filter(|p| p.1 == group && p.2.raw()).map(|p| p.0).collect();
            let missing = these.iter().filter(|h| !pipelines.has_raw(**h)).count();
            if missing == 0 {
                all.extend(these.iter().map(|&h| (h, group, pipelines.prepare(&described(h), true))));
            } else if missing < these.len() {
                tracing::warn!("PC renderer: the pack has no raw version of {missing} of the {group:?} shadows' programs: they stay as they are");
            }
        }
        all.sort_by_key(|a| a.0);
        Raw { all, ..Raw::default() }
    }

    fn made(&self, hash: u64) -> Option<&Arc<Made>> {
        self.all.binary_search_by_key(&hash, |a| a.0).ok().map(|i| &self.all[i].2)
    }

    /// Whether all pipelines of a group are there; what is not is asked for.
    fn there(&self, group: Group, pipelines: &Pipelines) -> bool {
        let (mut any, mut all) = (false, true);
        for (hash, _, made) in self.all.iter().filter(|a| a.1 == group) {
            any = true;
            if !pipelines.want(made) {
                all = false;
                match made.failed() {
                    None => drop(pipelines.prepare(&described(*hash), true)),
                    Some(why) if !self.said[group as usize].swap(true, Relaxed) => {
                        tracing::warn!(why, "PC renderer: a raw version cannot be made: the {group:?} shadows stay as they are");
                    }
                    Some(_) => {}
                }
            }
        }
        any && all
    }

    /// How a chain goes that begins now.
    fn decide(&self, group: Group, pipelines: &Pipelines) -> bool {
        let raw = wanted(group) && self.there(group, pipelines);
        self.chains[group as usize][usize::from(raw)].fetch_add(1, Relaxed);
        raw
    }

    pub(crate) fn line(&self) -> String {
        let n = |v: &AtomicU64| v.load(Relaxed);
        let [sun, lamps] = &self.chains;
        format!(
            "raw shadows: {} programs, {} of {} chains of the sun's and {} of {} of the lamps' raw, {} passes left out",
            self.all.len(),
            n(&sun[1]),
            n(&sun[0]) + n(&sun[1]),
            n(&lamps[1]),
            n(&lamps[0]) + n(&lamps[1]),
            n(&self.left_out)
        )
    }
}

/// How a chain goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Way {
    raw: bool,
    /// The passes that only smooth are left out.
    short: bool,
}

impl Way {
    const fn kept(self) -> u8 {
        1 | (self.raw as u8) << 1 | (self.short as u8) << 2
    }

    fn of(kept: u8) -> Way {
        Way { raw: kept & 2 != 0, short: kept & 4 != 0 }
    }
}

/// How the programs of a group go that a list runs now.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Chain {
    #[default]
    Before,
    Runs(Way),
    /// Its last blur ran, or was left out.
    Over(Way),
}

impl Chain {
    /// The chain behind `part`, how that goes, and whether the chain began with it. `decide` is asked where one begins with a trace; a blur
    /// or helper without a trace in its list goes as the `last` chain did, whose traces it most likely follows.
    fn step(self, part: Part, decide: impl FnOnce() -> bool, last: impl FnOnce() -> Way) -> (Chain, Way, bool) {
        let (way, begins) = match (self, part) {
            (Chain::Runs(way), Packed) => (Way { short: false, ..way }, true),
            (_, Packed) => (Way { raw: decide(), short: false }, true),
            (Chain::Runs(way), _) => (way, false),
            (Chain::Over(way), Last | Blur | Behind) => (way, false),
            (_, Trace) => {
                let raw = decide();
                (Way { raw, short: raw }, true)
            }
            (_, Plain) => (Way::default(), true),
            (_, Helper | First | Blur | Last | Behind) => (last(), false),
        };
        (if matches!(part, Last | Blur | Behind) { Chain::Over(way) } else { Chain::Runs(way) }, way, begins)
    }
}

/// The chains of a list, the sun's and the lamps': the title may run both in one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Chains([Chain; 2]);

/// What a dispatch of a program of a chain does.
pub(crate) enum Does<'a> {
    AsBefore,
    /// It runs with this pipeline in the place of its own.
    Raw(&'a Arc<Made>),
    Nothing,
}

impl Chains {
    /// The next program of a list. (To ask twice for one dispatch does no harm.)
    pub(crate) fn next<'a>(&mut self, hash: u64, of: Of, raw: &'a Raw, pipelines: &Pipelines) -> Does<'a> {
        if raw.all.is_empty() {
            return Does::AsBefore;
        }
        let way = self.way(of, raw, || raw.decide(of.group, pipelines));
        if !way.raw {
            return Does::AsBefore;
        }
        if way.short && of.part.left_out() {
            raw.left_out.fetch_add(1, Relaxed);
            return Does::Nothing;
        }
        match raw.made(hash) {
            Some(made) if pipelines.want(made) => Does::Raw(made),
            _ => Does::AsBefore,
        }
    }

    /// (What the last chain did is of the moment: where another list changes it meanwhile, a frame may have both ways in it. In the next one
    /// all go one way again, and neither way leaves the other rubbish.)
    fn way(&mut self, Of { group, part }: Of, raw: &Raw, decide: impl FnOnce() -> bool) -> Way {
        let last = &raw.last[group as usize];
        let before = || {
            let blurs = if part == Last && group == Group::Sun { raw.blurs.load(Relaxed) } else { 0 };
            Way::of(if blurs != 0 { blurs } else { last.load(Relaxed) })
        };
        let chain = &mut self.0[group as usize];
        let (next, way, begins) = chain.step(part, decide, before);
        *chain = next;
        if begins {
            last.store(way.kept(), Relaxed);
        }
        if group == Group::Sun && matches!(part, First | Last) {
            raw.blurs.store(if part == First { way.kept() } else { 0 }, Relaxed);
        }
        way
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Went {
        Out,
        Raw,
        Before,
    }
    use Went::{Before, Out, Raw as R};

    /// What parts of a group do in one list. `answers`: whether each chain that begins with a trace may go raw.
    fn goes(raw: &Raw, group: Group, parts: &[Part], answers: &[bool]) -> Vec<Went> {
        let (mut chains, mut answers) = (Chains::default(), answers.iter());
        let went = parts
            .iter()
            .map(|&part| {
                let way = chains.way(Of { group, part }, raw, || *answers.next().expect("asked once a chain"));
                match way {
                    Way { raw: false, .. } => Before,
                    Way { short: true, .. } if part.left_out() => Out,
                    _ => R,
                }
            })
            .collect();
        assert!(answers.next().is_none(), "every answer was asked for");
        went
    }

    #[test]
    fn the_lists_are_sorted_and_name_the_raw_versions() {
        assert!(PROGRAMS.windows(2).all(|p| p[0].0 < p[1].0) && READ_A_WORD.is_sorted());
        let raw = |group| PROGRAMS.iter().filter(|p| p.1 == group && p.2.raw()).count();
        assert_eq!((raw(Group::Sun), raw(Group::Lamps)), (5, 6));
        assert!(READ_A_WORD.iter().all(|h| of(*h) == Some(Of { group: Group::Sun, part: Plain })));
        assert!(of(0x191ecaed66eea3b1).is_none());
    }

    #[test]
    fn a_raw_chain_leaves_out_what_only_smooths() {
        let sun = [Trace, Trace, Trace, Helper, Helper, Helper, First, Last];
        assert_eq!(goes(&Raw::default(), Group::Sun, &sun, &[true]), [R, R, R, Out, Out, Out, R, R]);
        assert_eq!(goes(&Raw::default(), Group::Sun, &sun, &[false]), [Before; 8]);
        let lamps = [Trace, Trace, Helper, Helper, Blur, Behind, Trace, Helper, Blur, Behind];
        assert_eq!(goes(&Raw::default(), Group::Lamps, &lamps, &[true, false]), [R, R, Out, Out, Out, Out, Before, Before, Before, Before]);
    }

    #[test]
    fn behind_packed_lamps_everything_runs() {
        let packed = [Packed, Helper, Helper, Last, Behind];
        assert_eq!(goes(&Raw::default(), Group::Lamps, &packed, &[true]), [R; 5]);
        assert_eq!(goes(&Raw::default(), Group::Lamps, &packed, &[false]), [Before; 5]);
        assert_eq!(goes(&Raw::default(), Group::Lamps, &[Trace, Packed, Helper, Blur, Last, Behind], &[true]), [R; 6]);
    }

    #[test]
    fn a_trace_without_a_raw_version_has_its_chain_go_as_before() {
        let raw = Raw::default();
        assert_eq!(goes(&raw, Group::Sun, &[Trace, First, Last], &[true]), [R; 3]);
        assert_eq!(goes(&raw, Group::Sun, &[Plain, Plain, Helper, First, Last], &[]), [Before; 5]);
        // And so do the passes of it that are in another list.
        assert_eq!(goes(&raw, Group::Sun, &[Helper, First, Last], &[]), [Before; 3]);
        // It changes nothing for one that runs.
        assert_eq!(goes(&raw, Group::Sun, &[Trace, Plain, Helper, Last], &[true]), [R, R, Out, R]);
    }

    #[test]
    fn a_pass_without_a_trace_goes_as_the_last_chain_did() {
        let raw = Raw::default();
        assert_eq!(goes(&raw, Group::Sun, &[Helper, First, Last], &[]), [Before; 3]);
        assert_eq!(goes(&raw, Group::Sun, &[Trace], &[true]), [R]);
        assert_eq!(goes(&raw, Group::Sun, &[Helper, First], &[]), [Out, R]);
        // The other blur does what the first did, whatever began meanwhile.
        assert_eq!(goes(&raw, Group::Sun, &[Trace], &[false]), [Before]);
        assert_eq!(goes(&raw, Group::Sun, &[Last], &[]), [R]);
        assert_eq!(goes(&raw, Group::Sun, &[Last], &[]), [Before]);
        // The lamps have nothing to do with it.
        assert_eq!(goes(&raw, Group::Lamps, &[Blur, Behind], &[]), [Before; 2]);
    }

    #[test]
    fn the_switch_names_the_groups() {
        for (value, want) in [(None, [true; 2]), (Some("1"), [true; 2]), (Some(" 0 "), [false; 2]), (Some("OFF"), [false; 2]), (Some("Sun"), [true, false])] {
            assert_eq!([Group::Sun, Group::Lamps].map(|g| covered(value, g)), want, "{value:?}");
        }
    }
}
