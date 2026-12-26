//! Rules for single programs, keyed by hash: what the general forms cannot give a program, and
//! what in its console code justifies the exception. The title is never updated, so a program's
//! code never changes and a rule here is for good. A rule belongs here when only that program
//! needs it; what many programs need is a rule of the translation itself.
//!
//! Three kinds of rule, each with the key available where it is consulted:
//!
//! - Replaced code ([`CODE`], [`SUN_TILE_PACK`], [`WATER_TAPS`], [`WIDE_TILES`]): a stretch of the program's GFX10 code is
//!   swapped for other GFX10 code before decoding (a program may have several such stretches),
//!   on a host of 32-lane waves or on every host as the rule says ([`replace_code`],
//!   consulted from [`crate::native::NativeProgram::patched_code`], which every translation
//!   path builds its IR from). What follows – IR, structurisation, lowering – then treats the
//!   program like any other. The key is the length and FNV-1a of the code, the only bytes
//!   that path holds. Code replaced to keep more in LDS than the title's build of the program
//!   allocates gets its LDS by the same key ([`LDS_BYTES`]).
//! - Lowering rules ([`Rules`], [`TABLE`]): what the lowering does differently for the
//!   program ([`rules`], entered in `emit` for every form tried). The key is the first 8
//!   bytes of the BLAKE3 hash of the container's `DXIL` part (the console code and its stage
//!   data): the 16 hex digits whose first 8 the `translate` tool prints as `~code` beside a
//!   container's `#hash`.
//!
//! - Rules by the program's own hash ([`Rule`], [`WHOLE`], [`IDLE_LDS_READS`], and the
//!   lowering lists [`ALIKE`], [`HALF_WAVE_LDS`], [`BATCHED_LANE_READS`], [`COUNTED_VIEWS`],
//!   [`CHOSEN_SAMPLERS`], [`OWN_BARRIERS`], [`ORDERED_VIEWS`], [`EXCHANGED_ADDS`],
//!   [`STRIPPED_GONE`]): a
//!   form chosen for the program in `emit`, or a lowering detail ([`rule`], [`idle_lds_reads`],
//!   [`lowering`], [`stripped_gone`]: the lists' analyses are general, the lists say for which
//!   programs they are on). The key is the hash a program is known by ([`hash`]): the first 16 hex digits of the BLAKE3 of
//!   its container, which the saved shaders, the logs and the crash reports name it with.
//!
//! Containers that differ only around the code share either of the first two keys, so such a
//! rule holds for each of them; a rule of the third kind is for the one container.

use crate::dxbc::{Container, FourCC};
use crate::ir::Reg;

/// A stretch of one program's code replaced by other code.
pub(crate) struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the program's GFX10 code as
    /// stored, which is what is replaced. (Containers that differ only around the code share a
    /// rule.)
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`: `words`, then `s_nop` up to `to`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// Whether the rule holds on every host, or only on one of 32-lane waves (code that has
    /// no form there; a host with the console's waves runs the title's code as it is).
    pub every_host: bool,
}

/// The table.
pub(crate) const CODE: &[Code] = include!("by_hash/code.rs");

/// What leaves the reflections as their rays came, while a word of the host says so. They come after [`CODE`]'s, whose padding some of them use.
const RAW_REFLECTIONS: &[Code] = include!("by_hash/raw_reflections.rs");

/// The replacement of CS_DefragHeap_ComputeRelocations' scan (0xcc..0x5dc), for the two builds
/// of the program in [`CODE`]: see the comment of the first.
const DEFRAG_SCAN: &[u32] = include!("by_hash/defrag_scan.rs");

/// Programs whose `v_mad_f32`/`v_mac_f32` also stay unfused with `LARP_SHADOW_SPLIT_MATH`.
const TILED_SHADOWS: &[u64] = &[
    0x9991e29feaa26e3e, 0x922e1d0ee1e19a85, 0xbe6ce5d849d51127, 0x191ecaed66eea3b1,
    0xf133e35efed2a48a, 0x20b78ee12ecdb57d, 0xce79e9eba7ae0348, 0xfa0bd10a35bfef3c,
    0xab5455fc6abb804f, 0x31d703207b51549a, 0x1d44a723bdebbf27, 0x65de113e23fa4fdd,
    0x466ec41d3f9d24c0, 0x56f3bf2d9388e5a7, 0x240cb516c1af0bc3, 0xb4b0427232707598,
    0xabd7a22106898c66, 0xd7db57731ada919b, 0x804b342cb4b9d1e9,
];

pub(super) fn tiled_shadow() -> bool {
    TILED_SHADOWS.contains(&current_hash())
}

// Adapted from @frizzynero (nerofrizzy/Whiskey v0.1.1, GPL-3.0), sun tiles in 2f03a2df10503cef.
// s20 holds the OR reduction read at 0xbe8. Keep its low nibble before the load at
// 0x1334 replaces s20. Nothing else uses s9 before the pack. s8 comes from s21 & 15
// or 2 via readfirstlane, so shifting and adding cannot carry between fields.
// Neither SCC result is read before the next shift at 0x1390. s46 feeds v23..v26
// for image_store at 0x13e4. Whether that view saturates to a byte is unverified.
const SUN_TILE_PACK: &[Code] = &[
    // 2f03a2df10503cef packs material flags for each 16x16 sun-shadow tile.
    // The low field (s8) is already ANDed with 15 or set to 2. The OR
    // reduction in s20 can also carry bit 5. Shifting it into R8_UINT
    // saturates the whole byte to 255 on this path, falsely setting bit 1
    // (skip shadow classification). Narrow the upper field too. The
    // fields are disjoint so (s9 << 4) + s8 is exactly the packed byte.
    // Both SCC results are dead before the next scalar shift at 0x1390.
    Code {
        len: 7424,
        fnv: 0x7c6d_ae8c_1b0c_607b,
        from: 0x1330,
        to: 0x1334,
        words: &[0x8709_8F14], // s_and_b32 s9, s20, 15
        every_host: true,
    },
    Code {
        len: 7424,
        fnv: 0x7c6d_ae8c_1b0c_607b,
        from: 0x1354,
        to: 0x1358,
        words: &[0x98AE_0809], // s_lshl4_add_u32 s46, s9, s8
        every_host: true,
    },
    // 6298cb5bfeb38e94 (CS_DepthProcessing, non-HBO sibling of 2f03a2df10503cef):
    // same material-flag packing bug. `s10` is already masked with 15 or set to 2;
    // `s16` can carry bit 5. Mask `s16` into `s11` at 0x0c6c (`s_lshl_b32 s11, s16, 4`)
    // and combine with `s_lshl4_add_u32 s44, s11, s10` at 0x0ca4 (`s_or_b32 s44, s10, s11`).
    // Both SCC results are dead before `s_lshl_b32 s2, s42, 16` at 0x0cd4; `s11` is
    // immediately overwritten by `s_load_dwordx8 s[8:15]` at 0x0ca8.
    Code {
        len: 5376,
        fnv: 0xef59_5edc_73bc_edba,
        from: 0x0c6c,
        to: 0x0c70,
        words: &[0x870B_8F10], // s_and_b32 s11, s16, 15
        every_host: true,
    },
    Code {
        len: 5376,
        fnv: 0xef59_5edc_73bc_edba,
        from: 0x0ca4,
        to: 0x0ca8,
        words: &[0x98AC_0A0B], // s_lshl4_add_u32 s44, s11, s10
        every_host: true,
    },
];

// Only the matching program's feed_code digest depends on this switch.
// Default-on in Whiskey unless explicitly disabled (`0` / `off` / `false`).
fn sun_tile_pack() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| sun_tile_requested(std::env::var("LARP_SUN_TILE_PACK").ok().as_deref()))
}

fn sun_tile_requested(value: Option<&str>) -> bool {
    !value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
}

// Private A/B for CS_TemporalResolve2_Water, adapted from PoolBoyVI's VODKA #1285.
// The 3x3 temporal search uses all four projected taps even when only store zero
// survives. Reuse the existing s96 (half = 1, full = 0). As in #1285, the
// v_nop at 0x114 can set SCC before 0x118 replaces it. The next writer after
// the loop index is at 0x1e0, before its reader at 0x1e8. Preserve s74 and
// the loop back-edge. This experiment leaves the one/four-store split intact.
const WATER_TAPS: &[Code] = &[
    Code {
        len: 78528,
        fnv: 0x50dd_1599_dd20_8467,
        from: 0x114,
        to: 0x118,
        every_host: true,
        words: &[0x8F59_8160], // s_lshl_b32 s89, s96, 1
    },
    Code {
        len: 78528,
        fnv: 0x50dd_1599_dd20_8467,
        from: 0x1d8,
        to: 0x1dc,
        every_host: true,
        words: &[0x9302_594A], // s_mul_i32 s2, s74, s89
    },
];

fn water_taps_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_WATER_TAPS").ok().as_deref() == Some("1"))
}

fn water_tap_rules(
    len: usize,
    fnv: u64,
    enabled: impl Fn() -> bool,
) -> impl Iterator<Item = &'static Code> {
    WATER_TAPS
        .iter()
        .filter(move |r| r.len == len && r.fnv == fnv && enabled())
}

// Ported from @challi1337's #3916, adapted from fablinoo/kelvaroq (GPL-3.0-or-later).
// Lighting tiles are 16 pixels wide. An eight-bit column wraps at pixel 4096,
// leaving the right edge unlit at 5120x2160. Both the native programs and
// the replacements share the same buffer, so the nine-bit format must apply
// unconditionally on every host. See crate::wide_tiles for the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileRole {
    Writer,
    Reader,
}

pub(crate) struct WideTile {
    /// Used by the table audit. Translation applies both roles together.
    #[cfg_attr(not(test), allow(dead_code))]
    pub role: TileRole,
    pub code: Code,
}

const WIDE_TILES: &[WideTile] = include!("by_hash/wide_tiles.rs");

fn wide_tile_rules(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    WIDE_TILES
        .iter()
        .map(|t| &t.code)
        .filter(move |r| r.len == len && r.fnv == fnv)
}

const S_NOP: u32 = 0xBF80_0000;

/// The rules for a program's GFX10 code as stored, on this host, in the table's
/// order: a program may have several, each a stretch of its own.
pub(super) fn code_rules(code: &[u8]) -> impl Iterator<Item = &'static Code> {
    code_rules_for(code.len(), code_key(code))
}

fn code_rules_for(len: usize, fnv: u64) -> impl Iterator<Item = &'static Code> {
    code_rules_with(len, fnv, sun_tile_pack)
        .chain(water_tap_rules(len, fnv, water_taps_enabled))
        .chain(RAW_REFLECTIONS.iter().filter(move |r| r.len == len && r.fnv == fnv))
        .chain(wide_tile_rules(len, fnv))
}

fn code_rules_with(
    len: usize,
    fnv: u64,
    sun_pack: impl Fn() -> bool,
) -> impl Iterator<Item = &'static Code> {
    let matches = move |r: &&Code| r.len == len && r.fnv == fnv;
    let sun = SUN_TILE_PACK
        .iter()
        .filter(move |r| matches(r) && sun_pack());
    CODE.iter()
        .filter(matches)
        .chain(sun)
        .filter(|r| r.every_host || super::host_uses_wave32())
}

/// Apply the active rules to the program's GFX10 code as stored.
pub(crate) fn replace_code(code: &mut [u8]) {
    let rules: Vec<&Code> = code_rules(code).collect();
    apply_code_rules(code, rules);
}

fn apply_code_rules(code: &mut [u8], rules: impl IntoIterator<Item = &'static Code>) {
    for rule in rules {
        let words = rule.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (rule.from..rule.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// The FNV-1a (64-bit) of a program's code as stored: with the code's length, the key of a
/// [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Shared memory required by replacement code on every host, keyed by the same
/// (length, FNV-1a) as CODE. The last field is the allocation in bytes.
const LDS_BYTES: &[(usize, u64, u32)] = include!("by_hash/lds_bytes.rs");

fn lds_rule(len: usize, fnv: u64) -> Option<u32> {
    LDS_BYTES.iter().find(|e| e.0 == len && e.1 == fnv).map(|e| e.2)
}

/// Only hash candidates. This runs once per lowering attempt, on the original code.
pub(super) fn lds_bytes(code: &[u8], cs: &crate::native::ComputeIo) -> u32 {
    if !LDS_BYTES.iter().any(|e| e.0 == code.len()) {
        return cs.lds_bytes();
    }
    lds_rule(code.len(), code_key(code)).unwrap_or_else(|| cs.lds_bytes())
}

/// What is overridden for one program. The default overrides nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Rules {
    /// `ds_swizzle_b32` gives 0 for a source lane outside EXEC, as the ISA has it (the
    /// instruction reads `thread_valid[j] ? data[j] : 0`), where every lane of the wave walks
    /// the code and EXEC is each lane's guard. Without the rule a swizzle reads whatever the
    /// source lane's register holds.
    pub swizzle_exec: bool,
    /// Registers whose values coming into a join over one of its edges the console never
    /// reads ([`Unread`]): the lowering takes those edges for dead (`Lower::live_edges`), so a
    /// value without a host form there stops nothing. The entry's comment says why no lane
    /// that comes that way reads them.
    pub unread: &'static [Unread],
}

/// Registers no lane carries to a read over one edge into a join: the join's and the
/// predecessor's block, each by the offset of its first instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unread {
    pub join: usize,
    pub from: usize,
    pub regs: &'static [Reg],
}

/// (code hash, the saved container and the program's name, what is overridden).
const TABLE: &[(u64, &str, Rules)] = include!("by_hash/rules.rs");

/// The key of the program in `c`: see the module notes. None without a `DXIL` part.
fn key(c: &Container) -> Option<u64> {
    let code = c.part(FourCC::DXIL)?.data;
    let hash = blake3::hash(code);
    let mut first = [0u8; 8];
    first.copy_from_slice(&hash.as_bytes()[..8]);
    Some(u64::from_be_bytes(first))
}

/// The rules of the program in `c`.
pub(super) fn rules(c: &Container) -> Rules {
    let Some(key) = key(c) else {
        return Rules::default();
    };
    let Some(row) = TABLE.iter().find(|row| row.0 == key) else {
        return Rules::default();
    };
    row.2
}

thread_local! {
    /// The rules of the program being emitted on this thread ([`enter`]).
    static CURRENT: std::cell::Cell<Rules> =
        const { std::cell::Cell::new(Rules { swizzle_exec: false, unread: &[] }) };
}

/// Restores the rules that held before [`enter`] when dropped.
pub(super) struct Entered(Rules);

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

/// Makes `rules` the current ones on this thread until the result is dropped: the lowering
/// reads them ([`current`]) for every form of the program it tries.
pub(super) fn enter(rules: Rules) -> Entered {
    Entered(CURRENT.replace(rules))
}

/// The rules of the program being emitted on this thread; none outside [`enter`].
pub(super) fn current() -> Rules {
    CURRENT.get()
}

thread_local! {
    /// The hash of the program being emitted on this thread ([`enter_hash`]).
    static HASH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Restores the hash that held before [`enter_hash`] when dropped.
pub(super) struct EnteredHash(u64);

impl Drop for EnteredHash {
    fn drop(&mut self) {
        HASH.set(self.0);
    }
}

/// Makes `hash` ([`hash`]) the current program's on this thread until the result is dropped.
pub(super) fn enter_hash(hash: u64) -> EnteredHash {
    EnteredHash(HASH.replace(hash))
}

/// The hash of the program being emitted on this thread; 0 outside [`enter_hash`].
pub(super) fn current_hash() -> u64 {
    HASH.get()
}

/// What is done differently for a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form. For a program whose wave is its unit of work (a tile, a probe):
    /// each half-wave on its own would compute half-tile results.
    WaveWide,
    /// A console wave64 compute program on a host of 32-lane waves: before any other form
    /// for such a host, the program as the console runs it with every thread carrying two
    /// console lanes (`lane_pairs` in the parent module). A host wave then is a whole console
    /// wave and gives the wave-wide values itself. A group of one wave can keep its own
    /// group memory and barriers. Larger groups use only the dword and initial barrier
    /// the host waves count themselves with. The entry's comment names the wave-wide
    /// values and why each half-wave's own would be wrong.
    LanePairs,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: before any approximate form, the program as the console runs it. The
    /// per-lane branches around its wave-wide values are taken by the whole console wave
    /// (`widen` in the parent module, on the program with every skip left in), and the two
    /// host waves exchange those values through group memory. The entry's comment names the
    /// wave-wide values and why each half-wave's own would be wrong.
    ///
    /// Unlike [`Rule::WaveWide`] it is tried after the exact forms, with the resources
    /// (waterfall proofs) tracked on the per-lane form of the program and with the lowering's
    /// rules for console branches (`lower::with_console_branches`: lane loops kept whole in
    /// their regions, values made of scalars read without an exchange).
    ConsoleBranches,
    /// A console wave64 compute program whose thread group is one console wave, on a host of
    /// 32-lane waves: the program as it is, with the per-lane branches around its cross-lane
    /// code taken by the whole console wave (`widen` in the parent module) and the two host
    /// waves exchanging through group memory – before the forms that leave skips out and
    /// before any approximate form – and its first-lane reads of values made of scalars alone
    /// given as what each thread's scalars make (`lower::with_made`, `made`), with no
    /// exchange. For a program whose wave is its unit of work: each half-wave on its own would
    /// compute half-wave results.
    ///
    /// Not `emit`'s own wave-wide form, which starts from the program with its skips left
    /// out: there a wave with no lane in EXEC walks into loops the console never enters with
    /// EXEC empty, and a loop left by a VCC test (`s_cbranch_vccz` back while no lane's compare
    /// holds) never ends, since no lane's compare can hold. It runs to the iteration limit
    /// with every group barrier inside it, which is what stood on the card in four runs
    /// (`ptfx_CS_lightAtlas_Sprite`, 0x3898..0x612c, entered with the skip at 0x377c gone).
    WaveWideMade,
    /// A console wave64 compute program on a host of 32-lane waves whose only wave-wide values
    /// are the allocation idiom's (`lower::wave_local` proves it, or the rule does nothing):
    /// before any other form, each host wave as a wave of its own (`lower::with_local_waves`).
    /// Each host wave counts its own lanes and reserves its own slots with its own atomic add:
    /// no group barrier and no group memory but the dword the host waves count themselves with.
    /// For a program whose first form translates, with the two host waves exchanging lane masks
    /// and the reservation's base through group memory, and loses one host wave's slots on a
    /// host: the entry's comment says what was seen.
    LocalWaves,
}

const WHOLE: &[(u64, Rule)] = include!("by_hash/whole.rs");

/// Optimization profile selected for a single program by hash (`PROFILES` or
/// `LARP_SHADER_PROFILES`), trading cross-block CSE, hoisting, and
/// rematerialization against Ada Wave32 register pressure and occupancy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum OptProfile {
    /// Default heuristic: `Balanced` when `inv_handles >= 18 && peak >= 64`,
    /// otherwise `Standard`.
    #[default]
    Auto,
    /// Pure baseline: full cross-block CSE, `DOM_LOADS`, descriptor hoisting, LICM.
    Standard,
    /// Pressure-aware relief (Exp 9B): local handles/host-table/fixed/const-int,
    /// no `DOM_LOADS`, no heap-handle hoisting, capped header LICM & loop handles.
    Balanced,
    /// Full pressure relief (Exp 9): all CSE block-local, no `DOM_LOADS`,
    /// no `place_descriptors`, no heap-handle hoisting, no LICM.
    Aggressive,
    /// Baseline minus `place_descriptors`, `hoist_heap_handles`, and cross-block
    /// `FIXED`/`DOM_LOADS`; keeps full cross-block pure `REUSE` and LICM.
    NoFixed,
    /// Baseline minus `place_descriptors`, `hoist_heap_handles`, and LICM;
    /// keeps full cross-block pure `REUSE` and `FIXED`/`DOM_LOADS`.
    NoHoist,
    /// Baseline + Phase 1 cross-block sinking + Phase 2 selective rematerialization
    /// (no Phase 3 intra-block sinking, preserving ILP).
    RematOnly,
    /// `Balanced` + Phase 1 cross-block sinking + Phase 2 selective rematerialization
    /// (no Phase 3 intra-block sinking).
    BalancedRemat,
    /// `Balanced` + Phase 1 + Phase 2 + Phase 3 intra-block sinking (Exp 10).
    BalancedSinkRemat,
    /// `Aggressive` + Phase 1 cross-block sinking + Phase 2 selective rematerialization
    /// (no Phase 3 intra-block sinking).
    AggressiveRemat,
    /// `Aggressive` + Phase 1 + Phase 2 + Phase 3 intra-block sinking.
    AggressiveSinkRemat,
    /// `NoHoist` + Phase 1 cross-block sinking + Phase 2 selective rematerialization.
    NoHoistRemat,
    /// `NoFixed` + Phase 1 cross-block sinking + Phase 2 selective rematerialization.
    NoFixedRemat,
    /// `Standard` + aggressive shifted & reassociated 128-bit `Load4` raw-buffer vectorization
    /// (for load-issue-bound shaders such as `6695d7f5e3f6d351`).
    WideLoads,
    /// `Balanced` + `wide_shifted_loads`.
    BalancedWide,
    /// `BalancedRemat` + `wide_shifted_loads`.
    BalancedRematWide,
    /// `BalancedSinkRemat` + `wide_shifted_loads`.
    BalancedSinkRematWide,
    /// `NoHoist` + `wide_shifted_loads`.
    NoHoistWide,
    /// `AggressiveSinkRemat` + `wide_shifted_loads`.
    AggressiveSinkRematWide,
    /// `Standard` CSE/LICM/dom_loads, but `place_descriptors` hoists ONLY loop
    /// descriptors (no cap) and never hoists non-loop sibling-branch descriptors
    /// (targeting 80-reg Ada pixel shaders).
    LoopOnlyDesc,
    /// `LoopOnlyDesc` + `wide_shifted_loads`.
    LoopOnlyDescWide,
}

impl OptProfile {
    fn tag(self) -> u64 {
        match self {
            Self::Auto => 0,
            Self::Standard => 1,
            Self::Balanced => 2,
            Self::Aggressive => 3,
            Self::NoFixed => 4,
            Self::NoHoist => 5,
            Self::RematOnly => 6,
            Self::BalancedRemat => 7,
            Self::BalancedSinkRemat => 8,
            Self::AggressiveRemat => 9,
            Self::AggressiveSinkRemat => 10,
            Self::NoHoistRemat => 11,
            Self::NoFixedRemat => 12,
            Self::WideLoads => 13,
            Self::BalancedWide => 14,
            Self::BalancedRematWide => 15,
            Self::BalancedSinkRematWide => 16,
            Self::NoHoistWide => 17,
            Self::AggressiveSinkRematWide => 18,
            Self::LoopOnlyDesc => 19,
            Self::LoopOnlyDescWide => 20,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "default" => Some(Self::Auto),
            "standard" | "std" | "baseline" => Some(Self::Standard),
            "balanced" | "bal" | "exp9b" => Some(Self::Balanced),
            "aggressive" | "agg" | "exp9" => Some(Self::Aggressive),
            "nofixed" | "no_fixed" => Some(Self::NoFixed),
            "nohoist" | "no_hoist" => Some(Self::NoHoist),
            "rematonly" | "remat_only" | "remat" => Some(Self::RematOnly),
            "balancedremat" | "balanced_remat" | "balremat" => Some(Self::BalancedRemat),
            "balancedsinkremat" | "balanced_sink_remat" | "balsink" | "exp10" => {
                Some(Self::BalancedSinkRemat)
            }
            "aggressiveremat" | "aggressive_remat" | "aggremat" => Some(Self::AggressiveRemat),
            "aggressivesinkremat" | "aggressive_sink_remat" | "aggsink" => {
                Some(Self::AggressiveSinkRemat)
            }
            "nohoistremat" | "nohoist_remat" | "no_hoist_remat" => Some(Self::NoHoistRemat),
            "nofixedremat" | "nofixed_remat" | "no_fixed_remat" => Some(Self::NoFixedRemat),
            "wideloads" | "wide_loads" | "load4" => Some(Self::WideLoads),
            "balancedwide" | "balanced_wide" => Some(Self::BalancedWide),
            "balancedrematwide" | "balanced_remat_wide" => Some(Self::BalancedRematWide),
            "balancedsinkrematwide" | "balanced_sink_remat_wide" => {
                Some(Self::BalancedSinkRematWide)
            }
            "nohoistwide" | "no_hoist_wide" => Some(Self::NoHoistWide),
            "aggressivesinkrematwide" | "aggressive_sink_remat_wide" => {
                Some(Self::AggressiveSinkRematWide)
            }
            "looponlydesc" | "loop_only_desc" => Some(Self::LoopOnlyDesc),
            "looponlydescwide" | "loop_only_desc_wide" => Some(Self::LoopOnlyDescWide),
            _ => None,
        }
    }
}

const PROFILES: &[(u64, OptProfile)] = include!("by_hash/profiles.rs");

struct EnvProfiles {
    file_digest: Option<[u8; 32]>,
    map: std::collections::HashMap<u64, OptProfile>,
    wildcard: Option<OptProfile>,
}

fn parse_profile_spec(spec: &str) -> EnvProfiles {
    let mut map = std::collections::HashMap::new();
    let mut wildcard = None;
    for raw_line in spec.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        for token in line.split([',', ';']) {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            let Some((lhs, rhs)) = token.split_once('=') else {
                continue;
            };
            let Some(prof) = OptProfile::parse(rhs) else {
                continue;
            };
            let key = lhs.trim();
            if key == "*" {
                wildcard = Some(prof);
            } else {
                let hex = key
                    .strip_prefix("0x")
                    .or_else(|| key.strip_prefix("0X"))
                    .unwrap_or(key);
                if let Ok(h) = u64::from_str_radix(hex, 16) {
                    map.insert(h, prof);
                }
            }
        }
    }
    EnvProfiles { map, wildcard, file_digest: None }
}

fn env_profiles() -> &'static EnvProfiles {
    static ENV: std::sync::OnceLock<EnvProfiles> = std::sync::OnceLock::new();
    ENV.get_or_init(|| {
        let Some(val) = std::env::var("LARP_SHADER_PROFILES").ok() else {
            return EnvProfiles {
                file_digest: None,
                map: std::collections::HashMap::new(),
                wildcard: None,
            };
        };
        let trimmed = val.trim();
        let Some(path) = trimmed.strip_prefix('@') else {
            return parse_profile_spec(trimmed);
        };
        // Hash the very same read used to select the rules, including failure.
        let read = std::fs::read_to_string(path);
        let mut hash = blake3::Hasher::new();
        hash.update(&[u8::from(read.is_ok())]);
        let text = read.unwrap_or_default();
        hash.update(text.as_bytes());
        let mut profiles = parse_profile_spec(&text);
        profiles.file_digest = Some(*hash.finalize().as_bytes());
        profiles
    })
}

pub(super) fn profile_file_digest() -> Option<[u8; 32]> {
    env_profiles().file_digest
}

/// The resolved optimization profile for program hash `h`.
/// Returns `OptProfile::Auto` for `h == 0` (synthetic modules outside `enter_hash`).
pub(crate) fn opt_profile_of(h: u64) -> OptProfile {
    if h == 0 {
        return OptProfile::Auto;
    }
    let env = env_profiles();
    if let Some(&prof) = env.map.get(&h) {
        return prof;
    }
    if let Some(prof) = env.wildcard {
        return prof;
    }
    PROFILES
        .iter()
        .find(|e| e.0 == h)
        .map_or(OptProfile::Auto, |e| e.1)
}

/// The resolved optimization profile of the program currently being emitted on this thread.
pub(crate) fn current_opt_profile() -> OptProfile {
    opt_profile_of(current_hash())
}

/// Programs whose LDS reads stay inside the group's memory in the lanes outside EXEC
/// (`lower::with_idle_lds_reads`). Each of them runs on a host of 32-lane waves in a form that
/// leaves skips or early-outs out, so that every lane walks to the group barriers its LDS
/// accesses need; the lanes the console keeps out of a region then stand at its `ds_read`s
/// with whatever their address registers last held (the places of each program with its
/// entries).
// The same holds for every program that reads LDS under a guard; the rule is by hash only so
// that the other programs' translations stay as they are.
const IDLE_LDS_READS: &[u64] = include!("by_hash/idle_lds_reads.rs");

/// Whether the program in `c` is one of [`IDLE_LDS_READS`].
pub(super) fn idle_lds_reads(c: &Container) -> bool {
    idle_lds_reads_of(hash(c))
}

fn idle_lds_reads_of(h: u64) -> bool {
    IDLE_LDS_READS.contains(&h)
}

/// Programs that are one console wave per group and keep wave-uniform data in VGPRs: the
/// lowering asks [`super::alike`] what every lane of the console wave holds alike and which
/// blocks the wave reaches together, instead of the plainer `lower::lane_uniform` and
/// `lower::all_lane_blocks`. A first-lane read of a value alike in every lane is then the
/// lane's own value (no exchange), and a branch on such values is one the wave takes
/// together (the two host waves can meet behind it).
const ALIKE: &[u64] = include!("by_hash/alike.rs");

/// Programs whose LDS is read and written in one lane-branch region that only lanes of one
/// half of the console wave enter (`lower::lds_meetings` with the lane's number): one host wave
/// holds all of them, and the halves meet before and after the region.
const HALF_WAVE_LDS: &[u64] = include!("by_hash/half_wave_lds.rs");

/// Programs whose lane reads (`v_readlane_b32` at a lane of the other host wave, in a block
/// every lane runs) that stand together in one block share their two group barriers, one LDS
/// dword each (`Lower::lane_reads`).
const BATCHED_LANE_READS: &[u64] = include!("by_hash/batched_lane_reads.rs");

/// Programs that load a 4-dword buffer view from their table only to read its record count
/// (dword 2) as a number, and use the view for nothing else (`Lower::descriptor_data`): the
/// count is the host view's size over the stride of the program's used-resource entry, as for
/// a view an instruction uses.
const COUNTED_VIEWS: &[u64] = include!("by_hash/counted_views.rs");

/// Programs whose immediate sampler is one of two constants by the branch the wave took
/// (`Lower::chosen_samplers`): each constant gets a static sampler of its own, the sample is made
/// with each at the same place and coordinates, and each channel is taken from the sample of the
/// edge the wave came into the join by. The host has no sampler handle that control flow picks
/// (neither a phi nor a select of handles), so the program does not translate otherwise. What
/// the console code does, and the places of each program: with the entries.
const CHOSEN_SAMPLERS: &[u64] = include!("by_hash/chosen_samplers.rs");

/// Programs of several console waves per group, on a host of 32-lane waves, whose LDS needs no
/// barrier beyond the console's own when each host wave runs as a wave of its own (local waves,
/// `lower::with_local_waves`): between two of the console's `s_barrier`s, every LDS dword that
/// one lane writes and another lane reads is touched only by atomics, or by one lane alone. The
/// two host waves of a console wave then keep every order the program relies on without the
/// group barriers a console wave split in two otherwise gets before its LDS accesses
/// (`lower::lds_meetings`), and the wave-wide values are the allocation idiom's, whose
/// reservation may be an atomic add on a counter in LDS (`lower::wave_local`), shared by the
/// whole group as a buffer counter is by every group. These programs' local waves reserve no
/// exchange dwords. (The host waves' own count, `wave_base`, keeps its barrier in the prologue.)
///
/// The number is the LDS the program's own arrays take, in dwords (the console allocates in
/// 512-byte steps): the dword the host waves count themselves with (`wave_base`) goes after it,
/// inside the 32 KiB a host group may have. Every form of the program gets its LDS cut to that
/// number, so the program must not reach past it: say in the entry what bounds its addresses.
const OWN_BARRIERS: &[(u64, u32)] = include!("by_hash/own_barriers.rs");

/// Pixel programs whose unordered views are all rasterizer ordered on the console (its
/// primitive-ordered section, which waits for the earlier overlapping waves before it reads
/// and writes them): every UAV handle of the program is declared rasterizer ordered
/// (`Shader::heap_handle`). What in the console code shows which views the section orders:
/// with the entries.
const ORDERED_VIEWS: &[u64] = include!("by_hash/ordered_views.rs");

/// Compute programs whose LDS atomic adds (`ds_add_u32`, `ds_add_rtn_u32`) are emitted as a
/// compare-exchange loop on the dword (`lower::Lower::lds_exchanged_add`) instead of an
/// `atomicrmw add`: the same value stored, the same old value returned, for a host driver that
/// refuses the pipeline of the program with the atomic add. What the program adds and what
/// the driver refuses: with the entries.
const EXCHANGED_ADDS: &[u64] = include!("by_hash/exchanged_adds.rs");

/// Programs whose scalar buffer reads (`s_buffer_load_dword*`) of a table's SRV at an offset
/// the code computes must stop at the title's view (`Lower::smem`): each such entry is taken
/// as a slot alone (`HostShader::slot_views`), so the host binds a raw view with the title's
/// bounds and D3D12 gives zero past it, as the console's range check does. Elsewhere the
/// entry may be served from the whole-heap view (`BYTES_IN_HEAP`), which keeps the view's
/// start but not its end. What the program reads past its view: with the entries.
const BOUNDED_SCALAR_READS: &[u64] = include!("by_hash/bounded_scalar_reads.rs");

/// Programs whose samples of the console's 2D array dimension read a cube array: the code works
/// out a face (`v_cubeid`) and adds 8 times the slice, and the title binds a cube array view
/// (`lower`, `array_kind`). As a 2D array such a read gets nothing: the host gives a program
/// an empty view where the bound one has another shape. What each reads: with the entries.
const CUBE_ARRAYS: &[(u64, usize)] = include!("by_hash/cube_arrays.rs");

/// `Rule::WaveWide` compute programs whose cross-lane operations inside the byte-offset range
/// `[from, to)` are wave-local early-outs or wave-uniform scalar spills rather than 64-lane
/// tile reductions: on a Wave32 host (`exchange.is_some()`), masks, mask-SCC tests, lane
/// reads/writes, and `v_readfirstlane_b32` inside `[from, to)` run per host wave with no
/// cross-wave LDS barriers and no outer branch widening, while everything outside `[from, to)`
/// (e.g. the tile reduction and first-lane atomic epilogue) keeps exact 64-lane `WaveWide`.
const LOCAL_WAVE_BODY: &[(u64, usize, usize)] = include!("by_hash/local_wave_body.rs");

// Ported from larp-more-better (GPL-3.0-or-later), PR #4426 and issue #90.
/// Immediate point samples that round coordinates on a 1/256 texel grid.
const ROUNDED_POINT_SAMPLES: &[u64] = include!("by_hash/rounded_point_samples.rs");
/// Partition the froxel columns between adjacent 8x8 groups. Controls the native fallback
/// only. The shipped replacement has its own compiled identity.
const SUBMERGED_VOLUME_COLUMNS: u64 = 0x926c_46ba_b3b8_6bd6;

fn cube_arrays_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_CUBE_ARRAYS").ok().as_deref().map(str::trim) != Some("0"))
}

fn local_wave_body_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_LOCAL_WAVE_BODY").ok().as_deref().map(str::trim) != Some("0"))
}

fn rounded_point_samples_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_ROUNDED_POINT_SAMPLES").ok().as_deref().map(str::trim) != Some("0"))
}

fn submerged_volume_columns_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_SUBMERGED_VOLUME_COLUMNS").ok().as_deref().map(str::trim) != Some("0"))
}

/// The lowering details switched on for one program. The default switches nothing on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lowering {
    /// [`ALIKE`].
    pub alike: bool,
    /// [`HALF_WAVE_LDS`].
    pub halves: bool,
    /// [`BATCHED_LANE_READS`].
    pub batch: bool,
    /// [`COUNTED_VIEWS`].
    pub counted: bool,
    /// [`CHOSEN_SAMPLERS`].
    pub chosen_samplers: bool,
    pub rounded_points: bool,
    pub submerged_volume_columns: bool,
    /// [`OWN_BARRIERS`]: the dwords of LDS the program's own arrays take.
    pub own_barriers: Option<u32>,
    /// [`ORDERED_VIEWS`].
    pub ordered_views: bool,
    /// [`EXCHANGED_ADDS`].
    pub exchanged_adds: bool,
    /// [`BOUNDED_SCALAR_READS`].
    pub bounded_scalar_reads: bool,
    /// [`CUBE_ARRAYS`].
    pub cube_array_sample: Option<usize>,
    /// [`LOCAL_WAVE_BODY`]: byte-offset range `[from, to)` kept wave-local on Wave32 hosts.
    pub local_wave_body: Option<(usize, usize)>,
    /// Table view containing a scalar unsigned UAV: user-data index and table dword.
    pub uint_buffer: Option<(u8, u32)>,
}

/// The lowering details of the program in `c`.
pub(super) fn lowering(c: &Container) -> Lowering {
    lowering_of(hash(c))
}

fn lowering_of(h: u64) -> Lowering {
    Lowering {
        alike: ALIKE.contains(&h),
        halves: HALF_WAVE_LDS.contains(&h),
        batch: BATCHED_LANE_READS.contains(&h),
        counted: COUNTED_VIEWS.contains(&h),
        chosen_samplers: CHOSEN_SAMPLERS.contains(&h),
        rounded_points: ROUNDED_POINT_SAMPLES.contains(&h) && rounded_point_samples_on(),
        submerged_volume_columns: h == SUBMERGED_VOLUME_COLUMNS && submerged_volume_columns_on(),
        own_barriers: OWN_BARRIERS.iter().find(|e| e.0 == h).map(|e| e.1),
        ordered_views: ORDERED_VIEWS.contains(&h),
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        bounded_scalar_reads: BOUNDED_SCALAR_READS.contains(&h),
        cube_array_sample: CUBE_ARRAYS.iter().find(|e| e.0 == h && cube_arrays_on()).map(|e| e.1),
        local_wave_body: LOCAL_WAVE_BODY
            .iter()
            .find(|e| e.0 == h && local_wave_body_on())
            .map(|e| (e.1, e.2)),
        uint_buffer: classifier_flags(h, classifier_uint())
            .or_else(|| (h == 0x9991e29feaa26e3e && sun_classifier_uint()).then_some((4, 480))),
    }
}

/// Whether the classifiers use R32_UINT for packed tile flags. Adapted from
/// VGLALALA/vodka-rdna 6b35050 and iceboerg00/larp-amd 526e909. This loses
/// tiled shadows on RTX 5060, so only AMD uses it by default.
pub fn classifier_uint() -> bool {
    static ASKED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    let asked = ASKED.get_or_init(|| {
        super::lighting_override(std::env::var("LARP_CLASSIFIER_UINT").ok().as_deref())
    });
    asked.unwrap_or_else(super::host_is_amd)
}

fn classifier_flags(hash: u64, enabled: bool) -> Option<(u8, u32)> {
    (enabled && matches!(hash, 0x9991e29feaa26e3e | 0x67353810417f6c19 | 0x4e9b58cc637d9272))
        .then_some((4, 480))
}

#[test]
fn amd_lighting_only_types_the_three_classifier_flag_buffers() {
    for amd in [false, true] {
        for (value, enabled) in [
            (None, amd),
            (Some("invalid"), amd),
            (Some("0"), false),
            (Some(" off "), false),
            (Some("FALSE"), false),
            (Some("1"), true),
            (Some(" On "), true),
        ] {
            let uint = super::lighting_override(value).unwrap_or(amd);
            for hash in [0x9991e29feaa26e3e, 0x67353810417f6c19, 0x4e9b58cc637d9272] {
                assert_eq!(classifier_flags(hash, uint), enabled.then_some((4, 480)));
            }
            assert_eq!(classifier_flags(0x9991e29feaa26e3f, uint), None);
        }
    }
}

thread_local! {
    /// The lowering details of the program being emitted on this thread ([`enter_lowering`]).
    static LOWERING: std::cell::Cell<Lowering> =
        const { std::cell::Cell::new(Lowering {
            alike: false,
            halves: false,
            batch: false,
            counted: false,
            chosen_samplers: false,
            rounded_points: false,
            submerged_volume_columns: false,
            own_barriers: None,
            ordered_views: false,
            exchanged_adds: false,
            bounded_scalar_reads: false,
            cube_array_sample: None,
            local_wave_body: None,
            uint_buffer: None,
        }) };
}

/// Restores the details that held before [`enter_lowering`] when dropped.
pub(super) struct EnteredLowering(Lowering);

impl Drop for EnteredLowering {
    fn drop(&mut self) {
        LOWERING.set(self.0);
    }
}

/// Makes `l` the current details on this thread until the result is dropped: the lowering
/// reads them ([`current_lowering`]) for every form of the program it tries.
pub(super) fn enter_lowering(l: Lowering) -> EnteredLowering {
    EnteredLowering(LOWERING.replace(l))
}

/// The lowering details of the program being emitted on this thread; none outside
/// [`enter_lowering`].
pub(super) fn current_lowering() -> Lowering {
    LOWERING.get()
}

/// Programs whose stripped forms (`ir::without_early_outs`, `ir::without_skips`, alone or under
/// the wave-wide branches) keep each `s_cbranch_execz` they leave out as a mark, and keep a wave
/// that has no lane left there from what the console does not run behind it (`ir::gone_on`,
/// `lower::Lower::gone`): at an early-out it ends; behind a skip it loads and stores nothing and
/// leaves every loop at its next test. What in the console code asks for it: with the entries.
///
/// Keyed by hash so that no other program reaches the code: CS_ClusterLightsWorldSpace
/// (d3e5b737ea7cc150), whose APPROXIMATE local-waves form also leaves early-outs out, chose
/// another form with it and stays as it was.
pub(super) const STRIPPED_GONE: &[u64] = include!("by_hash/stripped_gone.rs");

/// Programs of [`STRIPPED_GONE`] whose stripped forms also leave out the cautious half of the
/// stall guard (`ir::loops_open`): the tiled shadow programs, which keep skips to it and fall
/// to the approximate local-waves form with them (5 each in the first three). Their marks already end every loop
/// of a region for a wave with no lane left. Keyed by hash so that the water program the guard
/// was written for (CS_TransmissionVolumetrics_Tiled, dark 8 x 8 slabs without it) keeps it.
pub(super) const LOOPS_OPEN: &[u64] = &[
    0xd7db57731ada919b, // CS_ShadowRenderTiledCascadesAlphaPPPC
    0xb4b0427232707598, // CS_ShadowRenderTiledMiscHairPPPC
    0xabd7a22106898c66, // CS_ShadowRenderTiledMiscHairAlphaPPPC
    0xf133e35efed2a48a, // CS_ShadowRenderTiledCascadesAlphaCBPPPC
    0x20b78ee12ecdb57d, // CS_ShadowRenderTiledCascadesCBPPPC
    0xce79e9eba7ae0348, // CS_ShadowRenderTiledCascadesPPPC
    0xfa0bd10a35bfef3c, // CS_ShadowRenderTiledMiscAlphaPPPC
    0x922e1d0ee1e19a85, // CS_ShadowRenderTiledCascadesAlphaCB
    0xbe6ce5d849d51127, // CS_ShadowRenderTiledCascadesCB
];

/// Whether the program in `c` is one of [`LOOPS_OPEN`].
pub(super) fn loops_open(c: &Container) -> bool {
    LOOPS_OPEN.contains(&hash(c))
}

/// Whether the program in `c` is one of [`STRIPPED_GONE`].
pub(super) fn stripped_gone(c: &Container) -> bool {
    stripped_gone_of(hash(c))
}

fn stripped_gone_of(h: u64) -> bool {
    STRIPPED_GONE.contains(&h)
}

/// The hash `c` is known by, as a number (its 16 hex digits).
pub(super) fn hash(c: &Container) -> u64 {
    let h = blake3::hash(c.raw);
    u64::from_be_bytes(h.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// The rule for the program in `c`, if it has one.
pub(super) fn rule(c: &Container) -> Option<Rule> {
    rule_of(hash(c))
}

// Investigate packed tile words without changing either raster classifier.
fn sun_classifier_uint() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LARP_SUN_CLASSIFIER_UINT")
        .is_ok_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on")))
}

fn rule_of(h: u64) -> Option<Rule> {
    // The native volume fallback exchanges both halves of the 8x8 group on Wave32.
    if h == SUBMERGED_VOLUME_COLUMNS && super::host_uses_wave32() && submerged_volume_columns_on() {
        return Some(Rule::WaveWideMade);
    }
    if matches!(h, 0x922e1d0ee1e19a85 | 0xbe6ce5d849d51127 | 0x2620_6188_6907_2a85)
        && !crate::paired_shadows()
    {
        return (h == 0x2620_6188_6907_2a85).then_some(Rule::WaveWide);
    }
    WHOLE.iter().find(|e| e.0 == h).map(|e| e.1)
}

// CS_TemporalResolve2_Water. Adapted from TibixDev, iceboerg00/larp-amd #720
// (d13781ef). The two five-tap fallback searches omit the depth-guided
// taps' ray-ID check. These are byte offsets in this exact program.
const WATER_RESOLVE: u64 = 0x9a33_a94e_2820_9a2f;
const WATER_FALLBACK_LOADS: &[usize] = &[
    0x12244, 0x12294, 0x122d0, 0x12314, 0x1236c,
    0x1246c, 0x124bc, 0x124f8, 0x1253c, 0x12594,
];
// (root table slot, dword in the table), as returned by Lower::table_place.
const WATER_RADIANCE: (u8, u32) = (1, 13 * 8);
const WATER_RAY_ID: (u8, u32) = (1, 6 * 8);
// The center and all 85 guided neighbors mask bit 29 before accepting
// radiance (first v_and_b32 at 0x5f8). The no-ray sentinel also sets it.
pub(super) const WATER_REJECT_BIT: u32 = 1 << 29;

pub(super) fn water_ray_load(hash: u64, place: Option<(u8, u32)>) -> bool {
    hash == WATER_RESOLVE && place == Some(WATER_RAY_ID)
}

pub(super) fn water_fallback_load(hash: u64, offset: usize) -> bool {
    hash == WATER_RESOLVE && WATER_FALLBACK_LOADS.contains(&offset)
}

/// Reuse the ray ID only if the same table already supplies its texture SRV.
pub(super) fn water_ray_view(
    radiance: Option<(u8, u32)>,
    user_data: u8,
    used: &[crate::UsedResource],
) -> Option<(u8, u32)> {
    (radiance == Some(WATER_RADIANCE)
        && used.iter().any(|u| {
            u.root == crate::RootType::Table
                && u.kind == crate::ResourceType::Srv
                && u.user_data == user_data
                && (u.slot, u.table_offset_dwords) == WATER_RAY_ID
                && u.dwords == 8
        }))
    .then_some(WATER_RAY_ID)
}

fn feed_water_fallback(f: &mut Feed, hash: u64) -> bool {
    if hash != WATER_RESOLVE {
        return false;
    }
    f.u64(11);
    f.u32(WATER_REJECT_BIT);
    for (slot, dword) in [WATER_RADIANCE, WATER_RAY_ID] {
        f.u8(slot);
        f.u32(dword);
    }
    f.list(WATER_FALLBACK_LOADS, |f, &offset| f.usize(offset));
    true
}

/// [`rules_for`] of a program no table names.
pub const NO_RULES: [u8; 32] = [0; 32];

/// The programs of the reflections' rays that count the place of a pixel's words as
/// `3 * (width * y + x)` in floats, which hold every whole number up to 2^24: from the
/// 5,592,405th pixel on, every other one read and wrote a word beside its own. The title
/// traces half the pixels; Beer RR traces them all, so at a native 3840x2160 the reflections
/// went to stripes from line 1456 down. They count in whole numbers here (`lower`,
/// `v_cvt_u32_f32`).
const WHOLE_PLACES: &[u64] = &[
    0x0494_59e0_c78e_0d50,
    0x06bb_6e72_8c7c_99bf,
    0x0873_f80d_d84a_3c5c,
    0x08e5_0a38_1bf0_a55d,
    0x0fa0_a1fc_b90a_8d21,
    0x130d_3d04_172e_5456,
    0x381b_0f53_73ee_35d4,
    0x381e_f164_94cc_782d,
    0x3b91_b8b7_fbd3_6f87,
    0x41d9_4341_5588_0e8a,
    0x47c4_6db3_87f3_0d7e,
    0x4be5_9685_cba3_5bdf,
    0x51ad_a146_938b_49a2,
    0x6254_3c14_e97e_7ed7,
    0x645f_9200_02a6_a43f,
    0x6d7f_e774_5ab9_c6d8,
    0x7168_dd78_1ca7_efb9,
    0x8e5d_070d_8d47_93ea,
    0xa647_8bc7_f371_1c07,
    0xbb85_ae39_b748_72a7,
    0xbe1e_7049_f0bd_75d0,
    0xc446_97c4_f620_d86e,
    0xd1dd_30f4_25ea_54d4,
    0xf8f7_1293_0c60_6707,
    0xfd83_93c7_f4e0_e3da,
];

/// Programs that read light from textures and buffers that can be infinite there: bloom, coronas,
/// ray traced and bounced light, shadow masks, scene resolves and decals. A factor of zero gives
/// zero whatever the other is on the console, and NaN here, which their filters spread over the
/// night sky and dark interiors. The list is larp-more-better's (v0.6.1, GPL-3.0-or-later, the 57
/// programs it audited), with the two programs of the final picture.
const SOUND_GUARDS: &[u64] = &[
    0x0354_6d9c_50d8_2518,
    0x0a5e_cfee_6b79_e13b,
    0x0b92_2bb7_5dab_88ed,
    0x0ea6_fac3_8d09_6770,
    0x1069_ceb5_74bc_92ca,
    0x16a2_99aa_a23d_8bfb,
    0x17e7_3620_4a05_a105,
    0x24da_8a76_ee9d_2bda,
    0x27ed_a70a_9b51_b1b7,
    0x2c35_92e9_bbad_543f,
    0x2d16_a9b3_0ad8_b6bb,
    0x2da4_beb3_8650_9b77,
    0x2dc3_64df_5d32_78b8,
    0x2f01_0181_4913_d7df,
    0x2fc5_d11e_ce80_c884,
    0x3499_2f2b_65a7_89a5,
    0x349b_3692_41a4_a2c0,
    0x34fb_51b8_a031_2e82,
    0x3e55_d5ea_47db_cfb1,
    0x4031_c6c0_5fa7_ec48,
    0x441c_0b39_40dd_fa2d,
    0x488b_12f5_81b3_7bfc,
    0x5053_352a_c437_0ca1,
    0x51b2_cf55_e244_b3f5,
    0x53f2_42cb_8226_00f4,
    0x559f_b027_c6d5_b1db,
    0x58ea_f4a1_7110_2e0a,
    0x5964_b734_c70b_91eb,
    0x5cf0_0dc3_9042_edaf,
    0x6318_f669_e4f1_7d65,
    0x6338_1c32_50b2_87fa,
    0x6547_aeee_f562_cc81,
    0x6fad_2980_c277_4c90,
    0x7188_3e40_620a_567a,
    0x773e_5dd5_d74e_ba77,
    0x78f5_4f95_839e_3adf,
    0x7c64_9c42_2f62_08e4,
    0x81c5_35cf_85fd_9fd5,
    0x84ca_b312_955c_0693,
    0x8cb2_7ccf_2d50_c606,
    0x93cb_d0fb_e56c_13e3,
    0x940c_2635_dc13_12f4,
    0x9a33_a94e_2820_9a2f,
    0xa1f0_8b8b_7d51_4a39,
    0xaa23_4683_ca38_0edb,
    0xac0a_990d_1e41_00f9,
    0xb8b8_48e6_fed7_f700,
    0xb927_05a8_d54e_0bdc,
    0xb968_8048_2a17_f632,
    0xc256_ba4a_5ae0_7ebe,
    0xc418_3d3c_bee2_8e8e,
    0xc89f_7bd3_8af4_f529,
    0xca51_795a_f843_817e,
    0xd101_b707_15db_f2ce,
    0xdce0_85c0_7b94_14b6,
    0xdf58_31eb_7400_953d,
    0xe57c_a014_4ecd_8f70,
    0xefb3_e6d8_8a34_7c60,
    0xff6f_df23_ce0b_9048,
];

/// [`rules_for`]'s tag of [`SOUND_GUARDS`].
const SOUND_GUARDS_TAG: u64 = u64::from_le_bytes(*b"soundgrd");

/// Whether what the current program reads from memory is taken for finite, and with it most of its
/// multiplies need no test against zero (`bitcode::non_finite`). `LARP_FEWER_GUARDS=0` keeps every
/// test that only memory's contents could make useless.
pub(super) fn finite_memory() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::lower::env_switch_on("LARP_FEWER_GUARDS"))
        && !SOUND_GUARDS.contains(&current_hash())
}

/// [`rules_for`]'s tag of [`whole_places_of`].
const WHOLE_PLACES_TAG: u64 = u64::from_le_bytes(*b"wholeplc");

/// Whether program `h` is one of [`WHOLE_PLACES`]; `LARP_WHOLE_PLACES=0` leaves them all as the
/// title made them. Not in [`crate::SWITCHES`]: [`rules_for`] keys it, for these programs alone.
fn whole_places_of(h: u64) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    WHOLE_PLACES.contains(&h) && *ON.get_or_init(|| super::lower::env_switch_on("LARP_WHOLE_PLACES"))
}

/// [`whole_places_of`] the current program.
pub(super) fn whole_places() -> bool {
    whole_places_of(current_hash())
}

/// The rules by hash that apply to the program in `container`, as one digest of their values
/// (not of their source text, so that a comment or the order of a table's entries changes
/// nothing): what each lookup above gives for it, the same lookups [`super::translate`]
/// consults, and the [`super::sites`] entry ([`super::sites::feed`]), each in a canonical
/// encoding behind a tag of its own; [`NO_RULES`] when none applies. The shader cache keys
/// each translation on it (`larp-gpu` `shader_cache`), and the tables' data files
/// (`by_hash/`, `sites/`) are not among the translator's sources ([`crate::sources`]): an
/// entry edited, added or removed changes the key of the programs it applies to and of no
/// other. What an entry's fields mean is this file's and the lowering's code, which are.
pub fn rules_for(container: &[u8]) -> [u8; 32] {
    let Ok(c) = Container::parse(container) else {
        return NO_RULES;
    };
    let h = hash(&c);
    let mut f = Feed(blake3::Hasher::new());
    // Hash the stored code once for both the replacements and their LDS allocation.
    let mut any = super::translated_program(&c)
        .is_ok_and(|p| feed_code(&mut f, p.code.len(), code_key(&p.code)));
    if whole_places_of(h) {
        f.u64(WHOLE_PLACES_TAG);
        any = true;
    }
    if SOUND_GUARDS.contains(&h) {
        f.u64(SOUND_GUARDS_TAG);
        any = true;
    }
    // [`TABLE`], by the code's key
    let r = rules(&c);
    if r != Rules::default() {
        let Rules { swizzle_exec, unread } = r;
        f.u64(2);
        f.bool(swizzle_exec);
        f.list(unread, |f, u| {
            let Unread { join, from, regs } = u;
            f.usize(*join);
            f.usize(*from);
            f.list(regs, |f, &r| f.reg(r));
        });
        any = true;
    }
    // [`WHOLE`]
    if let Some(rule) = rule_of(h) {
        f.u64(3);
        f.u64(match rule {
            Rule::WaveWide => 0,
            Rule::LanePairs => 1,
            Rule::ConsoleBranches => 2,
            Rule::WaveWideMade => 3,
            Rule::LocalWaves => 4,
        });
        any = true;
    }
    // the lowering lists
    let l = lowering_of(h);
    if l != Lowering::default() {
        let Lowering {
            alike, halves, batch, counted, chosen_samplers, own_barriers, ordered_views, exchanged_adds,
            bounded_scalar_reads, cube_array_sample, local_wave_body, rounded_points,
            submerged_volume_columns, uint_buffer,
        } = l;
        f.u64(4);
        for on in [alike, halves, batch, counted, chosen_samplers] {
            f.bool(on);
        }
        match own_barriers {
            None => f.u64(0),
            Some(dwords) => {
                f.u64(1);
                f.u32(dwords);
            }
        }
        f.bool(ordered_views);
        f.bool(exchanged_adds);
        if let Some((user_data, dword)) = uint_buffer {
            f.u64(8);
            f.u64(u64::from(user_data));
            f.u32(dword);
        }
        if bounded_scalar_reads {
            f.u64(9);
        }
        if let Some(offset) = cube_array_sample {
            f.u64(13);
            f.usize(offset);
        }
        if let Some((from, to)) = local_wave_body {
            f.u64(14);
            f.usize(from);
            f.usize(to);
        }
        if rounded_points {
            f.u64(15);
        }
        if submerged_volume_columns {
            f.u64(16);
        }
        any = true;
    }
    if idle_lds_reads_of(h) {
        f.u64(5);
        any = true;
    }
    if stripped_gone_of(h) {
        f.u64(6);
        any = true;
    }
    any |= feed_water_fallback(&mut f, h);
    // Night windows (larp-more-better #437, tag 14): the programs
    // `emit::lower::window_rooms` rewrites. There the scoped sources of the
    // old renderer key only these; here `window_rooms.rs` is among
    // [`crate::sources`], so every translation rekeys with it anyway, and
    // this tag only keeps the affected set named in the digest.
    if super::lower::window_rooms::affected(h) {
        f.u64(14);
        any = true;
    }
    // (tag 7)
    any |= super::sites::feed(h, &mut f);
    // (tag 8) per-shader optimization profile (`PROFILES` / `LARP_SHADER_PROFILES`)
    let prof = opt_profile_of(h);
    if prof != OptProfile::Auto {
        f.u64(8);
        f.u64(prof.tag());
        any = true;
    }
    if any { *f.0.finalize().as_bytes() } else { NO_RULES }
}

fn feed_code(f: &mut Feed, len: usize, fnv: u64) -> bool {
    let mut any = feed_replacements(f, code_rules_for(len, fnv));
    // [`LDS_BYTES`], by the same code
    if let Some(bytes) = lds_rule(len, fnv) {
        f.u64(10);
        f.u32(bytes);
        any = true;
    }
    any
}

fn feed_replacements(f: &mut Feed, rules: impl Iterator<Item = &'static Code>) -> bool {
    let mut any = false;
    for rule in rules {
        let Code { len, fnv, from, to, words, every_host } = rule;
        f.u64(1);
        f.usize(*len);
        f.u64(*fnv);
        f.usize(*from);
        f.usize(*to);
        f.list(words, |f, &w| f.u32(w));
        f.bool(*every_host);
        any = true;
    }
    any
}

/// The encoding [`rules_for`] digests: every number as 8 bytes little-endian, a list with its
/// length first, a choice by a number of its own.
pub(super) struct Feed(blake3::Hasher);

impl Feed {
    pub(super) fn u64(&mut self, v: u64) {
        self.0.update(&v.to_le_bytes());
    }

    pub(super) fn usize(&mut self, v: usize) {
        self.u64(v as u64);
    }

    pub(super) fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    pub(super) fn u8(&mut self, v: u8) {
        self.u64(u64::from(v));
    }

    pub(super) fn bool(&mut self, v: bool) {
        self.u64(u64::from(v));
    }

    pub(super) fn reg(&mut self, r: Reg) {
        match r {
            Reg::S(n) => {
                self.u64(0);
                self.u8(n);
            }
            Reg::Scc => self.u64(1),
            Reg::V(n) => {
                self.u64(2);
                self.u8(n);
            }
        }
    }

    pub(super) fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.usize(items.len());
        for item in items {
            each(self, item);
        }
    }
}

#[cfg(test)]
mod whiskey_sun_tile_tests {
    use super::SUN_TILE_PACK;

    #[test]
    fn packed_tile_writes_are_single_word_scalar_edits() {
        let expected = [
            (7424usize, 0x7c6d_ae8c_1b0c_607bu64, [0x1330usize, 0x1354]),
            (5376, 0xef59_5edc_73bc_edba, [0x0c6c, 0x0ca4]),
        ];
        assert_eq!(SUN_TILE_PACK.len(), expected.len() * 2);
        for (pair, (len, fnv, offsets)) in SUN_TILE_PACK.chunks_exact(2).zip(expected) {
            let mut bytes = Vec::new();
            for (patch, offset) in pair.iter().zip(offsets) {
                assert_eq!((patch.len, patch.fnv), (len, fnv));
                assert_eq!((patch.from, patch.to, patch.words.len()), (offset, offset + 4, 1));
                bytes.extend(patch.words[0].to_le_bytes());
            }
            bytes.extend(0xbf81_0000u32.to_le_bytes());
            let ins = crate::gfx10::decode(&bytes).unwrap();
            assert_eq!(ins[0].name(), Some("s_and_b32"));
            assert_eq!(ins[1].name(), Some("s_lshl4_add_u32"));
            assert_eq!(ins[2].name(), Some("s_endpgm"));
        }
    }

    #[test]
    fn material_bits_cannot_set_unrelated_shadow_flags() {
        let [mask_hbo, pack_hbo, mask_std, pack_std] = SUN_TILE_PACK else {
            panic!("expected four edits (DepthProcessingHBO + DepthProcessing)")
        };
        // SOP2 destination and two scalar source encodings.
        let regs = |w: u32| ((w >> 16) & 127, w & 255, (w >> 8) & 255);
        for (mask, pack, want_mask, want_pack) in [
            (mask_hbo, pack_hbo, (9, 20, 128 + 15), (46, 9, 8)),
            (mask_std, pack_std, (11, 16, 128 + 15), (44, 11, 10)),
        ] {
            let (dst, src, literal) = regs(mask.words[0]);
            let (out, high, low) = regs(pack.words[0]);
            assert_eq!((dst, src, literal), want_mask);
            assert_eq!((out, high, low), want_pack);
            for any in 0..=255u32 {
                for all in 0..=15 {
                    let packed = ((any & (literal - 128)) << 4) + all;
                    assert_eq!(packed.min(255), ((any << 4) | all) & 255);
                    assert_eq!(packed & 2, all & 2);
                }
            }
        }
    }
}

#[cfg(test)]
mod reflection_tests;

#[cfg(test)]
mod sun_tile_tests;

#[cfg(test)]
mod water_fallback_tests {
    use super::*;
    use crate::{ResourceType, RootType, UsedResource};

    #[test]
    fn only_two_five_tap_searches_are_guarded_and_keyed() {
        let mut expected = Feed(blake3::Hasher::new());
        expected.u64(11);
        expected.u32(0x2000_0000);
        for dword in [104, 48] {
            expected.u8(1);
            expected.u32(dword);
        }
        expected.usize(10);
        for base in [0x12244, 0x1246c] {
            for delta in [0, 0x50, 0x8c, 0xd0, 0x128] {
                let offset = base + delta;
                assert!(water_fallback_load(0x9a33_a94e_2820_9a2f, offset));
                assert!(!water_fallback_load(WATER_RESOLVE ^ 1, offset));
                expected.usize(offset);
            }
        }
        assert!(!water_fallback_load(WATER_RESOLVE, 0x112bc)); // depth-guided tap
        assert!(!water_fallback_load(WATER_RESOLVE, 0x127b8)); // history input
        let mut actual = Feed(blake3::Hasher::new());
        assert!(!feed_water_fallback(&mut actual, WATER_RESOLVE ^ 1));
        assert!(feed_water_fallback(&mut actual, WATER_RESOLVE));
        assert_eq!(actual.0.finalize(), expected.0.finalize());
    }

    #[test]
    fn ray_id_requires_the_matching_table_and_texture_view() {
        let id = UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 48,
            lower_bound: 6,
            stride: 0,
            dwords: 8,
            user_data: 4,
            slot: 1,
        };
        let color = Some((1, 104));
        assert!(water_ray_load(WATER_RESOLVE, Some((1, 48))));
        assert!(!water_ray_load(WATER_RESOLVE ^ 1, Some((1, 48))));
        for wrong in [None, Some((2, 48)), Some((1, 40)), color] {
            assert!(!water_ray_load(WATER_RESOLVE, wrong));
        }
        assert_eq!(water_ray_view(color, 4, &[id]), Some((1, 48)));
        for wrong in [None, Some((2, 104)), Some((1, 96))] {
            assert_eq!(water_ray_view(wrong, 4, &[id]), None);
        }
        assert_eq!(water_ray_view(color, 4, &[]), None);
        for wrong in [
            UsedResource { slot: 2, ..id },
            UsedResource { user_data: 5, ..id },
            UsedResource { table_offset_dwords: 56, ..id },
            UsedResource { root: RootType::Descriptor, ..id },
            UsedResource { kind: ResourceType::Uav, ..id },
            UsedResource { dwords: 4, ..id },
        ] {
            assert_eq!(water_ray_view(color, 4, &[wrong]), None);
        }
    }
}

#[cfg(test)]
mod loops_open_tests {
    use super::*;

    /// The nine tiled shadow programs that leave the cautious stall guard out.
    const SHADOWS: [u64; 9] = [
        0xd7db57731ada919b,
        0xb4b0427232707598,
        0xabd7a22106898c66,
        0xf133e35efed2a48a,
        0x20b78ee12ecdb57d,
        0xce79e9eba7ae0348,
        0xfa0bd10a35bfef3c,
        0x922e1d0ee1e19a85,
        0xbe6ce5d849d51127,
    ];

    /// CS_TV_Tiled, the water program the cautious guard was written for.
    const WATER: u64 = 0x5dc3b25986622949;

    #[test]
    fn the_table_holds_the_nine_shadow_programs_and_nothing_else() {
        let mut table = LOOPS_OPEN.to_vec();
        table.sort_unstable();
        let mut shadows = SHADOWS.to_vec();
        shadows.sort_unstable();
        assert_eq!(table, shadows);
    }

    #[test]
    fn every_shadow_program_is_also_stripped_gone() {
        // The table only narrows STRIPPED_GONE: a program outside it never reaches the guard.
        for h in SHADOWS {
            assert!(stripped_gone_of(h), "{h:#018x}");
        }
    }

    #[test]
    fn the_water_program_keeps_the_cautious_guard() {
        // It is stripped like the shadows, so only this table keeps the guard on for it.
        assert!(stripped_gone_of(WATER));
        assert!(!LOOPS_OPEN.contains(&WATER));
    }

    #[test]
    fn rounded_point_samples_and_volume_columns_are_hash_specific() {
        let atlas = 0x52a8_6f2c_41d1_882b;
        assert_eq!(lowering_of(atlas).rounded_points, rounded_point_samples_on());
        assert!(!lowering_of(atlas ^ 1).rounded_points);
        assert_eq!(lowering_of(SUBMERGED_VOLUME_COLUMNS).submerged_volume_columns, submerged_volume_columns_on());
        assert!(!lowering_of(SUBMERGED_VOLUME_COLUMNS ^ 1).submerged_volume_columns);
        assert_eq!(rule_of(SUBMERGED_VOLUME_COLUMNS), Some(Rule::WaveWideMade));
        assert_eq!(rule_of(0xe75ab410050ae3e0), Some(Rule::LanePairs));
        for hash in [0xc9da71da40af2e28, 0xdf3cf10a274e26ca] {
            assert_eq!(rule_of(hash), Some(Rule::WaveWideMade));
        }
    }

    #[test]
    fn cube_array_programs_reach_the_lowering() {
        assert_eq!(CUBE_ARRAYS.len(), 6);
        for &(h, offset) in CUBE_ARRAYS {
            assert_eq!(lowering_of(h).cube_array_sample, cube_arrays_on().then_some(offset));
        }
        assert_eq!(lowering_of(0).cube_array_sample, None);
    }

    #[test]
    fn shadow_bodies_reach_the_lowering() {
        assert_eq!(LOCAL_WAVE_BODY.len(), 3);
        for &(h, from, to) in LOCAL_WAVE_BODY {
            assert_eq!(rule_of(h), Some(Rule::WaveWide));
            assert_eq!(lowering_of(h).local_wave_body, local_wave_body_on().then_some((from, to)));
        }
        assert_eq!(lowering_of(0).local_wave_body, None);
    }

    #[test]
    fn tables_name_each_program_once() {
        let tables: [(&str, Vec<u64>); 18] = [
            ("CUBE_ARRAYS", CUBE_ARRAYS.iter().map(|e| e.0).collect()),
            ("TABLE", TABLE.iter().map(|e| e.0).collect()),
            ("WHOLE", WHOLE.iter().map(|e| e.0).collect()),
            ("PROFILES", PROFILES.iter().map(|e| e.0).collect()),
            ("OWN_BARRIERS", OWN_BARRIERS.iter().map(|e| e.0).collect()),
            ("IDLE_LDS_READS", IDLE_LDS_READS.to_vec()),
            ("ALIKE", ALIKE.to_vec()),
            ("HALF_WAVE_LDS", HALF_WAVE_LDS.to_vec()),
            ("BATCHED_LANE_READS", BATCHED_LANE_READS.to_vec()),
            ("COUNTED_VIEWS", COUNTED_VIEWS.to_vec()),
            ("ROUNDED_POINT_SAMPLES", ROUNDED_POINT_SAMPLES.to_vec()),
            ("CHOSEN_SAMPLERS", CHOSEN_SAMPLERS.to_vec()),
            ("ORDERED_VIEWS", ORDERED_VIEWS.to_vec()),
            ("EXCHANGED_ADDS", EXCHANGED_ADDS.to_vec()),
            ("BOUNDED_SCALAR_READS", BOUNDED_SCALAR_READS.to_vec()),
            ("LOCAL_WAVE_BODY", LOCAL_WAVE_BODY.iter().map(|e| e.0).collect()),
            ("STRIPPED_GONE", STRIPPED_GONE.to_vec()),
            ("LOOPS_OPEN", LOOPS_OPEN.to_vec()),
        ];
        for (name, table) in tables {
            let mut seen = std::collections::HashSet::new();
            let twice: Vec<String> = table
                .iter()
                .filter(|&&h| !seen.insert(h))
                .map(|h| format!("{h:016x}"))
                .collect();
            assert!(twice.is_empty(), "{name} names {twice:?} more than once");
        }
    }

    /// The decoration blur's two programs, and no other, read their table's SRV with bounds.
    #[test]
    fn bounded_scalar_reads_name_the_decoration_blur_only() {
        for h in [0xfd67_a8f1_ed9d_bd52, 0x99c7_7b68_6a2d_332c] {
            let on = Lowering { bounded_scalar_reads: true, ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert!(!lowering_of(0xfd67_a8f1_ed9d_bd53).bounded_scalar_reads);
        assert_eq!(BOUNDED_SCALAR_READS.len(), 2);
    }

    /// The three `CS_GenerateShadowMasks*` `WaveWide` programs keep their shadow-sampling body
    /// wave-local on Wave32 while preserving full 64-lane `WaveWide` epilogues.
    #[test]
    fn local_wave_body_names_the_three_shadow_mask_programs_only() {
        let expected = [
            (0x0a5ecfee6b79e13b, 0x10b0, 0x7048),
            (0xbc76_c37f_9fa3_672b, 0x1080, 0x7018),
            (0x12b0_005a_30bc_18a9, 0x1250, 0x6fb8),
        ];
        assert_eq!(LOCAL_WAVE_BODY.len(), expected.len());
        for (h, from, to) in expected {
            assert!(from < to && from % 4 == 0 && to % 4 == 0, "{h:016x}");
            assert_eq!(rule_of(h), Some(Rule::WaveWide), "{h:016x}");
            let on = Lowering { local_wave_body: Some((from, to)), ..Lowering::default() };
            assert_eq!(lowering_of(h), on, "{h:016x}");
        }
        assert_eq!(lowering_of(0x0a5ecfee6b79e13c).local_wave_body, None);
    }
}

#[cfg(test)]
mod tiled_shadow_tests {
    use super::stripped_gone_of;

    #[test]
    fn tiled_shadows_keep_distinct_routes_and_guarded_fallbacks() {
        let paired = [
            0xab5455fc6abb804f, 0x31d703207b51549a, 0x1d44a723bdebbf27,
            0x65de113e23fa4fdd, 0x466ec41d3f9d24c0, 0x56f3bf2d9388e5a7,
            0x240cb516c1af0bc3, 0xb4b0427232707598, 0xabd7a22106898c66,
            0xd7db57731ada919b, 0x804b342cb4b9d1e9, // existing MiscCB route
            0x922e1d0ee1e19a85, 0xbe6ce5d849d51127, // two #432 routes, measured faster paired
        ];
        for h in paired {
            assert_eq!(super::rule_of(h), Some(super::Rule::LanePairs), "{h:016x}");
            assert!(stripped_gone_of(h), "missing guarded fallback: {h:016x}");
        }
        // The four other #432 routes, plus the translated fallback for plain Cascades.
        for h in [0xf133e35efed2a48a, 0x20b78ee12ecdb57d, 0xce79e9eba7ae0348,
                  0xfa0bd10a35bfef3c, 0x191ecaed66eea3b1] {
            assert_eq!(super::rule_of(h), None, "{h:016x}");
            assert!(stripped_gone_of(h), "missing guarded form: {h:016x}");
        }
    }

    #[test]
    fn parses_profile_specs() {
        use super::{OptProfile, parse_profile_spec};
        let spec = "# comment\n922e1d0ee1e19a85=BalancedSinkRemat\n0xbba90b2f00000001 = agg, *=Standard\n";
        let parsed = parse_profile_spec(spec);
        assert_eq!(
            parsed.map.get(&0x922e1d0ee1e19a85),
            Some(&OptProfile::BalancedSinkRemat)
        );
        assert_eq!(
            parsed.map.get(&0xbba90b2f00000001),
            Some(&OptProfile::Aggressive)
        );
        assert_eq!(parsed.wildcard, Some(OptProfile::Standard));
    }
}

#[cfg(test)]
mod wide_tiles_audit {
    use super::*;

    // Two readers extract coordinates and flags in separate stretches.
    // Compare byte ranges by stored code key, including siblings in this table.
    #[test]
    fn the_wide_tiles_table_is_well_formed_and_clear_of_the_other_tables() {
        let writers = WIDE_TILES.iter().filter(|t| t.role == TileRole::Writer).count();
        assert_eq!((writers, WIDE_TILES.len() - writers), (2, 34));
        let mut programs = std::collections::HashSet::new();
        for (i, tile) in WIDE_TILES.iter().enumerate() {
            let c = &tile.code;
            programs.insert((c.len, c.fnv));
            assert!(c.every_host);
            assert!(c.from < c.to && c.to <= c.len);
            assert_eq!(c.from % 4, 0);
            assert_eq!(c.to - c.from, std::mem::size_of_val(c.words));

            // Lowering uses container IDs, not the FNV of the stored code.
            // These sample offsets and wave bodies are disjoint even without
            // filtering by program. Rounded point samples replace no bytes.
            for &(_, offset) in CUBE_ARRAYS {
                assert!(!(c.from..c.to).contains(&offset));
            }
            for &(_, from, to) in LOCAL_WAVE_BODY {
                assert!(c.to <= from || to <= c.from);
            }

            for other in CODE
                .iter()
                .chain(SUN_TILE_PACK)
                .chain(WATER_TAPS)
                .chain(WIDE_TILES[..i].iter().map(|t| &t.code))
            {
                if (c.len, c.fnv) == (other.len, other.fnv) {
                    assert!(
                        c.to <= other.from || other.to <= c.from,
                        "program {:#x}:{:#x}: {:#x}..{:#x} overlaps {:#x}..{:#x}",
                        c.len, c.fnv, c.from, c.to, other.from, other.to
                    );
                }
            }
        }
        assert_eq!(programs.len(), 34);
    }

    #[test]
    fn both_wave_sizes_apply_and_key_every_wide_tile_site() {
        let check = || {
            for tile in WIDE_TILES {
                let c = &tile.code;
                let active = code_rules_for(c.len, c.fnv);
                assert_eq!(active.filter(|r| r.from == c.from && r.words == c.words).count(), 1);
                let mut key = Feed(blake3::Hasher::new());
                assert!(feed_code(&mut key, c.len, c.fnv));
                assert!(wide_tile_rules(c.len, c.fnv ^ 1).next().is_none());
                assert!(wide_tile_rules(c.len + 4, c.fnv).next().is_none());
            }
        };
        super::super::lower::with_forced_wave32(check);
        super::super::lower::with_lane_pairs(check);
    }
}
