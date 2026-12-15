//! Ultra GI reflection ranges, adapted from aqu1nex (VODKA #533),
//! Nerr/larp-nerr f73e22b and sov87's larp-rt-ultra.
//! Each frame reset computes reciprocals of the three range lengths (`0x80`, `0x90`, `0xa0`).
//! The unused Ultra preset ships with three zero denominators (`[1.0; 4]`).
//!
//! `LARP_GI_ULTRA_RANGE` selects the repaired `[min, max]` roughness range written into Ultra:
//! - unset / `medium` (default): `[0.75, 1.0]` (console Medium ranges, reciprocal 4.0)
//! - `wide`: `[0.90, 1.0]` (keeps RT reflections active on rougher surfaces up to 0.90, reciprocal 10.0)
//! - `max`: `[0.95, 1.0]` (closest safe finite range to Ultra's shipped 1.0 cutoff, reciprocal 20.0)
//! - `<min>,<max>`: custom finite floats with `0.0 <= min < max <= 1.0` and `max - min >= 0.05`

pub(super) const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
pub(super) const TABLE: u32 = 0x06b4_d760;
const ROW: usize = 0x100;
pub(super) const SIZE: usize = ROW * 4;

/// Screen Probes GI reset min-latch at `0x141EE805E..0x141EE8065`:
/// `cmp r15d, esi; cmovae r15d, esi` latches `min(prev, row[+0x00])`, leaving
/// `[0x146B4DC88]` stuck at `8` after a live `Ultra -> High` rollback (over-allocating
/// 130,560 probes / 4 extra buffers and enabling an unused upsample path).
/// Patch `cmovae r15d, esi` (`44 0F 43 FE`) -> `mov r15d, esi; nop` (`41 89 F7 90`).
pub(super) const PROBE_LATCH_RVA: u32 = 0x01EE_805E;
pub(super) const PROBE_LATCH_LEN: usize = 7;
const PROBE_LATCH_OLD: [u8; PROBE_LATCH_LEN] = [0x41, 0x39, 0xF7, 0x44, 0x0F, 0x43, 0xFE];
const PROBE_LATCH_NEW: [u8; PROBE_LATCH_LEN] = [0x41, 0x39, 0xF7, 0x41, 0x89, 0xF7, 0x90];
const RANGES: [usize; 3] = [0x80, 0x90, 0xa0];
const MIN_SPAN: f32 = 0.05;
const DEFAULT_RANGE: (f32, f32) = (0.75, 1.0);
const SHIPPED: [[f32; 4]; 4] = [
    [0.5, 1.0, 0.5, 0.5],
    [0.75, 1.0, 0.75, 0.75],
    [0.0, 0.25, 0.0, 0.0],
    [1.0; 4],
];

/// Parses `LARP_GI_ULTRA_RANGE` into a validated `(min, max)` pair.
pub(super) fn parse_range(raw: &str) -> Option<(f32, f32)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "" | "medium" | "default" => Some(DEFAULT_RANGE),
        "wide" => Some((0.90, 1.0)),
        "max" => Some((0.95, 1.0)),
        other => {
            let (a, b) = other.split_once(',')?;
            let min: f32 = a.trim().parse().ok()?;
            let max: f32 = b.trim().parse().ok()?;
            if min.is_finite()
                && max.is_finite()
                && min >= 0.0
                && max <= 1.0
                && (max - min) >= MIN_SPAN - 1e-6
            {
                Some((min, max))
            } else {
                None
            }
        }
    }
}

/// Configured `(min, max)` range from `LARP_GI_ULTRA_RANGE`, falling back to Medium (`0.75..1.0`).
pub(super) fn configured_range() -> (f32, f32) {
    match std::env::var("LARP_GI_ULTRA_RANGE") {
        Ok(raw) => match parse_range(&raw) {
            Some(pair) => pair,
            None => {
                tracing::warn!(
                    value = raw,
                    "reflections: invalid LARP_GI_ULTRA_RANGE (expected medium|wide|max|min,max with span >= 0.05), using 0.75..1.0"
                );
                DEFAULT_RANGE
            }
        },
        Err(_) => DEFAULT_RANGE,
    }
}

/// Validate all twelve entries before changing the prepared copy, then write
/// `[min, max, min, min]` into Ultra's three reflection ranges without touching
/// Ultra's resolution or ray count.
pub(super) fn repair_with(table: &mut [u8], min: f32, max: f32) -> bool {
    if table.len() != SIZE || !min.is_finite() || !max.is_finite() || min < 0.0 || max > 1.0 || (max - min) < MIN_SPAN - 1e-6 {
        return false;
    }
    for (row, expected) in SHIPPED.iter().enumerate() {
        for range in RANGES {
            for (word, value) in expected.iter().enumerate() {
                let at = row * ROW + range + word * 4;
                if table[at..at + 4] != value.to_le_bytes() {
                    return false;
                }
            }
        }
    }
    let replacement = [min, max, min, min];
    for range in RANGES {
        let base = 3 * ROW + range;
        for (word, value) in replacement.iter().enumerate() {
            table[base + word * 4..base + word * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    true
}

/// Validate all twelve entries and repair Ultra using [`configured_range`].
pub(super) fn repair(table: &mut [u8]) -> Option<(f32, f32)> {
    let (min, max) = configured_range();
    repair_with(table, min, max).then_some((min, max))
}

/// Validate the exact 7-byte `cmp r15d, esi; cmovae r15d, esi` min-latch in Screen Probes
/// GI reset (`0x141EE805E`) and replace `cmovae` with `mov r15d, esi; nop` so live
/// `Ultra -> High` rollbacks reset `[0x146B4DC88]` cleanly back to `32`.
pub(super) fn repair_probe_latch(code: &mut [u8]) -> bool {
    if code != PROBE_LATCH_OLD {
        return false;
    }
    code.copy_from_slice(&PROBE_LATCH_NEW);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> [u8; SIZE] {
        let mut table = [0xa5; SIZE];
        for (row, values) in SHIPPED.iter().enumerate() {
            for range in RANGES {
                for (word, value) in values.iter().enumerate() {
                    let at = row * ROW + range + word * 4;
                    table[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        table
    }

    #[test]
    fn only_the_three_empty_ultra_ranges_change() {
        let mut table = fixture();
        let old = table;
        assert!(repair_with(&mut table, DEFAULT_RANGE.0, DEFAULT_RANGE.1));
        for offset in 0..SIZE {
            let expected = if (0x380..0x3b0).contains(&offset) {
                old[offset - 2 * ROW]
            } else {
                old[offset]
            };
            assert_eq!(table[offset], expected);
        }
        for range in RANGES {
            let at = 3 * ROW + range;
            let read = |i: usize| f32::from_le_bytes(table[i..i + 4].try_into().unwrap());
            assert_eq!((read(at + 4) - read(at)).recip(), 4.0);
        }
        let repaired = table;
        assert!(!repair_with(&mut table, DEFAULT_RANGE.0, DEFAULT_RANGE.1));
        assert_eq!(table, repaired);
    }

    #[test]
    fn wide_and_max_presets_write_finite_ultra_ranges() {
        assert_eq!(parse_range(""), Some((0.75, 1.0)));
        assert_eq!(parse_range("medium"), Some((0.75, 1.0)));
        assert_eq!(parse_range("wide"), Some((0.90, 1.0)));
        assert_eq!(parse_range("MAX"), Some((0.95, 1.0)));
        assert_eq!(parse_range("0.85, 1.0"), Some((0.85, 1.0)));
        assert_eq!(parse_range("1.0,1.0"), None);
        assert_eq!(parse_range("0.98,1.0"), None);
        assert_eq!(parse_range("-0.1,1.0"), None);
        assert_eq!(parse_range("0.5,1.2"), None);
        assert_eq!(parse_range("bogus"), None);

        let mut table = fixture();
        assert!(repair_with(&mut table, 0.90, 1.0));
        for range in RANGES {
            let at = 3 * ROW + range;
            let read = |i: usize| f32::from_le_bytes(table[i..i + 4].try_into().unwrap());
            assert_eq!([read(at), read(at + 4), read(at + 8), read(at + 12)], [0.90, 1.0, 0.90, 0.90]);
            let recip = (read(at + 4) - read(at)).recip();
            assert!(recip.is_finite() && (recip - 10.0).abs() < 1e-4);
        }
    }

    #[test]
    fn unexpected_or_truncated_tables_remain_intact() {
        let mut table = fixture();
        assert!(!repair_with(&mut table[..SIZE - 1], DEFAULT_RANGE.0, DEFAULT_RANGE.1));
        assert_eq!(table, fixture());
        for row in 0..4 {
            for range in RANGES {
                let mut table = fixture();
                table[row * ROW + range + 15] ^= 0x80;
                let before = table;
                assert!(!repair_with(&mut table, DEFAULT_RANGE.0, DEFAULT_RANGE.1));
                assert_eq!(table, before);
            }
        }
    }

    #[test]
    fn probe_latch_patch_validates_and_rewrites_cmovae() {
        let mut bytes = PROBE_LATCH_OLD;
        assert!(repair_probe_latch(&mut bytes));
        assert_eq!(bytes, PROBE_LATCH_NEW);
        // Second call must reject already-patched bytes.
        assert!(!repair_probe_latch(&mut bytes));
        assert_eq!(bytes, PROBE_LATCH_NEW);

        let mut wrong = PROBE_LATCH_OLD;
        wrong[6] ^= 1;
        let saved = wrong;
        assert!(!repair_probe_latch(&mut wrong));
        assert_eq!(wrong, saved);
    }
}
