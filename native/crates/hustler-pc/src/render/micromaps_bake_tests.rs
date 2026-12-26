use super::*;

/// A mask with holes where `hole` says so of a cell.
fn mask(hole: impl Fn(u32, u32) -> bool) -> Mask {
    let mut words = vec![0u32; MASK_WORDS + 1];
    (0..CELLS).for_each(|y| (0..CELLS).filter(|&x| hole(x, y)).for_each(|x| words[(y * CELLS / 32 + x / 32) as usize] |= 1 << (x % 32)));
    words[MASK_WORDS] = 1;
    Mask::new(&words).expect("a texture")
}

fn state(b: &Baked, micromap: u32, n: u32) -> u8 {
    b.states[(b.each[micromap as usize][0] + n / 4) as usize] >> (2 * (n % 4)) & 3
}

#[test]
fn small_triangles_are_in_the_order_of_the_api() {
    // The first level: at the first corner, in the middle, at the second corner, at the third.
    let middle = |n, level| corners_of(n, level).iter().fold([0, 0], |m, c| [m[0] + c[0], m[1] + c[1]]);
    assert_eq!([0, 1, 2, 3].map(|n| middle(n, 1)), [[1, 1], [2, 2], [4, 1], [1, 4]]);
    for level in 0..6u32 {
        let (one, all) = (1 << level, 1u32 << (2 * level));
        let mut seen = std::collections::HashSet::new();
        for n in 0..all {
            let c = corners_of(n, level);
            let area = |c: &[[u32; 2]; 3]| {
                let [a, b, d] = c.map(|c| c.map(i64::from));
                ((b[0] - a[0]) * (d[1] - a[1]) - (b[1] - a[1]) * (d[0] - a[0])).abs()
            };
            assert!(area(&c) == 1 && c.iter().all(|c| c[0] + c[1] <= one), "{n} of level {level}: {c:?}");
            let mut sorted = c;
            sorted.sort_unstable();
            assert!(seen.insert(sorted));
            // Each touches the one before.
            assert!(n == 0 || corners_of(n - 1, level).iter().any(|a| c.contains(a)));
            // Its four parts are the four of the next level that lie in it.
            let inside = |p: [u32; 2]| {
                let side = |a: [u32; 2], b: [u32; 2]| (2 * i64::from(b[0]) - 2 * i64::from(a[0])) * (i64::from(p[1]) - 2 * i64::from(a[1])) - (2 * i64::from(b[1]) - 2 * i64::from(a[1])) * (i64::from(p[0]) - 2 * i64::from(a[0]));
                let s = [side(c[0], c[1]), side(c[1], c[2]), side(c[2], c[0])];
                s.iter().all(|s| *s >= 0) || s.iter().all(|s| *s <= 0)
            };
            assert!((4 * n..4 * n + 4).all(|m| corners_of(m, level + 1).into_iter().all(inside)));
        }
    }
}

#[test]
fn a_small_triangle_is_nothing_only_where_every_cell_is_a_hole() {
    // A disc of leaf in the texture, and a hole all around it.
    let disc = |x: f64, y: f64| (x - 500.0).hypot(y - 480.0) < 300.0;
    let m = mask(|x, y| ![(0, 0), (1, 0), (0, 1), (1, 1)].iter().any(|(a, b)| disc(f64::from(x + a), f64::from(y + b))));
    let quad = [[0.0, 0.0, 1.0, 0.0, 0.0, 1.0f32], [1.0, 1.0, 0.0, 1.0, 1.0, 0.0], [5.0, 3.0, 6.0, 3.0, 5.0, 4.0], [0.0, 0.0, 0.1, 0.0, 0.0, 0.1], [0.45, 0.45, 0.55, 0.45, 0.45, 0.55]];
    let b = bake(&[(&quad, Some(&m))]).expect("holes");
    let of = &b.of_triangle[0];
    // (The third shows the same piece of the texture as the first, some times further on.)
    assert!(of[0] == of[2] && of[0] != of[1] && of[..3].iter().all(|t| (*t as usize) < b.each.len()));
    assert_eq!(of[3..], [ALL_NOTHING, ALL_UNKNOWN]);
    assert!((b.nothing - (1.0 - 0.27)).abs() < 0.06, "{}", b.nothing);
    for (t, &micromap) in quad.iter().zip(of).take(2) {
        let level = b.each[micromap as usize][1] & 0xffff;
        assert_eq!(level, LEVELS);
        let (mut nothing, one) = (0, f64::from(1u32 << level));
        for n in 0..1u32 << (2 * level) {
            if state(&b, micromap, n) == UNKNOWN {
                continue;
            }
            nothing += 1;
            assert_eq!(state(&b, micromap, n), NOTHING);
            let c = corners_of(n, level).map(|c| c.map(|v| f64::from(v) / one));
            for (u, v, w) in (0..=8).flat_map(|i| (0..=8 - i).map(move |j| (i, j, 8 - i - j))) {
                let [u, v] = [0, 1].map(|i| (c[0][i] * f64::from(u) + c[1][i] * f64::from(v) + c[2][i] * f64::from(w)) / 8.0);
                let at = |i: usize| 1024.0 * (f64::from(t[i]) + u * f64::from(t[2 + i] - t[i]) + v * f64::from(t[4 + i] - t[i]));
                assert!(!disc(at(0), at(1)), "{n}: {u} {v}");
            }
        }
        // Most of what is a hole is found: only small triangles at the edge of the disc are not.
        assert!(nothing > (1 << (2 * level)) * 68 / 100, "{nothing}");
    }
    assert_eq!(b.each.iter().map(|e| e[0] as usize + bytes_of(e[1] & 0xffff)).max(), Some(b.states.len()));
    assert!(b.each.iter().all(|e| (e[0] as usize).is_multiple_of(bytes_of(e[1] & 0xffff))));
    assert_eq!(b.kinds.iter().map(|k| k[0]).sum::<u32>() as usize, b.each.len());
}

/// What is told by the blocks and by the first look is what a look at every cell says.
#[test]
fn a_quick_look_says_the_same() {
    let leaves = mask(|x, y| {
        let (cx, cy) = (x / 90, y / 60);
        let (dx, dy) = (f64::from(x % 90) - 45.0 + f64::from((cx + cy) % 11), f64::from(y % 60) - 30.0);
        (dx / 38.0).powi(2) + (dy / 14.0).powi(2) > 1.0
    });
    let mut random = 12345u64;
    let mut next = |to: f64| {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((random >> 40) as f64 / f64::from(1 << 24) * to * PARTS).round() / PARTS
    };
    let (mut nothing, mut unknown) = (0, 0);
    for size in [30.0, 200.0, 900.0, 2500.0].into_iter().cycle().take(60) {
        let t: [[f64; 2]; 3] = std::array::from_fn(|_| [next(size) - 100.0, next(size) + 900.0]);
        let level = 4;
        let mut states = Vec::new();
        states_of(&t, level, &leaves, &mut states);
        assert_eq!(states.len(), 256);
        for (n, state) in states.into_iter().enumerate() {
            let small = corners_of(n as u32, level).map(|c| {
                let [u, v] = c.map(|c| f64::from(c) / 16.0);
                [0, 1].map(|i| t[0][i] + u * (t[1][i] - t[0][i]) + v * (t[2][i] - t[0][i]))
            });
            let want = if leaves.nothing_in(&small) { NOTHING } else { UNKNOWN };
            assert_eq!(state, want, "{n} of {t:?}");
            if want == NOTHING { nothing += 1 } else { unknown += 1 }
        }
    }
    assert!(nothing > 1000 && unknown > 1000, "{nothing} {unknown}");
}

/// A tree of many large triangles, each with its own piece of the picture, is cut less finely, and at once.
#[test]
fn a_large_tree_is_known_to_be_large() {
    let m = mask(|x, _| x % 64 < 32);
    let tree: Vec<[f32; 6]> = (0..20_000).map(|i| i as f32 / 40_000.0).map(|x| [x, 0.0, x + 0.4, 0.0, x, 0.4]).collect();
    let b = bake(&[(&tree, Some(&m))]).expect("holes");
    assert!(b.states.len() <= MOST && b.each.iter().all(|e| e[1] & 0xffff == 4), "{} {:?}", b.states.len(), b.kinds);
}

#[test]
fn what_is_not_known_stays_unknown() {
    let (holes, leaf) = (mask(|_, _| true), mask(|_, _| false));
    let t = [[0.0, 0.0, 0.5, 0.0, 0.0, 0.5f32]];
    let odd = [[f32::NAN, 0.0, 0.5, 0.0, 0.0, 0.5], [1e9, 0.0, 0.5, 0.0, 0.0, 0.5]];
    assert!(bake(&[(&t, Some(&leaf))]).is_none() && bake(&[(&t, None)]).is_none() && bake(&[(&odd, Some(&holes))]).is_none());
    let b = bake(&[(&t, None), (&t, Some(&holes)), (&odd, Some(&holes)), (&t, Some(&leaf))]).expect("holes");
    assert_eq!(b.of_triangle, [vec![ALL_UNKNOWN], vec![ALL_NOTHING], vec![ALL_UNKNOWN; 2], vec![ALL_UNKNOWN]]);
    assert!(b.states.is_empty() && b.kinds.is_empty());
    // A strip past the texture's edge goes on at its beginning.
    let m = mask(|x, _| !(8..1000).contains(&x));
    assert!(m.holes(-1, 1001, 1030) && m.holes(1024, -20, 7) && !m.holes(0, 999, 1001) && !m.holes(0, 1020, 1033) && !m.holes(3, 0, 2000));
    assert!(Mask::new(&vec![0; MASK_WORDS + 1]).is_none());
}

#[test]
fn a_record_says_which_triangles_have_holes() {
    let mut leaf: Record = [0; 29];
    (leaf[0], leaf[1], leaf[3], leaf[4], leaf[13]) = (3, 0x40, 11 | 1 << 27, 12, 13);
    [2.0f32, 1.0, 0.5, 0.0, 0.33].iter().enumerate().for_each(|(i, f)| leaf[17 + i] = f.to_bits());
    assert_eq!(material(&leaf), Some(Material { least: 0.1, texture: 13, numbers: 11, corners: 12, turned: true, fit: [2.0, 1.0, 0.5, 0.0] }));
    let with = |word: usize, value: u32| {
        let mut r = leaf;
        r[word] = value;
        r
    };
    // Another test, none, or no texture.
    let others = [with(0, 3 | 0x200), with(0, 3 | 0x4_0000 >> 4), with(0, 3 | 0x1000), with(1, 0x20), with(13, 0), with(21, 0), with(21, f32::NAN.to_bits()), with(0, 2 | 0x100), with(0, 1)];
    assert!(others.iter().all(|r| material(r).is_none()));
    let mut fence = with(0, 0x100);
    [1.0f32, 1.0, 0.0, 0.0, 0.05].iter().enumerate().for_each(|(i, f)| fence[17 + i] = f.to_bits());
    assert_eq!(material(&fence).map(|m| m.least), Some(0.05));
    fence[0] = 0;
    assert_eq!(material(&fence), None);
    // What does not matter changes nothing, and everything that does changes the number. (As `instances` of `shaders/rays.hlsl` counts it.)
    let all = |r: Record| sum(&[leaf, r], 0b10);
    assert_eq!(all(leaf), all(with(2, 77)));
    assert_eq!(all(leaf), all(with(0, 3 | 0x10)));
    assert_eq!(sum(&[leaf, with(13, 5)], 0b01), all(leaf));
    for (word, value) in [(0, 2), (0, 0x103), (1, 0), (3, 1), (4, 1), (13, 1), (17, 1), (18, 1), (19, 1), (20, 1), (21, 1)] {
        assert_ne!(all(leaf), all(with(word, value)), "{word}");
    }
}
