//! A district's logo on every entry into a different district, not only on
//! its first discovery (`LARP_DISTRICT_LOGOS=1`, the launcher's District
//! Logos toggle; off by default).
//!
//! The title's location tracker (one function, run once a frame) shows the
//! 4-second district logo only when the district just entered is not yet
//! marked discovered, and marks it then. Three of its branches go through a
//! stub of ours instead: a district other than the one the player was last
//! in takes the first-visit path, with the title's own checks (HUD free,
//! speed, its HUD setting), but an already discovered district is not marked
//! again, so the discovery state and the save stay as the title keeps them.
//!
//! ```text
//! location change -> district record? --no--> name only (as before)
//!                        | yes
//!                    discovered? --no--> first visit (as before)
//!                        | yes
//!                    same district as last? --yes--> name only (as before)
//!                        | no
//!                    speed <= 40 m/s? --no--> name only (as before)
//!                        | yes
//!                    logo (4 s), nothing marked
//! ```
//!
//! Nothing is written unless the image is a build listed in [`BUILDS`] and
//! each checked window of its code has the FNV-1a 64 listed there (no title
//! bytes are kept here). Otherwise the title runs as it is.

use std::ffi::c_void;

/// One build's sites in the location tracker (RVAs), and the windows of its
/// code checked before anything is written: (start, end, FNV-1a 64). The
/// windows hold the patched spans, every place the stub jumps to, and the
/// instructions that load what the stub reads: r15 = the district's record
/// (0: none), bpl = its discovered bit, ebx = the location's name hash.
struct Sites {
    windows: [(usize, usize, u64); 3],
    /// Decision when a deferred entry is re-checked (15 bytes).
    recheck: usize,
    /// Decision when the location changes (15 bytes).
    entry: usize,
    /// Result of the speed check (9 bytes: too fast, deferred; else mark).
    speed_result: usize,
    /// Already discovered: the area name only.
    name_only: usize,
    /// Mark the district discovered, then the logo if that worked.
    mark: usize,
    /// The logo, after the title's HUD setting check.
    logo: usize,
    /// The speed check: the logo waits above 40 m/s.
    speed: usize,
    /// Too fast: the logo deferred.
    deferred: usize,
}

const BUILDS: &[(&str, Sites)] = &[(
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    Sites {
        windows: [
            (0x3cb9f3a, 0x3cb9fa4, 0xed15_6e17_fbe5_fd93),
            (0x3cba0aa, 0x3cba0d8, 0x315c_f094_bdca_9186),
            (0x3cba114, 0x3cba196, 0xd3ec_523f_d548_8321),
        ],
        recheck: 0x3cb9f67,
        entry: 0x3cba0bf,
        speed_result: 0x3cba17c,
        name_only: 0x3cba0ce,
        mark: 0x3cb9f76,
        logo: 0x3cb9f9a,
        speed: 0x3cba114,
        deferred: 0x3cba185,
    },
)];

/// Our block: the stub's code page, then a data page with the last district's hash.
const BLOCK: usize = 0x2000;
const PAGE: usize = 0x1000;
const PAGE_EXECUTE_READ: u32 = 0x20;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualProtect(addr: *const c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, addr: *const c_void, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

/// Opt-in: only `1` turns it on.
fn enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A tiny x86-64 assembler: bytes, short-branch fixups, 32-bit displacements.
struct Asm {
    at: usize,
    b: Vec<u8>,
}

impl Asm {
    fn here(&self) -> usize {
        self.at + self.b.len()
    }
    fn put(&mut self, bytes: &[u8]) {
        self.b.extend_from_slice(bytes);
    }
    /// `op` and a 32-bit displacement to `target` from the instruction's end
    /// (`jmp rel32`, and RIP-relative memory operands).
    fn rel32(&mut self, op: &[u8], target: usize) -> Option<()> {
        self.put(op);
        let next = self.here() + 4;
        let d = i32::try_from(target as i64 - next as i64).ok()?;
        self.put(&d.to_le_bytes());
        Some(())
    }
    /// `jmp [rip+0]` with the absolute target after it: no register used.
    fn jmp_abs(&mut self, target: usize) {
        self.put(&[0xFF, 0x25, 0, 0, 0, 0]);
        self.put(&(target as u64).to_le_bytes());
    }
    /// A short conditional branch whose target [`Asm::bind`] sets.
    fn jcc8(&mut self, op: u8) -> usize {
        self.put(&[op, 0]);
        self.b.len() - 1
    }
    fn bind(&mut self, fixup: usize) -> Option<()> {
        let d = self.b.len() - (fixup + 1);
        self.b[fixup] = u8::try_from(d).ok().filter(|d| *d < 0x80)?;
        Some(())
    }
    fn align(&mut self, n: usize) {
        while !self.b.len().is_multiple_of(n) {
            self.b.push(0xCC);
        }
    }
}

const TEST_R15: [u8; 3] = [0x4D, 0x85, 0xFF]; // test r15, r15
const TEST_BPL: [u8; 3] = [0x40, 0x84, 0xED]; // test bpl, bpl
const CMP_EBX_RIP: [u8; 2] = [0x3B, 0x1D]; // cmp ebx, [rip+d32]
const MOV_RIP_EBX: [u8; 2] = [0x89, 0x1D]; // mov [rip+d32], ebx
const MOV_EBX_RSI: [u8; 2] = [0x8B, 0x1E]; // mov ebx, [rsi]
const JZ: u8 = 0x74;
const JNZ: u8 = 0x75;
const JA: u8 = 0x77;

/// The stub's code and its three entries.
struct Stub {
    code: Vec<u8>,
    /// For the speed check's result: too fast, as before (deferred when
    /// undiscovered, else the name only); else discovered, the logo, else
    /// mark and logo.
    speed_result: usize,
    /// For the decision after a deferred entry.
    recheck: usize,
    /// For the decision on a location change.
    entry: usize,
}

/// The stub for an image at `base`, its code at `at`, the last district's
/// hash (u32) at `last`.
fn build_stub(s: &Sites, base: usize, at: usize, last: usize) -> Option<Stub> {
    let mut a = Asm { at, b: Vec::new() };

    // The flags still hold the title's speed compare (`ja`: too fast).
    let speed_result = a.here();
    let too_fast = a.jcc8(JA);
    a.put(&MOV_EBX_RSI);
    let dispatch = a.here();
    a.put(&TEST_BPL);
    let to_logo = a.jcc8(JNZ);
    a.jmp_abs(base + s.mark);
    a.bind(to_logo)?;
    a.jmp_abs(base + s.logo);
    a.bind(too_fast)?;
    a.put(&TEST_BPL);
    let to_name = a.jcc8(JNZ);
    a.jmp_abs(base + s.deferred);
    a.bind(to_name)?;
    a.jmp_abs(base + s.name_only);

    // A location change: no record, or the same discovered district as
    // last, goes on as before; any other district is recorded and goes `next`.
    let decision = |a: &mut Asm, next: &dyn Fn(&mut Asm) -> Option<()>| -> Option<usize> {
        a.align(16);
        let start = a.here();
        a.put(&TEST_R15);
        let no_record = a.jcc8(JZ);
        a.put(&TEST_BPL);
        let undiscovered = a.jcc8(JZ);
        a.rel32(&CMP_EBX_RIP, last)?;
        let same = a.jcc8(JZ);
        a.bind(undiscovered)?;
        a.rel32(&MOV_RIP_EBX, last)?;
        next(a)?;
        a.bind(no_record)?;
        a.bind(same)?;
        a.jmp_abs(base + s.name_only);
        Some(start)
    };
    // After a deferred entry the speed check has passed: straight to the logo.
    let recheck = decision(&mut a, &|a| a.rel32(&[0xE9], dispatch))?;
    // On a location change the title's speed check comes first.
    let entry = decision(&mut a, &|a| {
        a.jmp_abs(base + s.speed);
        Some(())
    })?;
    Some(Stub {
        code: a.b,
        speed_result,
        recheck,
        entry,
    })
}

/// `jmp to` at `site`, padded with no-ops to `len` bytes.
fn site_jump(site: usize, to: usize, len: usize) -> Option<Vec<u8>> {
    let mut a = Asm {
        at: site,
        b: Vec::new(),
    };
    a.rel32(&[0xE9], to)?;
    match len.checked_sub(5)? {
        4 => a.put(&[0x0F, 0x1F, 0x40, 0x00]),
        10 => a.put(&[0x66, 0x0F, 0x1F, 0x84, 0, 0, 0, 0, 0, 0x90]),
        _ => return None,
    }
    Some(a.b)
}

/// Writes the stub and the three jumps to it. On an error the code is as it was.
///
/// # Safety
/// `base` is the mapped image `sites` is for; no title thread runs yet.
unsafe fn place(sites: &Sites, base: usize) -> Result<usize, String> {
    let block = larp_loader::near_data(base + sites.entry, BLOCK)
        .map_err(|e| format!("no room for the stub near the image: {e}"))?;
    let stub = build_stub(sites, base, block, block + PAGE).ok_or("stub out of reach")?;
    let mut writes = Vec::new();
    for (rva, to, len) in [
        (sites.speed_result, stub.speed_result, 9),
        (sites.entry, stub.entry, 15),
        (sites.recheck, stub.recheck, 15),
    ] {
        let at = base + rva;
        writes.push((
            at,
            site_jump(at, to, len).ok_or("jump to the stub out of reach")?,
        ));
    }
    // SAFETY: `block` is BLOCK writable bytes of ours.
    unsafe { std::ptr::copy_nonoverlapping(stub.code.as_ptr(), block as *mut u8, stub.code.len()) };
    let mut was = 0;
    // SAFETY: our own page, now holding the stub.
    if unsafe { VirtualProtect(block as *const c_void, PAGE, PAGE_EXECUTE_READ, &mut was) } == 0 {
        return Err(format!(
            "VirtualProtect(stub) failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: flushing our own code.
    unsafe { FlushInstructionCache(GetCurrentProcess(), block as *const c_void, stub.code.len()) };
    let mut placed: Vec<(usize, Vec<u8>, &[u8])> = Vec::new();
    for (at, new) in &writes {
        // SAFETY: mapped title code, by contract.
        let old = unsafe { std::slice::from_raw_parts(*at as *const u8, new.len()) }.to_vec();
        // SAFETY: whole instructions (the windows were checked), no title thread runs.
        if let Err(e) = unsafe { larp_loader::patch(*at, &old, new) } {
            for (at, old, new) in placed.into_iter().rev() {
                // SAFETY: putting back what was there.
                let _ = unsafe { larp_loader::patch(at, new, &old) };
            }
            return Err(format!("title+{:#x} not patched: {e}", at - base));
        }
        placed.push((*at, old, new));
    }
    Ok(block)
}

/// Shows a district's logo on every entry into a different district when
/// `LARP_DISTRICT_LOGOS=1` and the image at `base` is a build of [`BUILDS`]
/// whose code is as listed. Call before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    if !enabled(std::env::var("LARP_DISTRICT_LOGOS").ok().as_deref()) {
        tracing::debug!("district logos: off (LARP_DISTRICT_LOGOS=1 shows them on every entry)");
        return;
    }
    let Some((_, sites)) = BUILDS.iter().find(|(build, _)| *build == blake3_hex) else {
        tracing::warn!("district logos: no sites for this build; left off");
        return;
    };
    for &(lo, hi, want) in &sites.windows {
        // SAFETY: the table is for this exact image (its BLAKE3 hash), mapped at `base`.
        let code = unsafe { std::slice::from_raw_parts((base + lo) as *const u8, hi - lo) };
        if fnv1a64(code) != want {
            tracing::warn!(
                "district logos: title+{lo:#x}..{hi:#x} is not the code this table has for this \
                 build; left off"
            );
            return;
        }
    }
    // SAFETY: the image `sites` is for, its windows checked; the title has not started.
    match unsafe { place(sites, base) } {
        Ok(stub) => tracing::info!(
            "district logos: on, a district's logo shows on every entry into a different \
             district (stub at {stub:#x})"
        ),
        Err(why) => tracing::warn!("district logos: {why}; left off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME_ONLY: u32 = 1;
    const MARK: u32 = 2;
    const LOGO: u32 = 3;
    const SPEED: u32 = 4;
    const DEFERRED: u32 = 5;
    /// The part of the image the sites and the stub's targets lie in.
    const LO: usize = 0x3cb9000;
    const SPAN: usize = 0x2000;
    const PAGE_EXECUTE_READWRITE: u32 = 0x40;

    fn sites() -> &'static Sites {
        &BUILDS[0].1
    }

    /// The registers and flags the title holds at `at`: r15 = district record
    /// (0: none), bpl = discovered bit, ebx = location hash, rsi = the location
    /// item (its hash first), flags = the speed compare (`fast`: above the
    /// limit). Returns the landing pad reached and ebx there.
    unsafe fn call_site(
        at: usize,
        record: u64,
        discovered: u64,
        zone: u64,
        fast: bool,
    ) -> (u32, u32) {
        let item: u32 = 0xA1B2_C3D4;
        let id: u64;
        let ebx: u64;
        // SAFETY: `at` is a patched site whose every way ends in a pad's `ret`;
        // rbx and rbp are saved and restored around the call.
        unsafe {
            core::arch::asm!(
                "push rbx",
                "push rbp",
                "mov rbx, {zone}",
                "mov rbp, {disc}",
                "mov r15, {rec}",
                "mov eax, {cmp:e}",
                "cmp eax, 1",
                "call {at}",
                "mov {ebx}, rbx",
                "pop rbp",
                "pop rbx",
                zone = in(reg) zone,
                disc = in(reg) discovered,
                rec = in(reg) record,
                cmp = in(reg) if fast { 2u64 } else { 1 },
                at = in(reg) at,
                ebx = lateout(reg) ebx,
                in("rsi") &item as *const u32,
                out("rax") id,
                out("r15") _,
            );
        }
        (id as u32, ebx as u32)
    }

    #[test]
    fn opt_in() {
        assert!(!enabled(None));
        assert!(!enabled(Some("")));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("true")));
        assert!(enabled(Some("1")));
        assert!(enabled(Some(" 1 ")));
    }

    #[test]
    fn spans_end_where_the_title_goes_on_and_lie_in_checked_windows() {
        let s = sites();
        assert_eq!(s.recheck + 15, s.mark);
        assert_eq!(s.entry + 15, s.name_only);
        assert_eq!(s.speed_result + 9, s.deferred);
        let inside = |rva: usize, len: usize| {
            s.windows
                .iter()
                .any(|&(lo, hi, _)| lo <= rva && rva + len <= hi)
        };
        for (rva, len) in [(s.recheck, 15), (s.entry, 15), (s.speed_result, 9)] {
            assert!(inside(rva, len), "site {rva:#x}");
        }
        for rva in [s.name_only, s.mark, s.logo, s.speed, s.deferred] {
            assert!(inside(rva, 10), "target {rva:#x}");
        }
        assert!(
            s.windows
                .iter()
                .all(|&(lo, hi, _)| LO <= lo && hi <= LO + SPAN)
        );
    }

    /// The whole behaviour on the CPU: the stub and the three jumps placed
    /// by [`place`] in a block standing for the image, `mov eax, id; ret`
    /// wherever the stub can go on to.
    #[test]
    fn decisions_run_on_the_cpu() {
        let s = sites();
        let block =
            larp_loader::near_data(decisions_run_on_the_cpu as *const () as usize, SPAN).unwrap();
        let base = block - LO;
        // SAFETY: the sites and pads all lie in `block`; nothing else runs it.
        unsafe {
            place(s, base).unwrap();
            for (rva, id) in [
                (s.name_only, NAME_ONLY),
                (s.mark, MARK),
                (s.logo, LOGO),
                (s.speed, SPEED),
                (s.deferred, DEFERRED),
            ] {
                let mut pad = vec![0xB8];
                pad.extend_from_slice(&id.to_le_bytes());
                pad.push(0xC3);
                std::ptr::copy_nonoverlapping(pad.as_ptr(), (base + rva) as *mut u8, pad.len());
            }
            let mut was = 0;
            assert_ne!(
                VirtualProtect(
                    block as *const c_void,
                    SPAN,
                    PAGE_EXECUTE_READWRITE,
                    &mut was
                ),
                0
            );
            FlushInstructionCache(GetCurrentProcess(), block as *const c_void, SPAN);
        }
        let (entry, recheck, speed) = (base + s.entry, base + s.recheck, base + s.speed_result);
        let (a, b, c, d) = (0x1111, 0x2222, 0x3333, 0x4444);
        let steps: [(&str, usize, u64, u64, u64, bool, u32); 17] = [
            (
                "no district record: name only",
                entry,
                0,
                1,
                a,
                false,
                NAME_ONLY,
            ),
            (
                "undiscovered: first-visit path",
                entry,
                1,
                0,
                a,
                false,
                SPEED,
            ),
            (
                "slow enough, undiscovered: mark + logo",
                speed,
                1,
                0,
                0,
                false,
                MARK,
            ),
            (
                "slow enough, discovered: logo, no mark",
                speed,
                1,
                1,
                0,
                false,
                LOGO,
            ),
            (
                "too fast, undiscovered: deferred as before",
                speed,
                1,
                0,
                0,
                true,
                DEFERRED,
            ),
            (
                "too fast, discovered: name only as before",
                speed,
                1,
                1,
                0,
                true,
                NAME_ONLY,
            ),
            (
                "same district again: name only",
                entry,
                1,
                1,
                a,
                false,
                NAME_ONLY,
            ),
            (
                "another discovered district: first-visit checks",
                entry,
                1,
                1,
                b,
                false,
                SPEED,
            ),
            ("unnamed area: name only", entry, 0, 1, c, false, NAME_ONLY),
            (
                "back into the same district: name only",
                entry,
                1,
                1,
                b,
                false,
                NAME_ONLY,
            ),
            (
                "into another district: first-visit checks",
                entry,
                1,
                1,
                a,
                false,
                SPEED,
            ),
            (
                "deferred re-check, new district: logo",
                recheck,
                1,
                1,
                b,
                false,
                LOGO,
            ),
            (
                "deferred re-check, same district: name only",
                recheck,
                1,
                1,
                b,
                false,
                NAME_ONLY,
            ),
            (
                "deferred re-check, undiscovered: mark + logo",
                recheck,
                1,
                0,
                d,
                false,
                MARK,
            ),
            (
                "deferred re-check, no record: name only",
                recheck,
                0,
                0,
                c,
                false,
                NAME_ONLY,
            ),
            (
                "same as the re-checked one: name only",
                entry,
                1,
                1,
                d,
                false,
                NAME_ONLY,
            ),
            (
                "undiscovered is always the first-visit path",
                entry,
                1,
                0,
                d,
                false,
                SPEED,
            ),
        ];
        for (what, at, record, discovered, zone, fast, want) in steps {
            // SAFETY: `at` is one of the patched sites above.
            let (got, ebx) = unsafe { call_site(at, record, discovered, zone, fast) };
            assert_eq!(got, want, "{what}");
            if at == speed && !fast {
                assert_eq!(
                    ebx, 0xA1B2_C3D4,
                    "{what}: ebx loaded from the item, as the title does"
                );
            }
        }
    }
}
