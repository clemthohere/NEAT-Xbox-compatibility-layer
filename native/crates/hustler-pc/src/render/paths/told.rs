//! What the passes counted, now and then, for the log.
use std::sync::{Mutex, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D12::*;

use super::GONE;
use crate::render::rays::own_buffer;
use crate::render::sheet;

/// What `notes` of `shaders/paths/trace.hlsl` writes, and how often it is asked for.
const BYTES: u64 = 8192;
const EVERY: u64 = 600;

struct Notes {
    written: ID3D12Resource,
    va: u64,
    back: ID3D12Resource,
    /// The frame they were asked for in, until they are read.
    asked: Option<u64>,
    last: u64,
}

static NOTES: Mutex<Option<Notes>> = Mutex::new(None);

/// Where this frame's notes go; none: it is not their time.
pub(crate) fn due(device: &ID3D12Device, now: u64) -> Option<u64> {
    let mut notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    if notes.is_none() {
        let written = own_buffer(device, BYTES).ok()?;
        // SAFETY: a live buffer.
        let va = unsafe { written.GetGPUVirtualAddress() };
        // (The first come after a second: by then what the light remembers has filled.)
        *notes = Some(Notes { written, va, back: sheet::buffer(device, BYTES, D3D12_HEAP_TYPE_READBACK).ok()?, asked: None, last: now.saturating_sub(EVERY - 60) });
    }
    let n = notes.as_mut()?;
    (n.asked.is_none() && now >= n.last + EVERY).then(|| {
        (n.asked, n.last) = (Some(now), now);
        n.va
    })
}

/// They were written in this list: they are brought to where they can be read.
pub(crate) fn fetch(list: &ID3D12GraphicsCommandList7) {
    let notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(n) = notes.as_ref() else { return };
    let turn = |before: bool| {
        let one = [D3D12_GLOBAL_BARRIER {
            SyncBefore: if before { D3D12_BARRIER_SYNC_COMPUTE_SHADING } else { D3D12_BARRIER_SYNC_COPY },
            SyncAfter: if before { D3D12_BARRIER_SYNC_COPY } else { D3D12_BARRIER_SYNC_COMPUTE_SHADING },
            AccessBefore: if before { D3D12_BARRIER_ACCESS_UNORDERED_ACCESS } else { D3D12_BARRIER_ACCESS_COPY_SOURCE },
            AccessAfter: if before { D3D12_BARRIER_ACCESS_COPY_SOURCE } else { D3D12_BARRIER_ACCESS_UNORDERED_ACCESS },
        }];
        let group = [D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: one.as_ptr() } }];
        // SAFETY: an open list; the barrier lives for the call.
        unsafe { list.Barrier(&group) };
    };
    turn(true);
    // SAFETY: two buffers of this size that are never freed.
    unsafe { list.CopyBufferRegion(&n.back, 0, &n.written, 0, BYTES) };
    turn(false);
}

/// A frame ended: what has come by now is said.
pub(super) fn frame(now: u64) {
    let mut notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(n) = notes.as_mut().filter(|n| n.asked.is_some_and(|asked| now >= asked + GONE)) else { return };
    n.asked = None;
    let mut words = [0u32; BYTES as usize / 4];
    let mut place = std::ptr::null_mut();
    // SAFETY: a buffer for reading of this size, which the card is through with.
    unsafe {
        if n.back.Map(0, None, Some(&mut place)).is_err() {
            return;
        }
        std::ptr::copy_nonoverlapping(place.cast::<u32>(), words.as_mut_ptr(), words.len());
        n.back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
    }
    say(&words);
}

fn say(words: &[u32]) {
    let word = |at: usize| words[at / 4];
    let real = |at: usize| f32::from_bits(word(at));
    let three = |at: usize| [real(at), real(at + 4), real(at + 8)];
    /// OFF_LOOK of `shaders/paths/shared.hlsli`, 640 bytes behind OFF_PATH, which lies at 1024 here.
    const LOOK: usize = 1024 + 640;
    tracing::info!(
        tick = word(0),
        near = real(8),
        picture = ?[word(16), word(20)],
        still = word(24),
        exposure = real(28),
        level = real(124),
        records = ?[word(32), word(36), word(40), word(44)],
        sun = ?three(48),
        sun_on = word(60),
        sun_rgb = ?three(64),
        // (How wide its disc is, clear and behind clouds, and how much they let through at the camera.)
        sun_wide = ?[real(928).sqrt(), real(932).sqrt()],
        sun_through = real(380),
        lamps = word(76),
        // (Counted by "lampsCopy", OFF_LOOK: of the lamp's word at 24 the bits 0x20000 and 0x4000000.)
        lamps_for_people_alone = word(LOOK),
        lamps_not_for_people = word(LOOK + 9 * 4),
        lamp_tick = word(92),
        sky_tick = word(96),
        camera = ?three(80),
        rays = word(384),
        sky = word(388),
        looks = word(392),
        cells = ?[word(2176), word(2180)],
        "path tracing: a frame"
    );
    // The passes' own counters, from here on ([`shaders/paths/shared.hlsli`], OFF_PATH).
    const PATH: usize = 1024;
    let mean = |at: usize| word(PATH + at) as f32 / (word(PATH + 472).max(1) as f32 * 4096.0);
    let unknown: Vec<usize> = (0..512).filter(|n| word(PATH + 1088 + n / 32 * 4) >> (n % 32) & 1 != 0).collect();
    // Of a kilometre of air, red, green and blue ("airKnown").
    let air = |at: usize| [word(at) as u16, (word(at) >> 16) as u16, word(at + 4) as u16].map(half);
    let taken: u32 = (0..32).map(|i| word(PATH + 4 * i).count_ones()).sum();
    tracing::info!(
        whole = word(PATH + 392),
        lamps_theirs = word(PATH + 508),
        lamps_placed = word(PATH + 504),
        lamps_taken = taken,
        light_theirs = mean(464),
        light_ours = mean(468),
        mirrored_theirs = mean(476),
        mirrored_ours = mean(480),
        paint = word(PATH + 512),
        woven = word(PATH + 548),
        velvet = word(PATH + 552),
        see_through = word(PATH + 564),
        glass = ?[word(PATH + 600), word(PATH + 612)],
        water = ?[word(PATH + 460), word(PATH + 500)],
        air_near = ?air(2196),
        air_far = ?air(2208),
        materials_without_a_rule = ?unknown,
        "path tracing: what it found"
    );
    ground(words);
}

/// What mirrors find on the ground (`groundNote` of `shaders/paths/path.hlsl`), with `LARP_PATH_TELL=1`: to see why it looks other than it is.
fn ground(words: &[u32]) {
    static ASKED: OnceLock<bool> = OnceLock::new();
    if !*ASKED.get_or_init(|| std::env::var("LARP_PATH_TELL").is_ok_and(|v| v.trim() == "1")) {
        return;
    }
    // (OFF_PANES of `shaders/paths/shared.hlsli` lies at 4096 here.)
    for row in words[1024..1024 + 32 * 16].chunks_exact(16).filter(|row| row[0] != 0) {
        let real = |i: usize| f32::from_bits(row[i]);
        let pair = |i: usize| [row[i] & 0xffff, row[i] >> 16];
        tracing::info!(
            material = (row[0] & 0xffff) - 1,
            away = 2 * (row[0] >> 16),
            at = ?[real(1), real(2), real(3)],
            colour = ?[half(row[4] as u16), half((row[4] >> 16) as u16), half(row[5] as u16)],
            rule = row[5] >> 16 & 255,
            shaped = row[5] >> 24 & 1,
            wide = real(6),
            made = real(7),
            stretch = real(8),
            form = format_args!("{:#x}", row[9]),
            turns_per_metre = real(10),
            pictures = ?[pair(11), pair(12)],
            under = i64::from(row[13]) - 1,
            under_by = real(14),
            uv = format_args!("{:#x}", row[15]),
            "path tracing: ground in a mirror"
        );
    }
    // (`betweenNote` of `shaders/paths/stages.hlsl`, at OFF_CARS, 2048 bytes behind those.)
    for row in words[1536..1536 + 16 * 16].chunks_exact(16).filter(|row| row[0] != 0) {
        let real = |i: usize| f32::from_bits(row[i]);
        tracing::info!(
            material = (row[0] & 0xffff) - 1,
            from_the_front = row[0] >> 16 & 1,
            light_goes_through = row[0] >> 17 & 1,
            pane_known = row[0] >> 18 & 1,
            is_that_pane = row[0] >> 19 & 1,
            after = real(1),
            of = real(2),
            instance = format_args!("{:#x}", row[3]),
            record = format_args!("{:#x?}", [row[4], row[5], row[6], row[7]]),
            texture = format_args!("{:#x}", row[8]),
            list = format_args!("{:#x}", row[9]),
            constants = format_args!("{:#x}", row[10]),
            triangle = row[11],
            at = ?[real(12), real(13), real(14)],
            "path tracing: between a lamp and what is behind glass"
        );
    }
}

/// A number of 16 bits as the programs pack it, none below nothing.
fn half(v: u16) -> f32 {
    let (e, m) = (i32::from(v >> 10 & 31), f32::from(v & 1023) / 1024.0);
    if e == 0 { m * 2f32.powi(-14) } else { (1.0 + m) * 2f32.powi(e - 15) }
}
