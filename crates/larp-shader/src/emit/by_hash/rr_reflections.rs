// RR-aware opaque specular reflection denoising patches (`emit::translate_rr_reflections`).
//
// Applied on top of the normal `CODE` rules (so Ultra GI 16x12 LDS cache, 4-pass tiling, and
// `s90` full/half-res coordinate shifts stay intact) when DLSS Ray Reconstruction upscales:
// - Full-res reflections (Ultra GI, `s90 == 0`): 0/3 game denoisers active — pure own-pixel
//   passthrough so Ray Reconstruction denoises raw 1-spp reflection rays without upstream blur
//   or temporal lag, while preserving hit-distance (`u32`) and both RGB9E5 + float4 outputs.
// - Half-res reflections (High GI, `s90 == 1`): 1 thin low-lag reconstruction layer — 2 spatial
//   taps (down from 10), max 4-frame history (down from 31) with alpha <= 0.65 (down from 0.98),
//   and 0 bilateral-blur passes.
&[
    // dce085c07b9414b6 (sr_denoising:CS_BilateralBlur_e877ef6e_Wrapped):
    // Replace `v_and_b32 v2, 4, v2` with `v_mov_b32 v2, 4` so every pixel takes the 0-tap
    // pure-copy path (identical to 6fad2980), preserving both RGB9E5 and float4 outputs.
    RrCode {
        code: Code {
            len: 2304,
            fnv: 0x6721_298c_9635_0f88,
            from: 0x0110,
            to: 0x0114,
            every_host: true,
            words: &[
                0x7E04_0284, // 0110 v_mov_b32 v2, 4
            ],
        },
        was: &[
            0x3604_0484, // 0110 v_and_b32 v2, 4, v2
        ],
    },
    // 71883e40620a567a (sr_denoising:CS_TemporalResolve2_Opaque_FrameStatistics_357e0818_Wrapped):
    // Program uses 79 SGPRs (s0..s78), so `s90` is free. `s46` is `round(screen_w / refl_w)`
    // (1 at Ultra GI full-res, 2 at High GI half-res), computed at 0x168..0x198.
    // Set `s90 = s46 - 1` (0 at full-res, 1 at half-res) where `s_waitcnt vmcnt(0)` sat.
    RrCode {
        code: Code {
            len: 8512,
            fnv: 0x425f_4f8e_ab8c_7578,
            from: 0x0260,
            to: 0x0264,
            every_host: true,
            words: &[
                0x81DA_812E, // 0260 s_sub_i32 s90, s46, 1
            ],
        },
        was: &[
            0xBF8C_0070, // 0260 s_waitcnt vmcnt(0)
        ],
    },
    // Cap half-res temporal history count to 4 frames (down from 31).
    RrCode {
        code: Code {
            len: 8512,
            fnv: 0x425f_4f8e_ab8c_7578,
            from: 0x1bb8,
            to: 0x1bbc,
            every_host: true,
            words: &[
                0x830C_8404, // 1bb8 s_min_i32 s12, s4, 4
            ],
        },
        was: &[
            0x830C_9F04, // 1bb8 s_min_i32 s12, s4, 31
        ],
    },
    // Cap half-res temporal blend alpha to 0.65 (down from 0.98).
    RrCode {
        code: Code {
            len: 8512,
            fnv: 0x425f_4f8e_ab8c_7578,
            from: 0x1c74,
            to: 0x1c78,
            every_host: true,
            words: &[
                0x3F26_6666, // 1c74 literal 0.65f
            ],
        },
        was: &[
            0x3F7A_E148, // 1c74 literal 0.98f
        ],
    },
    // At full-res (`s90 == 0`), force temporal blend weight `v7 = 0.0f` for pure own-pixel
    // passthrough; at half-res (`s90 == 1`), keep `v7 = v21` (<= 0.65f). Uses VOP1/VOP2 only so
    // `SCC` is untouched for the `s_cbranch_scc1` immediately after at 0x1c8c.
    RrCode {
        code: Code {
            len: 8512,
            fnv: 0x425f_4f8e_ab8c_7578,
            from: 0x1c84,
            to: 0x1c8c,
            every_host: true,
            words: &[
                0x7E0E_0C5A, // 1c84 v_cvt_f32_u32 v7, s90
                0x0E0E_0F15, // 1c88 v_mul_legacy_f32 v7, v21, v7
            ],
        },
        was: &[
            0x200E_2AFF, // 1c84 v_max_f32 v7, 0.25, v21
            0x3E80_0000, // 1c88 literal 0.25f
        ],
    },
    // Flag 0 bilateral-blur tiles so `dce085c0` gets zero blur work.
    RrCode {
        code: Code {
            len: 8512,
            fnv: 0x425f_4f8e_ab8c_7578,
            from: 0x1f98,
            to: 0x1f9c,
            every_host: true,
            words: &[
                0x7E02_0280, // 1f98 v_mov_b32 v1, 0
            ],
        },
        was: &[
            0x7E02_0281, // 1f98 v_mov_b32 v1, 1
        ],
    },
    // 63381c3250b287fa (sr_denoising:CS_SpatialFilter_Std_be0b86ce_Wrapped):
    // `s90` is set at 0xcc by `CODE` (`2 - s6`: 0 at full-res, 1 at half-res).
    // Set Loop 1 tap count `v41 = 2.0 * s90`: 0 taps at full-res (skips anisotropic disc blur
    // while still writing `u32` hit-distance/vector), 2 taps at half-res.
    RrCode {
        code: Code {
            len: 5504,
            fnv: 0x5760_82ff_a6c8_171c,
            from: 0x06e8,
            to: 0x06f0,
            every_host: true,
            words: &[
                0x7E52_0C5A, // 06e8 v_cvt_f32_u32 v41, s90
                0x0652_5329, // 06ec v_add_f32 v41, v41, v41
            ],
        },
        was: &[
            0xD54B_0029, // 06e8 v_fma_f32 v41, v41, v31, 2.0
            0x03D2_3F29,
        ],
    },
    // ff6fdf23ce0b9048 (sr_denoising:CS_SpatialFilter_be0b86ce_Wrapped):
    // Same as `63381c3250b287fa` for the full spatial filter: `v18 = 2.0 * s90`
    // (0 taps at full-res, 2 taps at half-res).
    RrCode {
        code: Code {
            len: 14336,
            fnv: 0x0af3_8db4_05c5_9ec3,
            from: 0x264c,
            to: 0x2654,
            every_host: true,
            words: &[
                0x7E24_0C5A, // 264c v_cvt_f32_u32 v18, s90
                0x0624_2512, // 2650 v_add_f32 v18, v18, v18
            ],
        },
        was: &[
            0xD54B_0012, // 264c v_fma_f32 v18, v23, v18, 2.0
            0x03D2_2517,
        ],
    },
]
