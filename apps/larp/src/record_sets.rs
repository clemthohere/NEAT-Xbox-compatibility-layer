//! Room for the title's record sets, whose sizes are 16 bits and overflow (`LARP_RECSET_GUARD`, on by default; `0`
//! leaves the title's own code). Title 1.0.2.1 only.
//!
//! A record set (`+8` storage, `+24h` records, `+26h` bytes used, `+28h` capacity) fills its storage from the end, so
//! the newest record comes first. Its growth (title+0x4da2e30) asks title+0x4da2fa0 for the new size, `2 * (old +
//! 100h)` once past 3FFh, allocates that much and keeps the size in 16 bits. A set of only live records grows from
//! 8200h bytes to 10600h, kept as 600h: at the 694th record of 30h bytes every later push lands about 32 KB in
//! front of the storage. Records of type 1Ah are the ones that get there, for the title's clean-up never drops them.
//!
//! Adapted from larp-more-better v0.8.1 (`recguard.rs`, GPL-3.0-or-later), which looks only at the last 256 of the
//! 65,536 bytes. No set gets that far: it overflows at half of them, as above. So here:
//! - the new size is held to [`MOST`] whenever the records still fit it, and
//! - where a push of type 1Ah, or the merge of one set into another (two places, not guarded there), would pass
//!   [`NEAR`], the oldest records go first, by the title's own kill and clean-up.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// The most bytes a set is given: what its 16 bits hold, in whole 16-byte steps.
const MOST: u32 = 0xFFF0;
/// The most bytes in use after a push of type 1Ah or a merge. What is left of [`MOST`] is for the other types, which
/// the title drops by itself.
const NEAR: u32 = 0xF000;
/// Bytes of live records left once the oldest go, so that they go seldom.
const KEEP: u32 = 0x8000;
/// Bytes of a record of type 1Ah.
const RECORD_1A: u32 = 0x30;

const PUSH: usize = 0x4DA_2D90;
const GROW: usize = 0x4DA_2E30;
const NEW_SIZE: usize = 0x4DA_2FA0;
const KILL: usize = 0x4E4_E790;
const CLEAN: usize = 0x529_6600;

/// A call of the title's: where, its bytes, and what it calls.
type Call = (usize, [u8; 5], usize);
const PUSH_1A_AT: Call = (0x4E4_E028, [0xE8, 0x63, 0x4D, 0xF5, 0xFF], PUSH);
const MERGE_AT: [Call; 2] = [
    (0x4FB_2182, [0xE8, 0xA9, 0x0C, 0xDF, 0xFF], GROW),
    (0x504_EAE0, [0xE8, 0x4B, 0x43, 0xD5, 0xFF], GROW),
];
const NEW_SIZE_AT: Call = (0x4DA_2E6B, [0xE8, 0x30, 0x01, 0x00, 0x00], NEW_SIZE);

/// The rest of the code relied on.
const CODE: [(usize, &[u8]); 4] = [
    // The 1Ah push's arguments: r8b the type, r9b its bytes past the header.
    (0x4E4_E01F, &[0x41, 0xB0, 0x1A, 0x41, 0xB1, 0x20, 0x48, 0x89, 0xCE]),
    // The growth keeps the storage, then 16 bits of its size.
    (0x4DA_2EAC, &[0x49, 0x89, 0x5E, 0x08, 0x66, 0x41, 0x89, 0x7E, 0x28]),
    (
        KILL,
        &[
            0x56, 0x48, 0x83, 0xEC, 0x20, 0x0F, 0xB7, 0x41, 0x0C, 0xA9, 0x00, 0x10, 0x00, 0x00, 0x75, 0x1A, 0x25, 0xFF,
            0xEF, 0x00, 0x00, 0xC7, 0x41, 0x08, 0x00, 0x00, 0x00, 0x00, 0xC6, 0x41, 0x0F, 0x00, 0x66, 0x89, 0x41, 0x0C,
        ],
    ),
    (CLEAN, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x18]),
];

static BASE: AtomicUsize = AtomicUsize::new(0);
static HELD: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// The size a set grows to: the title's, held to [`MOST`] if `need` bytes fit that.
fn held(size: u32, need: u32) -> u32 {
    if need <= MOST { size.min(MOST) } else { size }
}

/// A set's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Set {
    storage: usize,
    records: u16,
    used: u16,
    capacity: u16,
}

impl Set {
    /// # Safety
    /// `at` is a set the title works on, on this thread.
    unsafe fn read(at: usize) -> Set {
        // SAFETY: the caller's.
        unsafe {
            let short = |offset: usize| ((at + offset) as *const u16).read();
            Set {
                storage: ((at + 8) as *const usize).read(),
                records: short(0x24),
                used: short(0x26),
                capacity: short(0x28),
            }
        }
    }

    /// The records from the newest to the oldest as (address, bytes, live), or `None` where they do not add up to
    /// the bytes in use (nothing is touched then). `head` reads a record's bytes 0Eh and 0Fh: its size and its type,
    /// 0 for a dead one.
    fn walk(&self, head: impl Fn(usize) -> [u8; 2]) -> Option<Vec<(usize, u32, bool)>> {
        if self.storage == 0 || self.used > self.capacity {
            return None;
        }
        let end = self.storage + usize::from(self.capacity);
        let mut at = end - usize::from(self.used);
        let mut records = Vec::with_capacity(usize::from(self.records));
        for _ in 0..self.records {
            if at + 0x10 > end {
                return None;
            }
            let [bytes, kind] = head(at);
            if bytes < 0x10 {
                return None;
            }
            records.push((at, u32::from(bytes), kind != 0));
            at += usize::from(bytes);
        }
        (at == end).then_some(records)
    }
}

/// The oldest live records to drop for at most `keep` bytes of live ones.
fn oldest(records: &[(usize, u32, bool)], keep: u32) -> Vec<usize> {
    let mut live: u32 = records.iter().filter(|r| r.2).map(|r| r.1).sum();
    let mut drop = Vec::new();
    for &(at, bytes, _) in records.iter().rev().filter(|r| r.2) {
        if live <= keep {
            break;
        }
        drop.push(at);
        live -= bytes;
    }
    drop
}

/// Room for `more` bytes in the set at `at`.
///
/// # Safety
/// The title is about to add them, on this thread: it may clean the set up there itself.
unsafe fn make_room(at: usize, more: u32) {
    // SAFETY: the caller's.
    let set = unsafe { Set::read(at) };
    if u32::from(set.used) + more <= NEAR {
        return;
    }
    // SAFETY: `walk` asks for bytes in the set's storage only.
    let Some(records) = set.walk(|record| unsafe { ((record + 0xE) as *const [u8; 2]).read() }) else {
        tracing::warn!(?set, "record sets: a full set does not add up; left to the title");
        return;
    };
    let live: u32 = records.iter().filter(|r| r.2).map(|r| r.1).sum();
    let drop = if live + more > NEAR { oldest(&records, KEEP.min(NEAR.saturating_sub(more))) } else { Vec::new() };
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: two functions of this exact image (their code was compared) with their own signatures: records of this
    // set, then the set.
    unsafe {
        let kill: extern "system" fn(usize) = std::mem::transmute(base + KILL);
        let clean: extern "system" fn(usize) = std::mem::transmute(base + CLEAN);
        drop.iter().for_each(|&record| kill(record));
        clean(at);
    }
    let n = DROPPED.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::warn!(records = drop.len(), of = set.records, times = n, "record sets: a full set lost its oldest records");
    }
}

extern "system" fn new_size(old: u32, need: u32) -> u32 {
    // SAFETY: the function the call named, with its own arguments.
    let title: extern "system" fn(u32, u32) -> u32 = unsafe { std::mem::transmute(BASE.load(Ordering::Relaxed) + NEW_SIZE) };
    let size = title(old, need);
    let kept = held(size, need);
    if kept != size {
        let n = HELD.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(size, kept, times = n, "record sets: growth held to what 16 bits hold");
        }
    }
    kept
}

extern "system" fn push_1a(set: usize, name: u32, kind: u32, bytes: u32) -> usize {
    // SAFETY: the title pushes into this set right after; then the function the call named, with its own arguments.
    unsafe {
        make_room(set, RECORD_1A);
        let title: extern "system" fn(usize, u32, u32, u32) -> usize = std::mem::transmute(BASE.load(Ordering::Relaxed) + PUSH);
        title(set, name, kind, bytes)
    }
}

extern "system" fn merge(set: usize, more: u32) {
    // SAFETY: as `push_1a`; the title grows this set by `more` bytes.
    unsafe {
        make_room(set, more);
        let title: extern "system" fn(usize, u32) = std::mem::transmute(BASE.load(Ordering::Relaxed) + GROW);
        title(set, more);
    }
}

/// Places the guard in the image at `base`, if it is the build this is for. Call before the title runs.
pub fn install(hash: &str, base: usize) {
    if !crate::on_by_default("LARP_RECSET_GUARD") || hash != larp_hle::native_actions::BUILD {
        return;
    }
    // SAFETY: code of this exact image, by its hash.
    let code = |rva: usize, len: usize| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, len) };
    let calls = [NEW_SIZE_AT, PUSH_1A_AT, MERGE_AT[0], MERGE_AT[1]];
    if CODE.iter().any(|(rva, bytes)| code(*rva, bytes.len()) != *bytes) || calls.iter().any(|c| code(c.0, 5) != c.1) {
        tracing::warn!("record sets: the title's code is not as expected; left as it is");
        return;
    }
    BASE.store(base, Ordering::Relaxed);
    let hooks = [new_size as *const () as usize, push_1a as *const () as usize, merge as *const () as usize, merge as *const () as usize];
    for ((rva, bytes, _), hook) in calls.iter().zip(hooks) {
        // SAFETY: a call whose bytes were compared, to a function of the hook's signature; no title code runs yet.
        if let Err(e) = unsafe { larp_loader::call_site(base + rva, bytes, hook) } {
            tracing::warn!("record sets: the call at title+{rva:#x} is left as it is: {e}");
        }
    }
    tracing::info!("record sets: 16-bit sizes guarded (LARP_RECSET_GUARD)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_name_the_functions_the_guard_stands_in_for() {
        for (at, bytes, to) in [NEW_SIZE_AT, PUSH_1A_AT, MERGE_AT[0], MERGE_AT[1]] {
            let by = i32::from_le_bytes(bytes[1..].try_into().unwrap());
            assert_eq!((at as i64 + 5 + i64::from(by)) as usize, to, "{at:#x}");
        }
    }

    /// title+0x4da2fa0 for the sizes past its allocator's classes.
    fn title_size(old: u32, need: u32) -> u32 {
        let grown = match old {
            0 => 0x100,
            1..=0x3FF => 2 * old,
            _ => 2 * (old + 0x100),
        };
        grown.max(need)
    }

    #[test]
    fn a_set_of_live_records_overflows_at_half_and_no_longer() {
        let full = |size: fn(u32, u32) -> u32| {
            let (mut capacity, mut used) = (0u32, 0u32);
            while used + RECORD_1A <= NEAR {
                used += RECORD_1A;
                if used > capacity {
                    capacity = size(capacity, used);
                    if capacity > 0xFFFF {
                        return Err(used);
                    }
                }
            }
            Ok(capacity)
        };
        // Doubling from any size over 7EFFh passes 16 bits, far below the last 256 bytes.
        assert!(full(title_size).is_err_and(|used| used < 0xC000));
        assert_eq!(full(|old, need| held(title_size(old, need), need)), Ok(MOST));
        // What 16 bits cannot hold stays as the title asks: dropping records is what keeps a set from it.
        assert_eq!(held(0x2_0200, 0x1_0010), 0x2_0200);
        assert_eq!(held(0x1800, 0xA30), 0x1800);
    }

    /// A set of records of (bytes, live) from the newest to the oldest, in its storage.
    fn made(records: &[(u8, bool)], capacity: u16) -> (Vec<u8>, Set) {
        let used: u16 = records.iter().map(|r| u16::from(r.0)).sum();
        let mut storage = vec![0u8; usize::from(capacity)];
        let mut at = usize::from(capacity - used);
        for &(bytes, live) in records {
            storage[at + 0xE] = bytes;
            storage[at + 0xF] = if live { 0x1A } else { 0 };
            at += usize::from(bytes);
        }
        let set = Set { storage: storage.as_ptr() as usize, records: records.len() as u16, used, capacity };
        (storage, set)
    }

    fn walk(storage: &[u8], set: &Set) -> Option<Vec<(usize, u32, bool)>> {
        set.walk(|at| storage[at - set.storage + 0xE..][..2].try_into().unwrap())
    }

    #[test]
    fn the_oldest_live_records_go_first() {
        let (storage, set) = made(&[(0x30, true), (0x20, false), (0x30, true), (0x30, true), (0x10, false)], 0x200);
        let records = walk(&storage, &set).unwrap();
        assert_eq!(records.len(), 5);
        let at = |i: usize| records[i].0;
        assert_eq!(oldest(&records, 0x90), []);
        assert_eq!(oldest(&records, 0x60), [at(3)]);
        assert_eq!(oldest(&records, 0x5F), [at(3), at(2)]);
        assert_eq!(oldest(&records, 0), [at(3), at(2), at(0)]);
    }

    #[test]
    fn a_set_that_does_not_add_up_is_left_alone() {
        let (mut storage, set) = made(&[(0x30, true); 4], 0x200);
        assert!(walk(&storage, &set).is_some());
        assert!(walk(&storage, &Set { records: 5, ..set }).is_none());
        assert!(walk(&storage, &Set { records: 3, ..set }).is_none());
        assert!(walk(&storage, &Set { capacity: 0x80, ..set }).is_none());
        assert!(walk(&storage, &Set { storage: 0, ..set }).is_none());
        storage[0x200 - 0x30 + 0xE] = 8;
        assert!(walk(&storage, &set).is_none());
    }
}
