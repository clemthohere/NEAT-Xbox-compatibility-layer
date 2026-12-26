//! What a micromap says of each triangle of a leaf: where a ray meets nothing. The part without the card ([`super::micromaps`]).
//!
//! The card looks at a texture once and says for each of [`CELLS`] by [`CELLS`] cells whether every sample taken in it is a hole
//! ([`Mask`], `shaders/micromaps.hlsl`). A triangle is cut into small ones, four for one at each level, in the order the API has them in
//! ([`corners_of`]). A small one all of whose cells are holes is *nothing*, every other one stays *unknown*: there the program that traces
//! asks the texture itself, as it always did. So a micromap never changes an answer, it only saves the question.
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Cells of a texture, each way.
pub(super) const CELLS: u32 = 1024;
/// The words of a mask, and one behind them: how large the texture is (0: there was none).
pub(super) const MASK_WORDS: usize = (CELLS * CELLS / 32) as usize;
/// Levels a triangle is cut to at the most, and about how many cells long the edge of a small one should be.
const LEVELS: u32 = 7;
const EDGE: f64 = 4.0;
/// Cells a small triangle is looked at beyond its edges: what a program's own numbers may be off, and more.
const MARGIN: f64 = 0.125;
/// Places of a corner are rounded to so many parts of a cell (less than the margin): triangles that show the same piece of a texture are one.
const PARTS: f64 = 32.0;
/// A micromap with a smaller share of nothing in it is not worth its place.
const WORTH: f64 = 1.0 / 32.0;
/// The most bytes of the micromaps of one structure. (They are cut less finely then.)
const MOST: usize = 4 << 20;
/// Cells of a block, each way, whose holes are counted together ([`Mask`]).
const BLOCK: u32 = 4;
const BLOCKS: usize = (CELLS / BLOCK) as usize;

/// What the API has for a triangle that is all one, and its states of a small one.
pub(super) const ALL_NOTHING: u32 = -1i32 as u32;
pub(super) const ALL_UNKNOWN: u32 = -4i32 as u32;
const NOTHING: u8 = 0;
const UNKNOWN: u8 = 3;
/// The format with two bits a small triangle.
pub(super) const FOUR_STATES: u32 = 2;

/// Bytes of a material's record, and the words of it that say where a leaf has holes.
pub(super) const RECORD: u64 = 116;
/// Which bits of which words count. (`instances` of `shaders/rays.hlsl` has the same list.)
const COUNTS: [(usize, u32); 10] =
    [(0, KINDS), (1, 0x60), (3, SLOT), (4, SLOT), (13, SLOT), (17, !0), (18, !0), (19, !0), (20, !0), (21, !0)];
const SLOT: u32 = 0x7ff_ffff;
const KINDS: u32 = 7 | TWO_SIDED | OTHERS;
const TWO_SIDED: u32 = 0x100;
/// Kinds with a test of their own, or with none.
const OTHERS: u32 = 0x200 | 0x800 | 0x1000 | 0x3c000;
/// The least alpha that is a hit for some of the programs, whatever the record says.
const LEAST: f32 = 0.1;

/// A record, as the engine has written it.
pub(super) type Record = [u32; RECORD as usize / 4];

/// What of a record the holes of its triangles depend on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Material {
    /// Alpha below it is a hole for every program.
    pub(super) least: f32,
    /// Slots of the texture, of the numbers of the corners and of their places in the texture.
    pub(super) texture: u32,
    pub(super) numbers: u32,
    pub(super) corners: u32,
    /// The first corner and the last change places.
    pub(super) turned: bool,
    /// Factors and what is added, for the places in the texture.
    pub(super) fit: [f32; 4],
}

/// The material of a record, if its triangles have holes a micromap can say.
pub(super) fn material(r: &Record) -> Option<Material> {
    let float = |word: usize| f32::from_bits(r[word]);
    let fit = [float(17), float(18), float(19), float(20)];
    let least = float(21);
    // (Another texture at a place in the world decides; other tests, water, panes; no test at all.)
    if r[1] & 0x20 != 0 || r[0] & OTHERS != 0 || !(least > 0.0) || fit.iter().any(|f| !f.is_finite()) {
        return None;
    }
    // (The programs do not agree on whether the places of anything but leaves are moved: so only where that makes no difference.)
    let leaf = r[0] & 7 == 3;
    let fence = matches!(r[0] & 7, 0 | 2) && r[0] & TWO_SIDED != 0 && fit == [1.0, 1.0, 0.0, 0.0];
    let (texture, numbers, corners) = (r[13] & SLOT, r[3] & SLOT, r[4] & SLOT);
    ((leaf || fence) && texture != 0 && numbers != 0 && corners != 0)
        .then_some(Material { least: least.min(LEAST), texture, numbers, corners, turned: r[1] & 0x40 != 0, fit })
}

/// A record that does not say yet what its material is: it has no texture, or no triangles.
pub(super) fn unsaid(r: &Record) -> bool {
    r[13] & SLOT == 0 || r[3] & SLOT == 0
}

/// A number for all of a structure's records that a micromap was made by: for each geometry in `which` its record in turn.
pub(super) fn sum(records: &[Record], which: u32) -> u32 {
    let mut sum = 0x9e37_79b9u32;
    for r in records.iter().enumerate().filter(|(i, _)| which >> i & 1 != 0).map(|(_, r)| r) {
        for (word, bits) in COUNTS {
            sum = (sum ^ (r[word] & bits).wrapping_mul(0xcc9e_2d51)).rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
        }
    }
    sum
}

/// Where a texture has nothing.
pub(super) struct Mask {
    /// A bit for each cell, 32 a word, row by row.
    cells: Box<[u32]>,
    /// How many holes there are above and left of each block, a row and a column more than there are blocks.
    before: Box<[u32]>,
    /// A number for what is in it.
    pub(super) sum: u64,
}

/// What is in some cells.
#[derive(Clone, Copy, PartialEq, Debug)]
enum In {
    Holes,
    Leaf,
    Both,
}

impl Mask {
    /// From the card's words. `None`: there was no texture.
    pub(super) fn new(words: &[u32]) -> Option<Mask> {
        if words.len() <= MASK_WORDS || words[MASK_WORDS] == 0 {
            return None;
        }
        let cells: Box<[u32]> = words[..MASK_WORDS].into();
        let mut before = vec![0u32; (BLOCKS + 1) * (BLOCKS + 1)];
        for y in 0..BLOCKS {
            let mut row = 0;
            for x in 0..BLOCKS {
                let (word, shift) = (x * BLOCK as usize / 32, x as u32 * BLOCK % 32);
                let line = |l: u32| cells[(y as u32 * BLOCK + l) as usize * (CELLS / 32) as usize + word] >> shift & ((1 << BLOCK) - 1);
                row += (0..BLOCK).map(|l| line(l).count_ones()).sum::<u32>();
                before[(y + 1) * (BLOCKS + 1) + x + 1] = before[y * (BLOCKS + 1) + x + 1] + row;
            }
        }
        let mut sum = std::hash::DefaultHasher::new();
        cells.hash(&mut sum);
        Some(Mask { cells, before: before.into(), sum: sum.finish() })
    }

    /// The holes in all blocks before one, counted on through the repeated texture.
    fn holes_before(&self, x: i64, y: i64) -> i64 {
        let n = BLOCKS as i64;
        let at = |x: i64, y: i64| i64::from(self.before[(y * (n + 1) + x) as usize]);
        let (over, down, x, y) = (x.div_euclid(n), y.div_euclid(n), x.rem_euclid(n), y.rem_euclid(n));
        let mut all = at(x, y);
        if over != 0 || down != 0 {
            all += over * at(n, y) + down * at(x, n) + over * down * at(n, n);
        }
        all
    }

    /// What is in and just around a triangle, as far as the blocks it may touch say it.
    fn in_blocks(&self, t: &[[f64; 2]; 3]) -> In {
        let of = |axis: usize| {
            let [a, b, c] = [t[0][axis], t[1][axis], t[2][axis]];
            let block = |v: f64| (v.floor() as i64).div_euclid(BLOCK.into());
            (block(a.min(b).min(c) - MARGIN), block(a.max(b).max(c) + MARGIN) + 1)
        };
        let ((left, right), (top, bottom)) = (of(0), of(1));
        let holes = self.holes_before(right, bottom) - self.holes_before(left, bottom) - self.holes_before(right, top) + self.holes_before(left, top);
        match holes {
            0 => In::Leaf,
            all if all == (right - left) * (bottom - top) * i64::from(BLOCK * BLOCK) => In::Holes,
            _ => In::Both,
        }
    }

    /// Every cell of a row from `from` to `to` is a hole. (The texture goes on beyond its edges.)
    fn holes(&self, row: i64, from: i64, to: i64) -> bool {
        let row = row.rem_euclid(CELLS.into()) as usize * (CELLS / 32) as usize;
        let row = &self.cells[row..row + (CELLS / 32) as usize];
        if to - from >= i64::from(CELLS) - 1 {
            return row.iter().all(|w| *w == !0);
        }
        let first = from.rem_euclid(CELLS.into()) as u32;
        let last = first + (to - from) as u32;
        let part = |first: u32, last: u32| {
            (first / 32..=last / 32).all(|w| {
                let low = if w == first / 32 { !0u32 << (first % 32) } else { !0 };
                let high = if w == last / 32 { !0u32 >> (31 - last % 32) } else { !0 };
                row[w as usize] & (low & high) == low & high
            })
        };
        if last < CELLS { part(first, last) } else { part(first, CELLS - 1) && part(0, last - CELLS) }
    }

    /// Something is in the cell of a place.
    fn leaf_at(&self, at: [f64; 2]) -> bool {
        let [x, y] = at.map(|v| (v.floor() as i64).rem_euclid(CELLS.into()) as u32);
        self.cells[(y * (CELLS / 32) + x / 32) as usize] >> (x % 32) & 1 == 0
    }

    /// [`Self::nothing_in`] of a small one, most of which are quickly told: something is at a corner or in the middle, or nothing is anywhere near.
    fn nothing_in_small(&self, t: &[[f64; 2]; 3]) -> bool {
        let [a, b, c] = *t;
        if [a, b, c, [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0]].into_iter().any(|at| self.leaf_at(at)) {
            return false;
        }
        let of = |axis: usize| {
            let [a, b, c] = [a[axis], b[axis], c[axis]];
            ((a.min(b).min(c) - MARGIN).floor() as i64, (a.max(b).max(c) + MARGIN).floor() as i64)
        };
        let ((left, right), (top, bottom)) = (of(0), of(1));
        (top..=bottom).all(|row| self.holes(row, left, right)) || self.nothing_in(t)
    }

    /// Nothing but holes lie in and just around a triangle.
    fn nothing_in(&self, t: &[[f64; 2]; 3]) -> bool {
        let of = |axis: usize, f: fn(f64, f64) -> f64| t.iter().map(|c| c[axis]).reduce(f).expect("three");
        let (top, bottom) = ((of(1, f64::min) - MARGIN).floor() as i64, (of(1, f64::max) + MARGIN).floor() as i64);
        // (The row in the middle first: where there is something, it is most likely there.)
        let middle = (top + bottom) / 2;
        std::iter::once(middle).chain(top..=bottom).all(|row| {
            let (above, below) = (row as f64 - MARGIN, row as f64 + 1.0 + MARGIN);
            let (mut left, mut right) = (f64::MAX, f64::MIN);
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let (a, b) = if a[1] <= b[1] { (a, b) } else { (b, a) };
                if a[1] > below || b[1] < above {
                    continue;
                }
                let at = |y: f64| if b[1] > a[1] { a[0] + (b[0] - a[0]) * ((y - a[1]) / (b[1] - a[1])).clamp(0.0, 1.0) } else { a[0] };
                let ends = if b[1] > a[1] { [at(above.max(a[1])), at(below.min(b[1]))] } else { [a[0], b[0]] };
                (left, right) = (left.min(ends[0]).min(ends[1]), right.max(ends[0]).max(ends[1]));
            }
            // (A row only the margin reaches has no part of the triangle: its nearest corner stands for it.)
            if left > right {
                (left, right) = (of(0, f64::min), of(0, f64::max));
            }
            self.holes(row, (left - MARGIN).floor() as i64, (right + MARGIN).floor() as i64)
        })
    }
}

/// The corners of small triangle `n` of 4 to the power of `level`, as shares of the second and the third corner of the whole one, counted in
/// steps of 1 to 2 to the power of `level`.
///
/// The API's order is a curve that goes through all of them, each touching the one before. At every level a triangle's four parts are: the one
/// at its first corner, the one in the middle, the one at its second and the one at its third, and each part is walked in its own direction.
/// ([`states_of`] goes the same way.)
#[cfg(test)]
pub(super) fn corners_of(n: u32, level: u32) -> [[u32; 2]; 3] {
    // The corners in the order the curve goes by them: it begins at the first and ends at the last.
    let one = 1u32 << level;
    let mut c = [[0, 0], [one, 0], [0, one]];
    for l in (0..level).rev() {
        let half = |a: [u32; 2], b: [u32; 2]| [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2];
        let [a, b, d] = c;
        let (ab, bd, da) = (half(a, b), half(b, d), half(d, a));
        c = match n >> (2 * l) & 3 {
            0 => [a, ab, da],
            1 => [da, bd, ab],
            2 => [ab, b, bd],
            _ => [bd, da, d],
        };
    }
    c
}

/// The triangles of one geometry, as places in the texture of their three corners, and its texture's mask. (`None`: nothing is known of it.)
pub(super) type Leaves<'a> = (&'a [[f32; 6]], Option<&'a Mask>);

/// What the builder of micromaps takes.
#[derive(Default, Debug)]
pub(super) struct Baked {
    /// The states, two bits a small triangle, one micromap behind the other; where each begins and what it is; how many of each kind there are.
    pub(super) states: Vec<u8>,
    pub(super) each: Vec<[u32; 2]>,
    pub(super) kinds: Vec<[u32; 3]>,
    /// For each triangle of each geometry its micromap, or what all of it is.
    pub(super) of_triangle: Vec<Vec<u32>>,
    /// The share of nothing in all triangles, by their place in the texture.
    pub(super) nothing: f64,
}

/// One micromap: its level and states.
type Micromap = (u32, Vec<u8>);

enum Triangle {
    Nothing,
    Unknown,
    Some(Micromap, f64),
}

/// The bytes of the states of a micromap.
fn bytes_of(level: u32) -> usize {
    (1usize << (2 * level)).div_ceil(4)
}

/// A triangle's corners in cells, the first one inside the texture, rounded.
fn cells(t: &[f32; 6]) -> Option<[i32; 6]> {
    let far = |v: &f32| !v.is_finite() || v.abs() > 4096.0;
    if t.iter().any(far) {
        return None;
    }
    let from = [f64::from(t[0]).floor(), f64::from(t[1]).floor()];
    Some(std::array::from_fn(|i| ((f64::from(t[i]) - from[i % 2]) * f64::from(CELLS) * PARTS).round() as i32))
}

/// How often a triangle with these corners is cut at the most.
fn level_of(t: &[i32; 6]) -> u32 {
    let of = |a: usize, b: usize| f64::from(t[a] - t[b]) / PARTS;
    let area = (of(2, 0) * of(5, 1) - of(3, 1) * of(4, 0)).abs() / 2.0;
    (((area / (EDGE * EDGE / 2.0)).max(1.0).log2() / 2.0).ceil() as u32).min(LEVELS)
}

/// The states of the small triangles of `t`, which is cut `level` times from here on, in their order ([`corners_of`]).
fn states_of(t: &[[f64; 2]; 3], level: u32, mask: &Mask, to: &mut Vec<u8>) {
    let state = match mask.in_blocks(t) {
        In::Holes => NOTHING,
        In::Leaf => UNKNOWN,
        In::Both if level == 0 => {
            if mask.nothing_in_small(t) { NOTHING } else { UNKNOWN }
        }
        In::Both => {
            let half = |a: [f64; 2], b: [f64; 2]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            let [a, b, c] = *t;
            let (ab, bc, ca) = (half(a, b), half(b, c), half(c, a));
            [[a, ab, ca], [ca, bc, ab], [ab, b, bc], [bc, ca, c]].iter().for_each(|part| states_of(part, level - 1, mask, to));
            return;
        }
    };
    to.resize(to.len() + (1 << (2 * level)), state);
}

fn look(t: &[i32; 6], mask: &Mask, levels: u32) -> Triangle {
    let corner = |i: usize| [f64::from(t[2 * i]) / PARTS, f64::from(t[2 * i + 1]) / PARTS];
    let t3 = [corner(0), corner(1), corner(2)];
    if mask.nothing_in(&t3) {
        return Triangle::Nothing;
    }
    let mut level = level_of(t).min(levels);
    if level == 0 {
        return Triangle::Unknown;
    }
    let mut states = Vec::with_capacity(1 << (2 * level));
    states_of(&t3, level, mask, &mut states);
    let share = states.iter().filter(|s| **s == NOTHING).count() as f64 / states.len() as f64;
    if share < WORTH {
        return Triangle::Unknown;
    }
    // (Four that are the same are one of the level above.)
    while level > 1 && states.chunks_exact(4).all(|four| four.iter().all(|s| *s == four[0])) {
        states = states.iter().step_by(4).copied().collect();
        level -= 1;
    }
    let packed = states.chunks(4).map(|four| four.iter().enumerate().fold(0, |all, (i, s)| all | s << (2 * i))).collect();
    Triangle::Some((level, packed), share)
}

/// The micromaps of a structure's geometries. `None`: it has no holes worth one.
pub(super) fn bake(geometries: &[Leaves]) -> Option<Baked> {
    // (Many large triangles, each with its own piece of a texture, would take minutes as fine as one of them can be: what they would come to is known
    // before any is looked at, at the most.)
    let mut each = [0usize; LEVELS as usize + 1];
    for (triangles, _) in geometries.iter().filter(|(_, mask)| mask.is_some()) {
        let mut seen = HashSet::new();
        triangles.iter().filter_map(cells).filter(|t| seen.insert(*t)).for_each(|t| each[level_of(&t) as usize] += 1);
    }
    let bytes = |levels: u32| (0..=LEVELS).map(|l| each[l as usize] * bytes_of(l.min(levels))).sum::<usize>();
    let finest = (2..=LEVELS).rev().find(|&levels| bytes(levels) <= MOST).unwrap_or(2);
    bake_to(geometries, finest)
}

fn bake_to(geometries: &[Leaves], levels: u32) -> Option<Baked> {
    // (By the mask as well: each geometry has its own texture.)
    let mut seen: HashMap<(usize, [i32; 6]), (u32, f64)> = HashMap::new();
    let mut known: HashMap<Micromap, u32> = HashMap::new();
    let mut all: Vec<Micromap> = Vec::new();
    let (mut size, mut nothing) = (0.0, 0.0);
    let mut of_triangle: Vec<Vec<u32>> = Vec::with_capacity(geometries.len());
    for (triangles, mask) in geometries {
        let Some(mask) = mask else {
            of_triangle.push(vec![ALL_UNKNOWN; triangles.len()]);
            continue;
        };
        let its = triangles.iter().map(|t| {
            let Some(t) = cells(t) else { return ALL_UNKNOWN };
            let area = ((f64::from(t[2]) - f64::from(t[0])) * (f64::from(t[5]) - f64::from(t[1])) - (f64::from(t[3]) - f64::from(t[1])) * (f64::from(t[4]) - f64::from(t[0]))).abs();
            let (which, share) = *seen.entry(((&raw const **mask).addr(), t)).or_insert_with(|| match look(&t, mask, levels) {
                Triangle::Nothing => (ALL_NOTHING, 1.0),
                Triangle::Unknown => (ALL_UNKNOWN, 0.0),
                Triangle::Some(m, share) => {
                    let new = all.len() as u32;
                    let which = *known.entry(m).or_insert_with_key(|m| {
                        all.push(m.clone());
                        new
                    });
                    (which, share)
                }
            });
            size += area;
            nothing += area * share;
            which
        });
        of_triangle.push(its.collect());
    }
    let nothing = if size > 0.0 { nothing / size } else { 0.0 };
    if nothing < WORTH {
        return None;
    }
    // The large ones first: so each begins on a multiple of its own size.
    let mut order: Vec<u32> = (0..all.len() as u32).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(all[i as usize].0));
    let mut b = Baked { nothing, ..Default::default() };
    let mut place = vec![0; all.len()];
    for (to, &from) in order.iter().enumerate() {
        let (level, states) = &all[from as usize];
        debug_assert_eq!(states.len(), bytes_of(*level));
        place[from as usize] = to as u32;
        b.each.push([b.states.len() as u32, level | FOUR_STATES << 16]);
        b.states.extend(states);
        match b.kinds.last_mut() {
            Some(k) if k[1] == *level => k[0] += 1,
            _ => b.kinds.push([1, *level, FOUR_STATES]),
        }
    }
    for t in of_triangle.iter_mut().flatten().filter(|t| **t < ALL_UNKNOWN) {
        *t = place[*t as usize];
    }
    b.of_triangle = of_triangle;
    Some(b)
}

#[cfg(test)]
#[path = "micromaps_bake_tests.rs"]
mod tests;
