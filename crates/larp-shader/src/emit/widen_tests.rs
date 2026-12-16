//! The wave-wide retry ([`super::widen`]) of SCC of a mask operation joined with a scalar test
//! behind a per-lane skip (`lower.rs`: "SCC of a mask operation ... joined with a scalar
//! test"), in thread groups of one console wave and of several, with and without a group
//! barrier in the skipped region.

use super::{HostShader, ShaderError};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const S_BARRIER: u32 = 0xBF8A_0000;
const VCC_LO: u32 = 106;
const EXEC_LO: u32 = 126;

/// SOP1 `s_mov_b32 sdst, src0`.
const fn s_mov_b32(sdst: u32, src0: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | 0x03 << 8 | src0
}

/// SMEM `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0`.
const fn s_load_dwordx4(dst: u32, base: u32) -> [u32; 2] {
    [0x3D << 26 | 0x02 << 18 | dst << 6 | (base >> 1), 125 << 25]
}

/// The per-lane skip around a mask operation whose SCC ("some lane is left") is read after the
/// join, as the compiler writes it: `v_cmp_eq_u32 vcc, 0, v0` (lane 0), `s_and_saveexec` into
/// `s[20..]` (its SCC, no lane, is what the skip brings), `s_cbranch_execz` over the region,
/// in the region `s_and` of VCC and EXEC into `s[22..]` (its SCC: some lane), then
/// `s_cselect_b32 s23, 1, 0` after the join, EXEC restored, and `v0 = s23`. `barrier`: an
/// `s_barrier` in the region after the `s_and`.
fn scc_after_skip(wave64: bool, barrier: bool) -> Vec<u32> {
    let (saveexec, and, or) = if wave64 { (0x24, 0x0F, 0x11) } else { (0x3C, 0x0E, 0x10) };
    let mut body = vec![
        // v_cmp_eq_u32 vcc, 0, v0
        0x7C00_0000 | 0xC2 << 17 | 128,
        // s_and_saveexec s20, vcc
        0xBE80_0000 | 20 << 16 | saveexec << 8 | VCC_LO,
        // s_cbranch_execz over the region
        0xBF80_0000 | 8 << 16 | (1 + u32::from(barrier)),
        // s_and s22, vcc, exec
        0x8000_0000 | and << 23 | 22 << 16 | EXEC_LO << 8 | VCC_LO,
    ];
    if barrier {
        body.push(S_BARRIER);
    }
    body.extend([
        // s_cselect_b32 s23, 1, 0
        0x8000_0000 | 0x0A << 23 | 23 << 16 | 128 << 8 | 129,
        // s_or exec, exec, s20
        0x8000_0000 | or << 23 | EXEC_LO << 16 | 20 << 8 | EXEC_LO,
        // v_mov_b32 v0, s23
        0x7E00_0000 | 0x001 << 9 | 23,
    ]);
    body
}

/// A console compute program in a group of `threads` (a wave64 one with `wave64`) with a raw
/// buffer view in its table (`s4`, `s0..s3` root constants): `s[8:11]` holds the view, then
/// `body` runs and every lane stores `v0` at byte 0. Translated as [`super::emit`] does, its
/// retries included.
fn emitted(body: &[u32], threads: u32, wave64: bool) -> Result<HostShader, ShaderError> {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend_from_slice(&s_load_dwordx4(8, 4));
    words.extend_from_slice(body);
    // buffer_store_dword v0, off, s[8:11], 0
    words.extend([0x38 << 26 | 0x1C << 18, 0x80 << 24 | (8 >> 2) << 16]);
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 8,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [threads, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
    let shader = super::emit(&c, &native, &p, &st, &io, &res)?;
    if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        let mut copy = shader.dxil.clone();
        v.validate(&mut copy).expect("DXIL validation failed");
    }
    Ok(shader)
}

/// The test program is the case the retry is for: SCC of a mask operation
/// ([`structure::Structured::scc_some`]) joined behind the per-lane skip.
#[test]
fn the_test_program_joins_an_scc_of_a_mask_operation() {
    let body = scc_after_skip(false, false);
    let p = {
        let mut words = vec![s_mov_b32(5, 0x80)];
        words.extend_from_slice(&s_load_dwordx4(8, 4));
        words.extend_from_slice(&body);
        words.push(S_ENDPGM);
        words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>()
    };
    let p = ir::build(&p, false, 8).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    assert!(!st.scc_some.is_empty(), "no SCC of a mask operation in the test program");
}

/// In a group of one console wave the retry takes the skip wave-wide and the program
/// translates, a barrier in the region or not (the whole group is the wave, which enters or
/// does not).
#[test]
fn an_scc_join_in_a_group_of_one_wave_is_taken_wave_wide() {
    for (threads, wave64) in [(32, false), (64, true)] {
        for barrier in [false, true] {
            let r = emitted(&scc_after_skip(wave64, barrier), threads, wave64);
            assert!(r.is_ok(), "{threads} threads, wave64 {wave64}, barrier {barrier}: {:?}", r.err());
        }
    }
}

/// In a group of several console waves without a barrier in the region each wave takes the
/// skip on its own, as on the console: still taken wave-wide, as before.
#[test]
fn an_scc_join_in_a_group_of_several_waves_without_a_barrier_is_taken_wave_wide() {
    for (threads, wave64) in [(128, false), (128, true)] {
        let r = emitted(&scc_after_skip(wave64, false), threads, wave64);
        assert!(r.is_ok(), "{threads} threads, wave64 {wave64}: {:?}", r.err());
    }
}

/// A barrier after the join, outside the region, in a group of several console waves: every
/// wave reaches it whichever way it went, so the skip is still taken wave-wide.
#[test]
fn an_scc_join_before_a_group_barrier_in_several_waves_is_taken_wave_wide() {
    for (threads, wave64) in [(128, false), (128, true)] {
        let mut body = scc_after_skip(wave64, false);
        body.push(S_BARRIER);
        let r = emitted(&body, threads, wave64);
        assert!(r.is_ok(), "{threads} threads, wave64 {wave64}: {:?}", r.err());
    }
}

/// With an `s_barrier` in the region, in a group of several console waves: a wave with no lane
/// in the region would not reach the barrier the others wait at. Not taken wave-wide; the
/// per-lane form cannot read the SCC either, so the program is refused, not translated into a
/// group barrier only some waves reach.
#[test]
fn an_scc_join_around_a_group_barrier_in_several_waves_is_refused_not_widened() {
    for (threads, wave64) in [(64, false), (128, false), (128, true)] {
        let r = emitted(&scc_after_skip(wave64, true), threads, wave64);
        match r {
            Err(ShaderError::Unsupported { .. }) => {}
            other => panic!("{threads} threads, wave64 {wave64}: {:?}", other.map(|_| "translated")),
        }
    }
}

/// The constant-cost classifier keeps lane pairs (0.6.3's rule and larp-RT's); the
/// screen-space trace needs the full tile on Wave32 and has the guarded read of LDS[0]
/// (VODKA #468).
#[test]
fn local_shadow_tiles_keep_lane_pairs_with_the_trace_lds_guard() {
    use super::by_hash::Rule;
    let whole: &[(u64, Rule)] = include!("by_hash/whole.rs");
    let idle: &[u64] = include!("by_hash/idle_lds_reads.rs");
    for (hash, rule, guard) in [
        (0x2620_6188_6907_2a85, Rule::LanePairs, false),
        (0xeb9a_057a_81d1_8c42, Rule::WaveWide, true),
    ] {
        let found = whole.iter().find(|e| e.0 == hash).map(|e| e.1);
        assert_eq!(found, Some(rule), "{hash:016x}");
        assert_eq!(idle.contains(&hash), guard, "{hash:016x}");
    }
}

#[test]
fn reflection_prepasses_keep_wave_exchange_and_guard_idle_reads() {
    use super::by_hash::Rule;
    let whole: &[(u64, Rule)] = include!("by_hash/whole.rs");
    let idle: &[u64] = include!("by_hash/idle_lds_reads.rs");
    let prepasses = [
        0xfd83_93c7_f4e0_e3da, // CS_RayPrePass_Opaque
        0x7168_dd78_1ca7_efb9, // CS_RayPrePass_Opaque_SSR
        0xd2b1_69b8_2f67_ec5b, // CS_RayPrePass_Alpha
        0xedb8_e662_37fc_38e6, // CS_RayPrePass_Alpha_SSR
        0x0494_59e0_c78e_0d50, // CS_RayPrePass_Water
        0x1127_6d0c_8bbe_180a, // CS_RayPrePass_Water_SSR
    ];
    for hash in prepasses {
        let matches: Vec<_> = whole.iter().filter(|e| e.0 == hash).map(|e| e.1).collect();
        assert_eq!(matches, [Rule::WaveWide], "{hash:016x}");
        assert_eq!(idle.iter().filter(|&&v| v == hash).count(), 1, "{hash:016x}");
    }
    for hash in [0x3499_2f2b_65a7_89a5, 0x6735_3810_417f_6c19] {
        assert_eq!(idle.iter().filter(|&&v| v == hash).count(), 1);
    }
}

#[test]
fn shadow_mask_tiling_volumetric_and_ambient_sky_siblings_have_matching_rules() {
    use super::by_hash::Rule;
    let whole: &[(u64, Rule)] = include!("by_hash/whole.rs");
    let idle: &[u64] = include!("by_hash/idle_lds_reads.rs");
    let gone: &[u64] = include!("by_hash/stripped_gone.rs");

    for (hash, rule, in_idle, in_gone) in [
        // SampleHairScreenSpace siblings of CS_GenerateShadowMasks*
        (0x888a_f37a_584a_cf98, Some(Rule::WaveWide), true, false),
        (0x2889_c213_28c6_9e58, Some(Rule::WaveWide), true, false),
        // Tiling generator siblings of CS_Tiling_Generate_Opaque
        (0xa14c_1da4_be7b_9837, Some(Rule::ConsoleBranches), false, false),
        (0x5e7c_d6d3_557a_6c35, Some(Rule::ConsoleBranches), false, false),
        (0xac11_be2c_8599_804e, Some(Rule::ConsoleBranches), false, false),
        // Volumetric resolve & material tile classification
        (0x89ed_0b98_1f99_573c, Some(Rule::WaveWide), false, false),
        (0xbad0_1f53_f532_48e5, Some(Rule::WaveWide), true, false),
        // AmbientMapSkyClassified 64/128 siblings of 16/32
        (0x407d_9e8a_4dae_72e5, None, true, true),
        (0x504f_6fdf_9166_0520, None, true, true),
        // TemporalResolve1 siblings (idle LDS reads)
        (0x0ffd_3b91_1e35_e7d0, None, true, false),
        (0x6547_aeee_f562_cc81, None, true, false),
        (0xcdaa_46da_629c_a631, None, true, false),
    ] {
        let found: Vec<_> = whole.iter().filter(|e| e.0 == hash).map(|e| e.1).collect();
        let expected_whole: Vec<_> = rule.into_iter().collect();
        assert_eq!(found, expected_whole, "{hash:016x} whole.rs");
        assert_eq!(
            idle.iter().filter(|&&v| v == hash).count(),
            usize::from(in_idle),
            "{hash:016x} idle_lds_reads.rs"
        );
        assert_eq!(
            gone.iter().filter(|&&v| v == hash).count(),
            usize::from(in_gone),
            "{hash:016x} stripped_gone.rs"
        );
    }
}

/// On a Wave32 host, `LOCAL_WAVE_BODY` keeps cross-lane operations inside `[from, to)`
/// wave-local (no branch widening, no LDS exchange barriers), while blocks outside `[from, to)`
/// still widen and exchange across both host waves.
#[test]
fn local_wave_body_skips_widening_inside_range_and_preserves_epilogue_exchange() {
    use super::by_hash::{Lowering, enter_lowering};
    use super::lower::TEST_HOST_WAVE32;
    struct RestoreWave(Option<bool>);
    impl Drop for RestoreWave {
        fn drop(&mut self) {
            TEST_HOST_WAVE32.set(self.0);
        }
    }
    let _restore = RestoreWave(TEST_HOST_WAVE32.replace(Some(true)));

    // Mini-shader matching `CS_GenerateShadowMasks*`: a per-lane skip around an
    // inner `s_and_b64` + `s_bcnt1_i32_b64` mask read (block starting at 0x18).
    let words: Vec<u32> = vec![
        s_mov_b32(5, 0x80),
        s_load_dwordx4(8, 4)[0],
        s_load_dwordx4(8, 4)[1],
        // 0x0c: v_cmp_eq_u32 vcc, 0, v0
        0x7C00_0000 | 0xC2 << 17 | 128,
        // 0x10: s_and_saveexec_b64 s[20:21], vcc
        0xBE80_0000 | 20 << 16 | 0x24 << 8 | VCC_LO,
        // 0x14: s_cbranch_execz +3 (skips 0x18..0x24)
        0xBF80_0000 | 8 << 16 | 3,
        // 0x18: s_and_b64 s[22:23], vcc, exec
        0x8000_0000 | 0x0F << 23 | 22 << 16 | EXEC_LO << 8 | VCC_LO,
        // 0x1c: s_bcnt1_i32_b64 s24, s[22:23]
        0xBE80_0000 | 24 << 16 | 0x10 << 8 | 22,
        // 0x20: v_mov_b32 v0, s24
        0x7E00_0000 | 0x001 << 9 | 24,
        // 0x24: s_or_b64 exec, exec, s[20:21]
        0x8000_0000 | 0x11 << 23 | EXEC_LO << 16 | 20 << 8 | EXEC_LO,
        // 0x28: buffer_store_dword v0, off, s[8:11], 0
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | (8 >> 2) << 16,
        S_ENDPGM,
    ];
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 8,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [64, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
    let run = |range: Option<(usize, usize)>| {
        let _g = enter_lowering(Lowering { local_wave_body: range, ..Lowering::default() });
        let (form, _) = super::widen(&c, &native, &p, false).expect("widen");
        let shader = form.shader;
        if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        shader
    };

    // Baseline without `local_wave_body`: the per-lane skip around `s_bcnt1_i32_b64`
    // is widened and the two host waves exchange through LDS.
    let baseline = run(None);
    assert_eq!(super::WIDENED.get(), 1);

    // With `local_wave_body` covering the skipped block at 0x18: no branch is widened
    // and no cross-wave exchange LDS is needed.
    let local_all = run(Some((0x18, 0x24)));
    assert_eq!(super::WIDENED.get(), 0);
    assert_eq!(local_all.lds_meetings, [0, 0]);
    assert_ne!(local_all.dxil, baseline.dxil);

    // With `local_wave_body` ending right before block 0x18: the epilogue outside
    // `[from, to)` still widens and matches the full WaveWide baseline byte-for-byte.
    let epilogue_wide = run(Some((0x00, 0x18)));
    assert_eq!(super::WIDENED.get(), 1);
    assert_eq!(epilogue_wide.dxil, baseline.dxil);

    // On a Wave64 host (`exchange.is_none()`), `local_wave_body` is a complete no-op.
    TEST_HOST_WAVE32.set(Some(false));
    let w64_base = run(None);
    let w64_local = run(Some((0x18, 0x24)));
    assert_eq!(w64_base.dxil, w64_local.dxil);
}
