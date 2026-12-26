//! The arithmetic of dispatches in parts, on the processor and on the card. (A program that runs in parts: `recorder_tests.rs`.)
use super::*;
use crate::render::testgpu::{Gpu, committed};

/// What `taken` of the shader makes of three numbers of groups.
fn taken(asked: [u32; 3]) -> [u32; 3] {
    let mut g = asked.map(|n| n.min(MOST));
    if g[1] <= 1 && g[2] <= 1 && asked[0] <= PARTS * MOST {
        g[0] = asked[0];
    }
    if u64::from(g[0]) * u64::from(g[1]) * u64::from(g[2]) > 1 << 20 { [0; 3] } else { g }
}

fn records(asked: [u32; 3]) -> [[u32; 3]; PARTS as usize] {
    let [x, y, z] = taken(asked);
    [0, 1, 2, 3].map(|n| [part(x, n), y, z])
}

/// Groups of the light that comes back, at most: eight in each tile of 16 x 16 pixels.
fn gather(width: u32, height: u32) -> u32 {
    width.div_ceil(16) * height.div_ceil(16) * 8
}

#[test]
fn the_parts_of_a_dispatch_are_all_of_it_and_no_more() {
    assert_eq!((MOST, RECORD), (65_535, 12));
    assert!(OVER.is_sorted() && can_be_over(0x940c_2635_dc13_12f4) && can_be_over(0x2dc3_64df_5d32_78b8) && !can_be_over(0x117143a278e9a631));
    for x in [0, 1, 7, MOST - 1, MOST, MOST + 1, 2 * MOST, 2 * MOST + 7, 129_600, 230_400, 4 * MOST] {
        let of_card = [0, 1, 2, 3].map(|n| part(x, n));
        assert_eq!(of_card.iter().sum::<u32>(), x);
        assert!(of_card.is_sorted_by(|a, b| a >= b) && of_card[0] <= MOST);
        let known: Vec<_> = parts_of(x).collect();
        assert!(known.iter().enumerate().all(|(n, &(first, count))| first == n as u32 * MOST && count == of_card[n] && count != 0), "{known:?}");
        assert_eq!(known.iter().map(|p| p.1).sum::<u32>(), x);
    }
    // (Of more than four parts only the processor knows, and it does not come past the end of the numbers.)
    assert_eq!(parts_of(5 * MOST + 1).last(), Some((5 * MOST, 1)));
    assert_eq!(parts_of(u32::MAX).last(), Some((65_536 * MOST, MOST)));
    assert_eq!(part(u32::MAX, u32::MAX), 0);
}

#[test]
fn the_light_that_comes_back_fits_at_every_size_of_a_picture() {
    // 4K with DLSS at a half, at two thirds, and whole; 1920 x 1088 fits in one part, no more do.
    for (width, height, parts) in [(1920, 1088, 1), (2560, 1440, 2), (2560, 1472, 2), (3440, 1440, 3), (2960, 2144, 4), (5120, 1440, 4), (3840, 2160, 4), (3840, 2176, 4)] {
        let groups = gather(width, height);
        let of = records([groups, 1, 1]);
        assert_eq!(of.iter().filter(|r| r[0] != 0).count(), parts, "{width} x {height}");
        assert_eq!(of.iter().map(|r| r[0]).sum::<u32>(), groups, "{width} x {height}");
    }
    assert_eq!(gather(2560, 1440), 115_200);
    assert_eq!(records([115_200, 1, 1]), [[MOST, 1, 1], [49_665, 1, 1], [0, 1, 1], [0, 1, 1]]);
}

#[test]
fn the_card_makes_the_same_parts() {
    let Some(gpu) = Gpu::get() else { return };
    let p = Parts::new(&gpu.device).expect("the program");
    let asked: [[u32; 3]; 11] = [
        [0, 1, 1],
        [5, 1, 1],
        [MOST, 1, 1],
        [115_200, 1, 1],
        [2 * MOST + 7, 1, 1],
        [4 * MOST, 1, 1],
        // One too many: what a card takes of it. In more than one direction: as it is, if that is no leftover in memory.
        [4 * MOST + 1, 1, 1],
        [300, 20, 1],
        [70_000, 0, 1],
        [u32::MAX; 3],
        [1024, 1024, 2],
    ];
    // (Not on 16 bytes, as the title's records are not.)
    let from = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 1024, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let bytes: Vec<u8> = asked.iter().flatten().flat_map(|n| n.to_le_bytes()).collect();
    gpu.write_buffer(&from, 20, &bytes);
    let mut places = Vec::new();
    gpu.run(|l| {
        // SAFETY: a list of the test's; buffers that outlive the run.
        unsafe {
            let list = List::new(l, None);
            let va = from.GetGPUVirtualAddress() + 20;
            places = (0..asked.len() as u64).map(|i| p.write(&list, va + RECORD * i).1).collect();
        }
    });
    for (asked, at) in asked.into_iter().zip(places) {
        let got: Vec<u32> = gpu.read_buffer(&p.buffer, at, RECORD * u64::from(PARTS)).chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(got, records(asked).concat(), "{asked:?}");
    }
    let said = gpu.complaints();
    assert!(said.is_empty(), "{}", said.join(" | "));
}
