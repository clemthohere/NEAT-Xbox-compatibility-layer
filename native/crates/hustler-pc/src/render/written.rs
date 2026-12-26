//! How much of a buffer the engine wrote, where its own code knows.
//!
//! When the engine unlocks a buffer it never says how much of it is new: on the console the card reads that very memory. Here the whole of it is copied
//! to the card ([`super::buffers`]), and the buffers of the rays' scene are as large as a scene may ever get. A frame has some 38 lists of instances, most
//! of them with a few hundred of 64 bytes, each in a buffer for many thousands: they were most of the 35 MiB a frame that went over the bus, and all of that
//! first came through the cache the engine's threads live from.
//!
//! In front of these unlocks the engine has just filled the buffer from its first byte on, and how many entries it wrote is in a register or in a variable
//! of its. So such a call goes over a function of ours, which looks there and says it to whoever copies ([`said`]).
//!
//! `LARP_PC_RENDER_WRITTEN=0`: these buffers are copied whole.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::*};

use crate::title::get;

/// Where the engine has its count of what it wrote.
#[derive(Clone, Copy)]
enum Count {
    /// In `ebx`.
    Ebx,
    /// In `si`.
    Si,
    /// In a variable of 16 bits, or of 32.
    Word(usize),
    Dword(usize),
}

/// The unlocks: the call, the count, and the bytes of an entry.
const CALLS: [(usize, Count, u64); 9] = [
    // The instances of one structure, those that its mask lets in.
    (0x0007_58E3, Count::Ebx, 0x40),
    // For each of these, which of the scene's things it is.
    (0x016E_FEFB, Count::Ebx, 2),
    // How what moves in a file's structure is turned.
    (0x016F_039B, Count::Dword(0x840_DCAC), 8),
    // The rows about geometry: the engine writes them into the buffer itself, one behind the other, while it goes through the scenes.
    (0x016F_0421, Count::Word(0x840_D918), 0x74),
    // Four tables the engine copies out of its own memory.
    (0x016F_053F, Count::Si, 0x44),
    (0x016F_0663, Count::Dword(0x840_644C), 0x30),
    (0x016F_0730, Count::Dword(0x840_645C), 4),
    (0x016F_0800, Count::Dword(0x840_6484), 0x14),
    (0x016F_1E54, Count::Dword(0x840_C804), 0xB0),
];
/// What all of them call.
const UNLOCK: usize = 0x04E8_ABD0;

static BASE: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    /// So many bytes from the first on, for the unlock this thread is in.
    static SAID: Cell<Option<u64>> = const { Cell::new(None) };
}

/// How many bytes the engine wrote from the first on, if it is known of the unlock this thread is in. (Asked once: the next unlock is another's.)
pub(super) fn said() -> Option<u64> {
    SAID.take()
}

/// The bytes of a call. (Of none, those of one entry: nothing at all would mean that nobody knows.)
///
/// # Safety
/// The engine's image is at `base`.
unsafe fn bytes(call: usize, base: usize, ebx: u32, esi: u32) -> Option<u64> {
    let &(_, count, entry) = CALLS.iter().find(|c| c.0 == call)?;
    let count = match count {
        Count::Ebx => ebx,
        Count::Si => esi & 0xffff,
        // SAFETY: the caller's: variables of the engine's that this thread has just used.
        Count::Word(at) => unsafe { get::<u16>(base + at) }.into(),
        // SAFETY: as above.
        Count::Dword(at) => unsafe { get::<u32>(base + at) },
    };
    Some(u64::from(count.max(1)) * entry)
}

/// In place of the engine's unlock in these calls: with the registers the counts may be in, and where it was called from.
#[unsafe(naked)]
unsafe extern "system" fn unlocks() {
    core::arch::naked_asm!("mov edx, ebx", "mov r8d, esi", "mov r9, [rsp]", "jmp {f}", f = sym unlock)
}

unsafe extern "system" fn unlock(lock: usize, ebx: u32, esi: u32, back: usize) -> u64 {
    let base = BASE.load(Relaxed);
    // SAFETY: the engine's own call, five bytes long.
    SAID.set(unsafe { bytes(back - base - 5, base, ebx, esi) });
    // SAFETY: the function this stands in for, with its argument.
    let answer = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> u64>(base + UNLOCK)(lock) };
    SAID.set(None);
    answer
}

/// The bytes of a call at `at` to `to`.
fn call(at: usize, to: usize) -> [u8; 5] {
    let away = (to.wrapping_sub(at + 5) as i32).to_le_bytes();
    [0xE8, away[0], away[1], away[2], away[3]]
}

/// # Safety
/// As [`super::hooks::install`].
pub(super) unsafe fn install(base: usize) -> Result<(), String> {
    if std::env::var("LARP_PC_RENDER_WRITTEN").is_ok_and(|v| v.trim() == "0") {
        return Ok(());
    }
    BASE.store(base, Release);
    for (at, ..) in CALLS {
        // SAFETY: by contract; the bytes are compared, and ours takes and gives what the engine's does.
        unsafe { larp_loader::call_site(base + at, &call(at, UNLOCK), unlocks as *const () as usize) }.map_err(|e| format!("an unlock at +{at:#x}: {e}"))?;
    }
    Ok(())
}

/// For tests of the hooks: the calls, and the bytes there.
#[cfg(test)]
pub(super) fn places() -> Vec<(usize, &'static [u8])> {
    CALLS.iter().map(|&(at, ..)| (at, &*Box::leak(Box::new(call(at, UNLOCK))) as &[u8])).collect()
}

/// For tests of what copies: this thread's next unlock is of so many bytes.
#[cfg(test)]
pub(super) fn say(bytes: u64) {
    SAID.set(Some(bytes));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_are_the_engines() {
        assert_eq!(call(0x0007_58E3, UNLOCK), [0xE8, 0xE8, 0x52, 0xE1, 0x04]);
        assert_eq!(call(0x016F_0421, UNLOCK), [0xE8, 0xAA, 0xA7, 0x79, 0x03]);
        assert_eq!(call(0x016F_1E54, UNLOCK), [0xE8, 0x77, 0x8D, 0x79, 0x03]);
    }

    #[test]
    fn a_count_is_where_the_engine_has_it() {
        let variables = [7u32, 0x9_0003];
        let base = |at: usize| (variables.as_ptr() as usize).wrapping_sub(at);
        // SAFETY: the variables are the test's.
        unsafe {
            assert_eq!(bytes(0x0007_58E3, 0, 400, 1), Some(400 * 64));
            assert_eq!(bytes(0x016E_FEFB, 0, 0, 1), Some(2), "nought is one");
            assert_eq!(bytes(0x016F_053F, 0, 1, 0x5_0002), Some(2 * 0x44));
            assert_eq!(bytes(0x016F_0663, base(0x840_644C), 1, 1), Some(7 * 0x30));
            assert_eq!(bytes(0x016F_0421, base(0x840_D918 - 4), 1, 1), Some(3 * 0x74), "16 bits of it");
            assert_eq!(bytes(0x1234, 0, 1, 1), None);
        }
    }

    /// The registers arrive, and the place it was called from.
    #[test]
    fn what_stands_in_has_the_engines_registers() {
        unsafe extern "system" fn sees(lock: usize, ebx: u32, esi: u32, back: usize) -> u64 {
            assert!(back != 0);
            lock as u64 + (u64::from(ebx) << 16) + (u64::from(esi) << 32)
        }
        #[unsafe(naked)]
        unsafe extern "system" fn over() {
            core::arch::naked_asm!("mov edx, ebx", "mov r8d, esi", "mov r9, [rsp]", "jmp {f}", f = sym sees)
        }
        #[unsafe(naked)]
        unsafe extern "system" fn calls(_lock: usize) -> u64 {
            core::arch::naked_asm!("push rbx", "push rsi", "sub rsp, 0x28", "mov ebx, 2", "mov esi, 3", "call {f}", "add rsp, 0x28", "pop rsi", "pop rbx", "ret", f = sym over)
        }
        // SAFETY: functions of the test's.
        assert_eq!(unsafe { calls(1) }, 1 + (2 << 16) + (3 << 32));
    }
}
