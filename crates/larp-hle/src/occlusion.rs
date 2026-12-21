//! The title's software occlusion pass with AVX-512, or AVX2 and FMA.
//!
//! The title draws its occluders on the CPU into a small depth picture of 128
//! by 72 (12 tiles of 32 by 24, four samples a pixel) and tests what it may
//! cull against it. Its code for that is written for the console's CPU: 128
//! and 256 bits wide and spilling most of its registers. Four functions are
//! replaced, with the same arithmetic in the same order, so every byte they
//! write is the byte the title would have written (but for a NaN's sign, which
//! Rust leaves open and no comparison sees):
//!
//! - [`MESH`]: transforms a mesh's vertices and bins its triangles;
//! - [`TRIANGLE`]: sets one triangle up and puts it on the tiles' lists;
//! - [`SMALL`]: draws a tile's triangles of at most 4 by 4 pixels;
//! - [`LARGE`]: draws a tile's other triangles.
//!
//! A mesh that needs clipping at the near plane stays with the title's code,
//! which calls [`TRIANGLE`] for each piece.
//!
//! `the_titles_code_writes_the_same` runs the title's own functions beside
//! ours over random input and compares the results bit by bit.
//!
//! `LARP_OCCLUSION_AVX512=0` keeps the title's code.
//!
//! Adapted from larp-more-better v0.8.1 (GPL-3.0-or-later,
//! <https://github.com/larp-more-better/larp-more-better>),
//! `crates/larp-recomp/src/occlusion.rs`.

use std::arch::x86_64::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Transforms a mesh's vertices and bins its triangles.
const MESH: usize = 0x4de_9760;
/// Sets one triangle up and bins it.
const TRIANGLE: usize = 0x4de_98b0;
/// Draws a tile's small triangles.
const SMALL: usize = 0x528_36e0;
/// Draws a tile's large triangles.
const LARGE: usize = 0x528_3bf0;
/// The title's own way with a mesh that crosses the near plane.
const CLIPPED: usize = 0x4de_a190;

const MESH_ENTRY: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0xb8, 0x78, 0x10, 0x00, 0x00,
];
const TRIANGLE_ENTRY: &[u8] = &[
    0x56, 0x57, 0x48, 0x81, 0xec, 0x38, 0x01, 0x00, 0x00, 0xc5, 0x78, 0x29, 0xbc, 0x24, 0x20, 0x01, 0x00, 0x00,
];
const SMALL_ENTRY: &[u8] = &[
    0x56, 0x48, 0x81, 0xec, 0xd0, 0x01, 0x00, 0x00, 0xc5, 0x78, 0x29, 0xbc, 0x24, 0xc0, 0x01, 0x00, 0x00,
];
const LARGE_ENTRY: &[u8] = &[
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xec, 0x18, 0x07, 0x00,
    0x00,
];

static IMAGE: AtomicUsize = AtomicUsize::new(0);

type MeshFn = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, u8);
type TriangleFn = unsafe extern "win64" fn(
    *mut u8,
    *const [f32; 4],
    *const [f32; 4],
    *const [f32; 4],
    *mut u8,
    i32,
    i32,
) -> u64;
type SmallFn = unsafe extern "win64" fn(*const u16, u32, *const u8, *mut f32, *const [f32; 4]);
type LargeFn = unsafe extern "win64" fn(*const u16, i32, *const u8, *mut f32, *const [f32; 4]);
type ClippedFn = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, *mut u8, i32) -> i32;

/// The four functions for one instruction set.
#[derive(Clone, Copy)]
struct Set {
    name: &'static str,
    mesh: MeshFn,
    triangle: TriangleFn,
    small: SmallFn,
    large: LargeFn,
}

const AVX512: Set =
    Set { name: "AVX-512", mesh: mesh_avx512, triangle: triangle_avx512, small: small_avx512, large: large_avx512 };
const AVX2: Set = Set { name: "AVX2", mesh: mesh_avx2, triangle: triangle_avx2, small: small_avx2, large: large_avx2 };

/// What this CPU runs, best first.
fn sets() -> impl Iterator<Item = Set> {
    let avx512 = is_x86_feature_detected!("avx512f");
    let avx2 = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma");
    [(avx512, AVX512), (avx2, AVX2)].into_iter().filter_map(|(has, set)| has.then_some(set))
}

/// Replace the four functions of build 1.0.2.1, before the title's threads
/// start.
pub fn install_for(blake3_hex: &str, base: usize) {
    if blake3_hex != crate::native_actions::BUILD {
        return;
    }
    let Some(set) = sets().next() else {
        tracing::info!("occlusion: this CPU has no AVX2, the title's code stays");
        return;
    };
    IMAGE.store(base, Relaxed);
    let functions = [
        (LARGE, LARGE_ENTRY, set.large as usize),
        (SMALL, SMALL_ENTRY, set.small as usize),
        (TRIANGLE, TRIANGLE_ENTRY, set.triangle as usize),
        (MESH, MESH_ENTRY, set.mesh as usize),
    ];
    // Each works beside the title's versions of the others, so one that
    // cannot be replaced takes nothing from the rest.
    let mut replaced = 0;
    for (rva, entry, ours) in functions {
        // SAFETY: the mapped image of the build the addresses are of, before
        // its threads run; `replace` checks the bytes, and ours has the
        // signature of the function it stands in for.
        match unsafe { larp_loader::replace(base + rva, entry, ours) } {
            Ok(()) => replaced += 1,
            Err(e) => tracing::warn!("occlusion: {rva:#x} keeps the title's code: {e}"),
        }
    }
    tracing::info!("occlusion: {replaced} of 4 functions run with {}", set.name);
}

/// A transformed vertex.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct AlignedVec4([f32; 4]);

// The occlusion graph's fields, from the two binning functions.
const GRAPH_COUNTS_LARGE_OFF: usize = 0x00;
const GRAPH_COUNTS_SMALL_OFF: usize = 0x30;
const GRAPH_MATRIX_OFF: usize = 0x60;
const GRAPH_Z_THRESH_OFF: usize = 0xf0;
const GRAPH_FLAGS_OFF: usize = 0xf4;
const GRAPH_TRI_COUNT_OFF: usize = 0xf8;
const GRAPH_TILE_LISTS_OFF: usize = 0xfc;
const GRAPH_TILE_STRIDE: usize = 0xe00;
const GRAPH_TRI_BUFFER_OFF: usize = 0xa900;
const MAX_BATCH_TRIS: i32 = 0x700;

/// The title's reciprocal, an estimate and two Newton-Raphson steps:
/// ```text
/// r0 = vrcpps(x)
/// e0 = r0 * x - 1.0
/// r1 = -(e0 * r0) + r0
/// e1 = x * r1 - 1.0
/// r2 = -(e1 * r1) + r1
/// ```
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn rcp_nr2_ps(x: __m128, one: __m128) -> __m128 {
    let r0 = _mm_rcp_ps(x);
    let e0 = _mm_fmsub_ps(r0, x, one);
    let r1 = _mm_fnmadd_ps(e0, r0, r0);
    let e1 = _mm_fmsub_ps(x, r1, one);
    _mm_fnmadd_ps(e1, r1, r1)
}

/// Transforms a mesh's vertices, four at a time. The reciprocals of `w` keep
/// the title's 12-bit estimate and its two Newton-Raphson steps: a better one
/// would give other bits.
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn transform_vertices(
    mat_ptr: *const u8,
    verts_in: *const [f32; 4],
    verts_out: *mut AlignedVec4,
    vert_count: i32,
) {
    if vert_count <= 0 {
        return;
    }
    let count = vert_count as usize;
    let r0 = unsafe { _mm_loadu_ps(mat_ptr.cast()) };
    let r1 = unsafe { _mm_loadu_ps(mat_ptr.add(0x10).cast()) };
    let r2 = unsafe { _mm_loadu_ps(mat_ptr.add(0x20).cast()) };
    let r3 = unsafe { _mm_loadu_ps(mat_ptr.add(0x30).cast()) };
    let z_scale = unsafe { _mm_broadcast_ss(&*(mat_ptr.add(0x6c) as *const f32)) };
    let one = _mm_set1_ps(1.0);

    let mut i = 0usize;
    while i + 4 <= count {
        let p0 = unsafe {
            let vp = verts_in.add(i) as *const f32;
            let x = _mm_broadcast_ss(&*vp);
            let y = _mm_broadcast_ss(&*vp.add(1));
            let z = _mm_broadcast_ss(&*vp.add(2));
            _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
        };
        let p1 = unsafe {
            let vp = verts_in.add(i + 1) as *const f32;
            let x = _mm_broadcast_ss(&*vp);
            let y = _mm_broadcast_ss(&*vp.add(1));
            let z = _mm_broadcast_ss(&*vp.add(2));
            _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
        };
        let p2 = unsafe {
            let vp = verts_in.add(i + 2) as *const f32;
            let x = _mm_broadcast_ss(&*vp);
            let y = _mm_broadcast_ss(&*vp.add(1));
            let z = _mm_broadcast_ss(&*vp.add(2));
            _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
        };
        let p3 = unsafe {
            let vp = verts_in.add(i + 3) as *const f32;
            let x = _mm_broadcast_ss(&*vp);
            let y = _mm_broadcast_ss(&*vp.add(1));
            let z = _mm_broadcast_ss(&*vp.add(2));
            _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)))
        };

        // Pack [p0.w, p1.w, p2.w, p3.w] into one XMM for a single 4-lane vrcpps + 2x NR.
        let w01 = _mm_unpackhi_ps(p0, p1); // [p0.z, p1.z, p0.w, p1.w]
        let w23 = _mm_unpackhi_ps(p2, p3); // [p2.z, p3.z, p2.w, p3.w]
        let ws = _mm_movehl_ps(w23, w01);  // [p0.w, p1.w, p2.w, p3.w]
        let inv_ws = unsafe { rcp_nr2_ps(ws, one) };

        let iw0 = _mm_shuffle_ps::<0x00>(inv_ws, inv_ws);
        let iw1 = _mm_shuffle_ps::<0x55>(inv_ws, inv_ws);
        let iw2 = _mm_shuffle_ps::<0xaa>(inv_ws, inv_ws);
        let iw3 = _mm_shuffle_ps::<0xff>(inv_ws, inv_ws);

        let o0 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw0, p0), _mm_mul_ps(p0, z_scale));
        let o1 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw1, p1), _mm_mul_ps(p1, z_scale));
        let o2 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw2, p2), _mm_mul_ps(p2, z_scale));
        let o3 = _mm_blend_ps::<0x04>(_mm_mul_ps(iw3, p3), _mm_mul_ps(p3, z_scale));

        unsafe {
            _mm_store_ps(verts_out.add(i).cast(), o0);
            _mm_store_ps(verts_out.add(i + 1).cast(), o1);
            _mm_store_ps(verts_out.add(i + 2).cast(), o2);
            _mm_store_ps(verts_out.add(i + 3).cast(), o3);
        }
        i += 4;
    }

    while i < count {
        unsafe {
            let vp = verts_in.add(i) as *const f32;
            let x = _mm_broadcast_ss(&*vp);
            let y = _mm_broadcast_ss(&*vp.add(1));
            let z = _mm_broadcast_ss(&*vp.add(2));
            let p = _mm_fmadd_ps(z, r2, _mm_fmadd_ps(y, r1, _mm_fmadd_ps(x, r0, r3)));
            let w = _mm_shuffle_ps::<0xff>(p, p);
            let inv_w = rcp_nr2_ps(w, one);
            let out = _mm_blend_ps::<0x04>(_mm_mul_ps(inv_w, p), _mm_mul_ps(p, z_scale));
            _mm_store_ps(verts_out.add(i).cast(), out);
        }
        i += 1;
    }
}

/// Whether a triangle of at most 2 by 2 pixels covers a sample, as the title's
/// 0x4de9f00 answers.
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn has_pixel_coverage_avx2(c: __m128, a: __m128, b: __m128, bbox: __m128) -> bool {
    let two = _mm_set1_ps(2.0);
    // A larger box is taken to cover one.
    let diff = _mm_sub_ps(_mm_shuffle_ps::<0xfe>(bbox, bbox), bbox);
    let cmp = _mm_cmp_ps::<_CMP_LE_OS>(diff, two);
    if (!_mm_movemask_ps(cmp) & 3) != 0 {
        return true;
    }

    let sub_y = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
    let sub_x = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
    let sign = _mm_set1_ps(-0.0);
    let sign256 = _mm256_set1_ps(-0.0);

    let a0 = _mm_shuffle_ps::<0x00>(a, a);
    let a1 = _mm_shuffle_ps::<0x55>(a, a);
    let a2 = _mm_shuffle_ps::<0xaa>(a, a);
    let b0 = _mm_shuffle_ps::<0x00>(b, b);
    let b1 = _mm_shuffle_ps::<0x55>(b, b);
    let b2 = _mm_shuffle_ps::<0xaa>(b, b);

    let off0_128 = _mm_fnmadd_ps(sub_x, b0, _mm_mul_ps(a0, sub_y));
    let off1_128 = _mm_fnmadd_ps(sub_x, b1, _mm_mul_ps(a1, sub_y));
    let off2_128 = _mm_fnmadd_ps(sub_x, b2, _mm_mul_ps(a2, sub_y));

    let mut off0 = _mm256_set_m128(off0_128, off0_128);
    let mut off1 = _mm256_set_m128(off1_128, off1_128);
    let mut off2 = _mm256_set_m128(off2_128, off2_128);

    let neg_b_128 = _mm_xor_ps(b, sign);
    let neg_b = _mm256_set_m128(neg_b_128, neg_b_128);

    let bx = _mm_shuffle_ps::<0x00>(bbox, bbox);
    let by = _mm_shuffle_ps::<0xaa>(bbox, bbox);
    let base_128 = _mm_fnmadd_ps(b, bx, _mm_fmadd_ps(by, a, c));
    let base = _mm256_set_m128(base_128, base_128);
    let q01 = _mm256_fmadd_ps(neg_b, _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0), base);

    let e0 = _mm256_shuffle_ps::<0x00>(q01, q01);
    let e1 = _mm256_shuffle_ps::<0x55>(q01, q01);
    let e2 = _mm256_shuffle_ps::<0xaa>(q01, q01);

    // Row 0
    let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off0, sign256), e0);
    let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off1, sign256), e1);
    let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_xor_ps(off2, sign256), e2);
    if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
        return true;
    }

    let neg_a = _mm_xor_ps(a, sign);
    let da0 = _mm256_broadcastss_ps(neg_a);
    let da1 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(neg_a, neg_a));
    let da2 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(neg_a, neg_a));

    // Row 1
    off0 = _mm256_sub_ps(da0, off0);
    off1 = _mm256_sub_ps(da1, off1);
    off2 = _mm256_sub_ps(da2, off2);
    let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
    let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
    let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
    if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
        return true;
    }

    // Row 2
    off0 = _mm256_add_ps(off0, da0);
    off1 = _mm256_add_ps(off1, da1);
    off2 = _mm256_add_ps(off2, da2);
    let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
    let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
    let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
    if _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0 {
        return true;
    }

    // Row 3
    off0 = _mm256_add_ps(off0, da0);
    off1 = _mm256_add_ps(off1, da1);
    off2 = _mm256_add_ps(off2, da2);
    let m0 = _mm256_cmp_ps::<_CMP_LT_OS>(off0, e0);
    let m1 = _mm256_cmp_ps::<_CMP_LT_OS>(off1, e1);
    let m2 = _mm256_cmp_ps::<_CMP_LT_OS>(off2, e2);
    _mm256_testz_ps(_mm256_and_ps(m1, m2), m0) == 0
}

/// [`has_pixel_coverage_avx2`], two rows of samples at a time.
#[target_feature(enable = "avx512f")]
#[inline]
unsafe fn has_pixel_coverage_avx512(c: __m128, a: __m128, b: __m128, bbox: __m128) -> bool {
    let two = _mm_set1_ps(2.0);
    let diff = _mm_sub_ps(_mm_shuffle_ps::<0xfe>(bbox, bbox), bbox);
    let cmp = _mm_cmp_ps::<_CMP_LE_OS>(diff, two);
    if (!_mm_movemask_ps(cmp) & 3) != 0 {
        return true;
    }

    let sub_y = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
    let sub_x = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
    let sign = _mm_set1_ps(-0.0);

    let a0 = _mm_shuffle_ps::<0x00>(a, a);
    let a1 = _mm_shuffle_ps::<0x55>(a, a);
    let a2 = _mm_shuffle_ps::<0xaa>(a, a);
    let b0 = _mm_shuffle_ps::<0x00>(b, b);
    let b1 = _mm_shuffle_ps::<0x55>(b, b);
    let b2 = _mm_shuffle_ps::<0xaa>(b, b);

    let off0 = _mm_fnmadd_ps(sub_x, b0, _mm_mul_ps(a0, sub_y));
    let off1 = _mm_fnmadd_ps(sub_x, b1, _mm_mul_ps(a1, sub_y));
    let off2 = _mm_fnmadd_ps(sub_x, b2, _mm_mul_ps(a2, sub_y));

    let neg_b = _mm_xor_ps(b, sign);
    let bx = _mm_shuffle_ps::<0x00>(bbox, bbox);
    let by = _mm_shuffle_ps::<0xaa>(bbox, bbox);
    let base = _mm_fnmadd_ps(b, bx, _mm_fmadd_ps(by, a, c));

    // q01 repeated in low 8 and high 8 lanes: [q0, q1, q0, q1] -> 16 samples = 2 rows x 2 quads.
    let z_base = _mm512_broadcast_f32x4(base);
    let z_neg_b = _mm512_broadcast_f32x4(neg_b);
    let z_q = _mm512_fmadd_ps(
        z_neg_b,
        _mm512_set_ps(
            1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0,
            1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0,
        ),
        z_base,
    );
    let e0 = _mm512_permute_ps::<0x00>(z_q);
    let e1 = _mm512_permute_ps::<0x55>(z_q);
    let e2 = _mm512_permute_ps::<0xaa>(z_q);

    let neg_a = _mm_xor_ps(a, sign);
    let da0 = _mm_shuffle_ps::<0x00>(neg_a, neg_a);
    let da1 = _mm_shuffle_ps::<0x55>(neg_a, neg_a);
    let da2 = _mm_shuffle_ps::<0xaa>(neg_a, neg_a);

    // Pack row 0 (lanes 0..7) and row 1 (lanes 8..15).
    let r0_0 = _mm_xor_ps(off0, sign);
    let r0_1 = _mm_xor_ps(off1, sign);
    let r0_2 = _mm_xor_ps(off2, sign);
    let r1_0 = _mm_sub_ps(da0, off0);
    let r1_1 = _mm_sub_ps(da1, off1);
    let r1_2 = _mm_sub_ps(da2, off2);

    let t0_01 = unsafe { pack_two_rows_512(r0_0, r1_0) };
    let t1_01 = unsafe { pack_two_rows_512(r0_1, r1_1) };
    let t2_01 = unsafe { pack_two_rows_512(r0_2, r1_2) };

    let k01 = _mm512_cmp_ps_mask::<_CMP_LT_OS>(t0_01, e0);
    let k01 = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k01, t1_01, e1);
    let k01 = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k01, t2_01, e2);
    if k01 != 0 {
        return true;
    }

    // Pack row 2 (lanes 0..7) and row 3 (lanes 8..15).
    let r2_0 = _mm_add_ps(r1_0, da0);
    let r2_1 = _mm_add_ps(r1_1, da1);
    let r2_2 = _mm_add_ps(r1_2, da2);
    let r3_0 = _mm_add_ps(r2_0, da0);
    let r3_1 = _mm_add_ps(r2_1, da1);
    let r3_2 = _mm_add_ps(r2_2, da2);

    let t0_23 = unsafe { pack_two_rows_512(r2_0, r3_0) };
    let t1_23 = unsafe { pack_two_rows_512(r2_1, r3_1) };
    let t2_23 = unsafe { pack_two_rows_512(r2_2, r3_2) };

    let k23 = _mm512_cmp_ps_mask::<_CMP_LT_OS>(t0_23, e0);
    let k23 = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k23, t1_23, e1);
    let k23 = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k23, t2_23, e2);
    k23 != 0
}

/// Builds `[a, a, b, b]` (16 floats) from two 128-bit quads using `avx512f` only.
#[target_feature(enable = "avx512f")]
#[inline]
unsafe fn pack_two_rows_512(a: __m128, b: __m128) -> __m512 {
    let z = _mm512_broadcast_f32x4(a);
    let z = _mm512_insertf32x4::<2>(z, b);
    _mm512_insertf32x4::<3>(z, b)
}

/// [`TRIANGLE`]'s body, for a `__m128` a vertex.
macro_rules! setup_and_bin_triangle_avx2 {
    ($graph:expr, $v0:expr, $v1:expr, $v2:expr, $tri_out_base:expr, $local_tri_idx:expr, $base_tri_idx:expr) => {{
        let graph: *mut u8 = $graph;
        let v0: __m128 = $v0;
        let v1: __m128 = $v1;
        let v2: __m128 = $v2;
        let tri_out_base: *mut u8 = $tri_out_base;
        let local_tri_idx: i32 = $local_tri_idx;
        let base_tri_idx: i32 = $base_tri_idx;
        'bin: {
    let zero = _mm_setzero_ps();
    let t0 = _mm_unpacklo_ps(v0, v2);   // [x0, x2, y0, y2]
    let t1 = _mm_unpacklo_ps(v1, zero); // [x1,  0, y1,  0]
    let xs = _mm_unpacklo_ps(t0, t1);   // [x0, x1, x2,  0]
    let ys = _mm_unpackhi_ps(t0, t1);   // [y0, y1, y2,  0]

    let dx = _mm_sub_ps(xs, _mm_shuffle_ps::<0xc9>(xs, xs)); // [x0-x1, x1-x2, x2-x0, 0]
    let dy = _mm_sub_ps(ys, _mm_shuffle_ps::<0xc9>(ys, ys)); // [y0-y1, y1-y2, y2-y0, 0]

    let dy0 = _mm_shuffle_ps::<0x00>(dy, dy);
    let dx2 = _mm_shuffle_ps::<0xaa>(dx, dx);
    let dy2 = _mm_shuffle_ps::<0xaa>(dy, dy);
    let dx0 = _mm_shuffle_ps::<0x00>(dx, dx);
    // area = (x0-x1)*(y2-y0) - (y0-y1)*(x2-x0)
    let area = _mm_fmsub_ps(dx0, dy2, _mm_mul_ps(dy0, dx2));
    let area_nle = _mm_cmp_ps::<_CMP_NLE_US>(area, zero);
    if _mm_testz_ps(area_nle, area_nle) != 0 {
        break 'bin 0u64;
    }

    let flags = unsafe { (graph.add(GRAPH_FLAGS_OFF) as *const u32).read() };
    let vmin = _mm_min_ps(_mm_min_ps(v0, v1), v2);
    let floor_min = _mm_round_ps::<0x01>(vmin);
    let vmax = _mm_max_ps(_mm_max_ps(v0, v1), v2);
    let extent = _mm_sub_ps(vmax, floor_min);
    let size_v = _mm_max_ss(extent, _mm_movehdup_ps(extent));
    let size = _mm_cvtss_f32(size_v);

    // Written so that a NaN is not small, as in the title.
    let is_small = 4.0_f32 >= size;

    let is_tiny = 2.0_f32 >= size;
    if is_tiny {
        if flags & 1 != 0 {
            let z_thresh = unsafe { (graph.add(GRAPH_Z_THRESH_OFF) as *const f32).read() };
            let z0 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v0), _mm_castps_pd(v0))));
            let z1 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v1), _mm_castps_pd(v1))));
            let z2 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v2), _mm_castps_pd(v2))));
            if z0 > z_thresh && z1 > z_thresh && z2 > z_thresh {
                break 'bin 0u64;
            }
        }
        if flags & 2 != 0 {
            let half = _mm_set1_ps(0.5);
            let r0 = _mm_round_ps::<0x03>(_mm_add_ps(half, v0));
            let r1 = _mm_round_ps::<0x03>(_mm_add_ps(v1, half));
            if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r0, r1)) & 3) == 0 {
                let r2 = _mm_round_ps::<0x03>(_mm_add_ps(half, v2));
                if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r2, r1)) & 3) == 0 {
                    break 'bin 0u64;
                }
            }
        }
    }

    let one = _mm_set1_ps(1.0);
    let sign = _mm_set1_ps(-0.0);

    // Collect [z0, z1, z2, 0] and compute 1/z as the title does.
    let zs = _mm_unpacklo_ps(_mm_unpackhi_ps(v0, v2), _mm_unpackhi_ps(v1, zero));
    let inv_z = unsafe { rcp_nr2_ps(zs, one) };

    let dz = _mm_sub_ps(inv_z, _mm_shuffle_ps::<0xc9>(inv_z, inv_z));
    let dz0 = _mm_shuffle_ps::<0x00>(dz, dz);
    let dz2 = _mm_shuffle_ps::<0xaa>(dz, dz);

    let num_x = _mm_fmsub_ps(dy0, dz2, _mm_mul_ps(dy2, dz0));
    let num_y = _mm_fmsub_ps(dx2, dz0, _mm_mul_ps(dz2, dx0));

    let inv_area = unsafe { rcp_nr2_ps(area, one) };
    let dz_dx = _mm_mul_ps(inv_area, num_x);
    let dz_dy = _mm_mul_ps(inv_area, num_y);

    let v0x = _mm_shuffle_ps::<0x00>(v0, v0);
    let v0y = _mm_shuffle_ps::<0x55>(v0, v0);
    let z_base = _mm_fmadd_ps(
        dz_dy,
        v0y,
        _mm_fmadd_ps(dz_dx, v0x, _mm_shuffle_ps::<0x00>(inv_z, inv_z)),
    );

    let edge_c = _mm_fnmadd_ps(ys, dx, _mm_mul_ps(dy, xs));

    let tri_c = _mm_insert_ps::<0x30>(edge_c, z_base);
    let neg_dz_dy = _mm_xor_ps(sign, _mm_shuffle_ps::<0x00>(dz_dy, dz_dy));
    let tri_a = _mm_blend_ps::<0x08>(dx, neg_dz_dy);
    let tri_b = _mm_insert_ps::<0x30>(dy, dz_dx);
    let tri_bbox = _mm_unpacklo_ps(floor_min, vmax);

    if is_tiny && (flags & 4 != 0) && !unsafe { has_pixel_coverage_avx2(tri_c, tri_a, tri_b, tri_bbox) } {
        break 'bin 0u64;
    }

    // 4x3 tile binning test
    let area_ok = _mm_cmp_ps::<_CMP_LT_OS>(_mm_xor_ps(area, sign), area);
    let step_raw = if is_small {
        _mm_castsi128_ps(_mm_set1_epi32(-1))
    } else {
        _mm_castsi128_ps(_mm_set1_epi32(1))
    };
    let step_vec = _mm_and_ps(area_ok, step_raw);

    let c32 = _mm_set1_ps(32.0);
    let c24 = _mm_set1_ps(24.0);
    let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(tri_b, zero), c32);
    let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(tri_a, zero), c24);
    let step_y24 = _mm_mul_ps(tri_a, c24);
    let base_e = _mm_fmsub_ps(tri_b, corner_x, _mm_mul_ps(tri_a, corner_y));

    let col_x_lo = _mm_set_ps(96.0, 64.0, 32.0, 0.0);
    let col_x_hi = _mm_set_ps(128.0, 96.0, 64.0, 32.0);

    let rhs_e0 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0x00>(tri_b, tri_b), _mm_shuffle_ps::<0x00>(tri_c, tri_c));
    let rhs_e1 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0x55>(tri_b, tri_b), _mm_shuffle_ps::<0x55>(tri_c, tri_c));
    let rhs_e2 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0xaa>(tri_b, tri_b), _mm_shuffle_ps::<0xaa>(tri_c, tri_c));

    let col_ok = _mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(col_x_lo, _mm_shuffle_ps::<0x00>(vmax, vmax)),
        _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(floor_min, floor_min), col_x_hi),
    );

    let min_y_s = _mm_movehdup_ps(floor_min);
    let max_y_s = _mm_movehdup_ps(vmax);

    // Row 0: y in [0, 24)
    let r0_s = _mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(24.0)),
        _mm_cmp_ps::<_CMP_LT_OS>(zero, max_y_s),
    );
    let r0_ok = _mm_shuffle_ps::<0x00>(r0_s, r0_s);
    let mask_r0 = _mm_and_ps(
        _mm_and_ps(
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(base_e, base_e), rhs_e0),
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(base_e, base_e), rhs_e1),
            ),
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(base_e, base_e), rhs_e2),
                col_ok,
            ),
        ),
        _mm_and_ps(r0_ok, step_vec),
    );

    // Row 1: y in [24, 48)
    let lhs1 = _mm_sub_ps(base_e, step_y24);
    let r1_s = _mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(48.0)),
        _mm_cmp_ps::<_CMP_LT_OS>(_mm_set_ss(24.0), max_y_s),
    );
    let r1_ok = _mm_shuffle_ps::<0x00>(r1_s, r1_s);
    let mask_r1 = _mm_and_ps(
        _mm_and_ps(
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(lhs1, lhs1), rhs_e0),
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(lhs1, lhs1), rhs_e1),
            ),
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(lhs1, lhs1), rhs_e2),
                col_ok,
            ),
        ),
        _mm_and_ps(r1_ok, step_vec),
    );

    // Row 2: y in [48, 72)
    let lhs2 = _mm_sub_ps(lhs1, step_y24);
    let r2_s = _mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(min_y_s, _mm_set_ss(72.0)),
        _mm_cmp_ps::<_CMP_LT_OS>(_mm_set_ss(48.0), max_y_s),
    );
    let r2_ok = _mm_shuffle_ps::<0x00>(r2_s, r2_s);
    let mask_r2 = _mm_and_ps(
        _mm_and_ps(
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(lhs2, lhs2), rhs_e0),
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x55>(lhs2, lhs2), rhs_e1),
            ),
            _mm_and_ps(
                _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0xaa>(lhs2, lhs2), rhs_e2),
                col_ok,
            ),
        ),
        _mm_and_ps(r2_ok, step_vec),
    );

    let any = _mm_or_ps(mask_r2, _mm_or_ps(mask_r1, mask_r0));
    if _mm_testz_si128(_mm_castps_si128(any), _mm_castps_si128(any)) != 0 {
        break 'bin 0u64;
    }

    // Write 64-byte triangle payload and update all 12 tile slots & counters.
    let dst = unsafe { tri_out_base.offset((local_tri_idx as isize) << 6) };
    unsafe {
        _mm_storeu_ps(dst.cast(), tri_c);
        _mm_storeu_ps(dst.add(0x10).cast(), tri_a);
        _mm_storeu_ps(dst.add(0x20).cast(), tri_b);
        _mm_storeu_ps(dst.add(0x30).cast(), tri_bbox);
    }

    let tri_id = local_tri_idx.wrapping_add(base_tri_idx) as u16;
    let counts_off = if is_small {
        GRAPH_COUNTS_SMALL_OFF
    } else {
        GRAPH_COUNTS_LARGE_OFF
    };
    let counts_ptr = unsafe { graph.add(counts_off) as *mut i32 };
    for t in 0..12usize {
        unsafe {
            let slot = counts_ptr.add(t).read() as isize;
            let list_base = graph.add(GRAPH_TILE_LISTS_OFF + t * GRAPH_TILE_STRIDE) as *mut u16;
            list_base.offset(slot).write(tri_id);
        }
    }
    unsafe {
        let c0 = _mm_loadu_si128(counts_ptr.cast());
        let c1 = _mm_loadu_si128(counts_ptr.add(4).cast());
        let c2 = _mm_loadu_si128(counts_ptr.add(8).cast());
        _mm_storeu_si128(counts_ptr.cast(), _mm_add_epi32(_mm_castps_si128(mask_r0), c0));
        _mm_storeu_si128(counts_ptr.add(4).cast(), _mm_add_epi32(_mm_castps_si128(mask_r1), c1));
        _mm_storeu_si128(counts_ptr.add(8).cast(), _mm_add_epi32(_mm_castps_si128(mask_r2), c2));
    }
    1u64
        }
    }};
}

/// [`setup_and_bin_triangle_avx2`] with all 12 tiles in one register.
macro_rules! setup_and_bin_triangle_avx512 {
    ($graph:expr, $v0:expr, $v1:expr, $v2:expr, $tri_out_base:expr, $local_tri_idx:expr, $base_tri_idx:expr) => {{
        let graph: *mut u8 = $graph;
        let v0: __m128 = $v0;
        let v1: __m128 = $v1;
        let v2: __m128 = $v2;
        let tri_out_base: *mut u8 = $tri_out_base;
        let local_tri_idx: i32 = $local_tri_idx;
        let base_tri_idx: i32 = $base_tri_idx;
        'bin: {
    let zero = _mm_setzero_ps();
    let t0 = _mm_unpacklo_ps(v0, v2);
    let t1 = _mm_unpacklo_ps(v1, zero);
    let xs = _mm_unpacklo_ps(t0, t1);
    let ys = _mm_unpackhi_ps(t0, t1);

    let dx = _mm_sub_ps(xs, _mm_shuffle_ps::<0xc9>(xs, xs));
    let dy = _mm_sub_ps(ys, _mm_shuffle_ps::<0xc9>(ys, ys));

    let dy0 = _mm_shuffle_ps::<0x00>(dy, dy);
    let dx2 = _mm_shuffle_ps::<0xaa>(dx, dx);
    let dy2 = _mm_shuffle_ps::<0xaa>(dy, dy);
    let dx0 = _mm_shuffle_ps::<0x00>(dx, dx);
    let area = _mm_fmsub_ps(dx0, dy2, _mm_mul_ps(dy0, dx2));
    let area_nle = _mm_cmp_ps::<_CMP_NLE_US>(area, zero);
    if _mm_testz_ps(area_nle, area_nle) != 0 {
        break 'bin 0u64;
    }

    let flags = unsafe { (graph.add(GRAPH_FLAGS_OFF) as *const u32).read() };
    let vmin = _mm_min_ps(_mm_min_ps(v0, v1), v2);
    let floor_min = _mm_round_ps::<0x01>(vmin);
    let vmax = _mm_max_ps(_mm_max_ps(v0, v1), v2);
    let extent = _mm_sub_ps(vmax, floor_min);
    let size_v = _mm_max_ss(extent, _mm_movehdup_ps(extent));
    let size = _mm_cvtss_f32(size_v);

    let is_small = 4.0_f32 >= size;
    let is_tiny = 2.0_f32 >= size;
    if is_tiny {
        if flags & 1 != 0 {
            let z_thresh = unsafe { (graph.add(GRAPH_Z_THRESH_OFF) as *const f32).read() };
            let z0 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v0), _mm_castps_pd(v0))));
            let z1 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v1), _mm_castps_pd(v1))));
            let z2 = _mm_cvtss_f32(_mm_castpd_ps(_mm_shuffle_pd::<1>(_mm_castps_pd(v2), _mm_castps_pd(v2))));
            if z0 > z_thresh && z1 > z_thresh && z2 > z_thresh {
                break 'bin 0u64;
            }
        }
        if flags & 2 != 0 {
            let half = _mm_set1_ps(0.5);
            let r0 = _mm_round_ps::<0x03>(_mm_add_ps(half, v0));
            let r1 = _mm_round_ps::<0x03>(_mm_add_ps(v1, half));
            if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r0, r1)) & 3) == 0 {
                let r2 = _mm_round_ps::<0x03>(_mm_add_ps(half, v2));
                if (!_mm_movemask_ps(_mm_cmp_ps::<_CMP_EQ_OQ>(r2, r1)) & 3) == 0 {
                    break 'bin 0u64;
                }
            }
        }
    }

    let one = _mm_set1_ps(1.0);
    let sign = _mm_set1_ps(-0.0);

    let zs = _mm_unpacklo_ps(_mm_unpackhi_ps(v0, v2), _mm_unpackhi_ps(v1, zero));
    let inv_z = unsafe { rcp_nr2_ps(zs, one) };

    let dz = _mm_sub_ps(inv_z, _mm_shuffle_ps::<0xc9>(inv_z, inv_z));
    let dz0 = _mm_shuffle_ps::<0x00>(dz, dz);
    let dz2 = _mm_shuffle_ps::<0xaa>(dz, dz);

    let num_x = _mm_fmsub_ps(dy0, dz2, _mm_mul_ps(dy2, dz0));
    let num_y = _mm_fmsub_ps(dx2, dz0, _mm_mul_ps(dz2, dx0));

    let inv_area = unsafe { rcp_nr2_ps(area, one) };
    let dz_dx = _mm_mul_ps(inv_area, num_x);
    let dz_dy = _mm_mul_ps(inv_area, num_y);

    let v0x = _mm_shuffle_ps::<0x00>(v0, v0);
    let v0y = _mm_shuffle_ps::<0x55>(v0, v0);
    let z_base = _mm_fmadd_ps(
        dz_dy,
        v0y,
        _mm_fmadd_ps(dz_dx, v0x, _mm_shuffle_ps::<0x00>(inv_z, inv_z)),
    );

    let edge_c = _mm_fnmadd_ps(ys, dx, _mm_mul_ps(dy, xs));

    let tri_c = _mm_insert_ps::<0x30>(edge_c, z_base);
    let neg_dz_dy = _mm_xor_ps(sign, _mm_shuffle_ps::<0x00>(dz_dy, dz_dy));
    let tri_a = _mm_blend_ps::<0x08>(dx, neg_dz_dy);
    let tri_b = _mm_insert_ps::<0x30>(dy, dz_dx);
    let tri_bbox = _mm_unpacklo_ps(floor_min, vmax);

    if is_tiny && (flags & 4 != 0) && !unsafe { has_pixel_coverage_avx512(tri_c, tri_a, tri_b, tri_bbox) } {
        break 'bin 0u64;
    }

    // Filter NaN / non-positive area.
    let area_f = _mm_cvtss_f32(area);
    if !(-area_f < area_f) {
        break 'bin 0u64;
    }

    // Single-ZMM 12-tile overlap test (3 rows x 4 cols in lanes 0..11, mask 0x0FFF).
    let c32 = _mm_set1_ps(32.0);
    let c24 = _mm_set1_ps(24.0);
    let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(tri_b, zero), c32);
    let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(tri_a, zero), c24);
    let step_y24 = _mm_mul_ps(tri_a, c24);
    let lhs0 = _mm_fmsub_ps(tri_b, corner_x, _mm_mul_ps(tri_a, corner_y));
    let lhs1 = _mm_sub_ps(lhs0, step_y24);
    let lhs2 = _mm_sub_ps(lhs1, step_y24);

    let col_x_lo = _mm_set_ps(96.0, 64.0, 32.0, 0.0);
    let col_x_hi = _mm_set_ps(128.0, 96.0, 64.0, 32.0);

    let rhs_e0_128 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0x00>(tri_b, tri_b), _mm_shuffle_ps::<0x00>(tri_c, tri_c));
    let rhs_e1_128 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0x55>(tri_b, tri_b), _mm_shuffle_ps::<0x55>(tri_c, tri_c));
    let rhs_e2_128 = _mm_fnmadd_ps(col_x_lo, _mm_shuffle_ps::<0xaa>(tri_b, tri_b), _mm_shuffle_ps::<0xaa>(tri_c, tri_c));

    let col_ok4 = (_mm_movemask_ps(_mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(col_x_lo, _mm_shuffle_ps::<0x00>(vmax, vmax)),
        _mm_cmp_ps::<_CMP_LT_OS>(_mm_shuffle_ps::<0x00>(floor_min, floor_min), col_x_hi),
    )) & 0x0f) as u16;
    let col_mask12 = col_ok4 | (col_ok4 << 4) | (col_ok4 << 8);

    let min_y_4 = _mm_shuffle_ps::<0x55>(floor_min, floor_min);
    let max_y_4 = _mm_shuffle_ps::<0x55>(vmax, vmax);
    let row_y_lo = _mm_set_ps(0.0, 48.0, 24.0, 0.0);
    let row_y_hi = _mm_set_ps(0.0, 72.0, 48.0, 24.0);
    let row_ok3 = _mm_movemask_ps(_mm_and_ps(
        _mm_cmp_ps::<_CMP_LT_OS>(min_y_4, row_y_hi),
        _mm_cmp_ps::<_CMP_LT_OS>(row_y_lo, max_y_4),
    )) & 0x07;
    let row_mask12 = (if row_ok3 & 1 != 0 { 0x000f_u16 } else { 0 })
        | (if row_ok3 & 2 != 0 { 0x00f0_u16 } else { 0 })
        | (if row_ok3 & 4 != 0 { 0x0f00_u16 } else { 0 });

    let bbox_mask12 = col_mask12 & row_mask12;
    if bbox_mask12 == 0 {
        break 'bin 0u64;
    }

    // Pack [lhs0, lhs1, lhs2, 0] into ZMM and broadcast each edge within its 128-bit row lane.
    let mut z_lhs = _mm512_broadcast_f32x4(lhs0);
    z_lhs = _mm512_insertf32x4::<1>(z_lhs, lhs1);
    z_lhs = _mm512_insertf32x4::<2>(z_lhs, lhs2);

    let k_tiles = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(
        bbox_mask12,
        _mm512_permute_ps::<0x00>(z_lhs),
        _mm512_broadcast_f32x4(rhs_e0_128),
    );
    let k_tiles = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(
        k_tiles,
        _mm512_permute_ps::<0x55>(z_lhs),
        _mm512_broadcast_f32x4(rhs_e1_128),
    );
    let k_tiles = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(
        k_tiles,
        _mm512_permute_ps::<0xaa>(z_lhs),
        _mm512_broadcast_f32x4(rhs_e2_128),
    );
    if k_tiles == 0 {
        break 'bin 0u64;
    }

    let dst = unsafe { tri_out_base.offset((local_tri_idx as isize) << 6) };
    unsafe {
        _mm_storeu_ps(dst.cast(), tri_c);
        _mm_storeu_ps(dst.add(0x10).cast(), tri_a);
        _mm_storeu_ps(dst.add(0x20).cast(), tri_b);
        _mm_storeu_ps(dst.add(0x30).cast(), tri_bbox);
    }

    let tri_id = local_tri_idx.wrapping_add(base_tri_idx) as u16;
    let counts_off = if is_small {
        GRAPH_COUNTS_SMALL_OFF
    } else {
        GRAPH_COUNTS_LARGE_OFF
    };
    let counts_ptr = unsafe { graph.add(counts_off) as *mut i32 };
    for t in 0..12usize {
        unsafe {
            let slot = counts_ptr.add(t).read() as isize;
            let list_base = graph.add(GRAPH_TILE_LISTS_OFF + t * GRAPH_TILE_STRIDE) as *mut u16;
            list_base.offset(slot).write(tri_id);
        }
    }

    let step = _mm512_set1_epi32(if is_small { -1 } else { 1 });
    unsafe {
        let cur = _mm512_maskz_loadu_epi32(0x0fff, counts_ptr.cast());
        let updated = _mm512_mask_add_epi32(cur, k_tiles, cur, step);
        _mm512_mask_storeu_epi32(counts_ptr.cast(), 0x0fff, updated);
    }
    1u64
        }
    }};
}


/// [`MESH`] and [`TRIANGLE`] for one instruction set.
macro_rules! binning {
    ($features:literal, $mesh:ident, $triangle:ident, $bin:ident) => {
        #[target_feature(enable = $features)]
        unsafe extern "win64" fn $mesh(
            graph: *mut u8,
            verts_in: *const [f32; 4],
            indices: *const u8,
            index_count: i32,
            vert_count: i32,
            clip_flag: u8,
        ) {
            // SAFETY: the title's graph.
            let count = unsafe { graph.add(GRAPH_TRI_COUNT_OFF).cast::<i32>() };
            // SAFETY: as above.
            let base_tri_idx = unsafe { count.read() };
            if base_tri_idx > 0x6fd {
                return;
            }
            // SAFETY: the graph has room for `MAX_BATCH_TRIS` triangles.
            let tri_out_base = unsafe { graph.add(GRAPH_TRI_BUFFER_OFF).offset((base_tri_idx as isize) << 6) };
            if clip_flag != 0 {
                // SAFETY: the title's function, with what its own caller
                // gives it.
                unsafe {
                    let clipped: ClippedFn = std::mem::transmute(IMAGE.load(Relaxed) + CLIPPED);
                    let added =
                        clipped(graph, verts_in, indices, index_count, vert_count, tri_out_base, base_tri_idx);
                    count.write(count.read().wrapping_add(added));
                }
                return;
            }
            // An index is a byte, so 256 vertices are all a mesh can use.
            let mut verts = std::mem::MaybeUninit::<[AlignedVec4; 256]>::uninit();
            let verts = verts.as_mut_ptr().cast::<AlignedVec4>();
            // SAFETY: `vert_count` vertices to read and room for 256.
            unsafe { transform_vertices(graph.add(GRAPH_MATRIX_OFF), verts_in, verts, vert_count.min(256)) };
            if index_count <= 0 {
                return;
            }
            let mut next = 3usize;
            let mut emitted = 0i32;
            loop {
                // SAFETY: the mesh's indices, each of a vertex it has.
                let [v0, v1, v2] =
                    [3, 2, 1].map(|back| unsafe { _mm_load_ps(verts.add(*indices.add(next - back) as usize).cast()) });
                emitted += $bin!(graph, v0, v1, v2, tri_out_base, emitted, base_tri_idx) as i32;
                next += 3;
                if next - 3 >= index_count as usize || emitted + base_tri_idx >= MAX_BATCH_TRIS {
                    break;
                }
            }
            // SAFETY: the title's graph.
            unsafe { count.write(count.read().wrapping_add(emitted)) };
        }

        #[target_feature(enable = $features)]
        unsafe extern "win64" fn $triangle(
            graph: *mut u8,
            v0: *const [f32; 4],
            v1: *const [f32; 4],
            v2: *const [f32; 4],
            tri_out_base: *mut u8,
            local_tri_idx: i32,
            base_tri_idx: i32,
        ) -> u64 {
            // SAFETY: the title's arguments, three vertices of 16 bytes.
            let (v0, v1, v2) =
                unsafe { (_mm_loadu_ps(v0.cast()), _mm_loadu_ps(v1.cast()), _mm_loadu_ps(v2.cast())) };
            $bin!(graph, v0, v1, v2, tri_out_base, local_tri_idx, base_tri_idx)
        }
    };
}

binning!("avx2,fma", mesh_avx2, triangle_avx2, setup_and_bin_triangle_avx2);
binning!("avx512f", mesh_avx512, triangle_avx512, setup_and_bin_triangle_avx512);

/// [`SMALL`] with AVX2.
#[target_feature(enable = "avx2,fma")]
unsafe extern "win64" fn small_avx2(
    tri_indices: *const u16,
    tri_count: u32,
    tri_data: *const u8,
    depth_tile: *mut f32,
    tile_origin: *const [f32; 4],
) {
    if tri_count == 0 {
        return;
    }
    let orig = unsafe { _mm_loadu_ps(tile_origin.cast()) };
    let tile_xy = _mm_permute_ps::<0x50>(orig); // [tx, tx, ty, ty]
    let tile_xy_max = _mm_add_ps(tile_xy, _mm_set_ps(20.0, 20.0, 28.0, 28.0));

    let sub_y = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
    let sub_x = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
    let sign = _mm_set1_ps(-0.0);
    let sign256 = _mm256_set1_ps(-0.0);
    let q01_mul = _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0);
    let q23_mul = _mm256_set_ps(3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0);

    for i in 0..(tri_count as usize) {
        let tri_idx = unsafe { tri_indices.add(i).read() as usize };
        let tp = unsafe { tri_data.add(tri_idx << 6) };

        let c = unsafe { _mm_loadu_ps(tp.cast()) };
        let a = unsafe { _mm_loadu_ps(tp.add(0x10).cast()) };
        let b = unsafe { _mm_loadu_ps(tp.add(0x20).cast()) };
        let bbox = unsafe { _mm_loadu_ps(tp.add(0x30).cast()) };

        let off0_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0x00>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0x00>(a, a)));
        let off1_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0x55>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0x55>(a, a)));
        let off2_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0xaa>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0xaa>(a, a)));
        let offz_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0xff>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0xff>(a, a)));

        let off0 = _mm256_set_m128(off0_128, off0_128);
        let off1 = _mm256_set_m128(off1_128, off1_128);
        let off2 = _mm256_set_m128(off2_128, off2_128);
        let offz = _mm256_set_m128(offz_128, offz_128);

        let clamped = _mm_min_ps(_mm_max_ps(bbox, tile_xy), tile_xy_max);
        let offs_i = _mm_cvttps_epi32(_mm_sub_ps(clamped, tile_xy));
        let x_off = _mm_cvtsi128_si32(offs_i) as isize;
        let y_off_shifted = (_mm_extract_epi32::<2>(offs_i).wrapping_shl(5)) as isize;
        let row0_ptr = unsafe { depth_tile.offset((x_off << 2) + (y_off_shifted << 2)) };

        let bx = _mm_shuffle_ps::<0x00>(clamped, clamped);
        let by = _mm_shuffle_ps::<0xaa>(clamped, clamped);
        let base_128 = _mm_fnmadd_ps(b, bx, _mm_fmadd_ps(by, a, c));
        let base = _mm256_set_m128(base_128, base_128);

        let neg_b_128 = _mm_xor_ps(sign, b);
        let neg_b = _mm256_set_m128(neg_b_128, neg_b_128);
        let q01 = _mm256_fmadd_ps(neg_b, q01_mul, base);
        let q23 = _mm256_fmadd_ps(neg_b, q23_mul, base);

        let e0_lo = _mm256_shuffle_ps::<0x00>(q01, q01);
        let e1_lo = _mm256_shuffle_ps::<0x55>(q01, q01);
        let e2_lo = _mm256_shuffle_ps::<0xaa>(q01, q01);
        let zz_lo = _mm256_shuffle_ps::<0xff>(q01, q01);

        let e0_hi = _mm256_shuffle_ps::<0x00>(q23, q23);
        let e1_hi = _mm256_shuffle_ps::<0x55>(q23, q23);
        let e2_hi = _mm256_shuffle_ps::<0xaa>(q23, q23);
        let zz_hi = _mm256_shuffle_ps::<0xff>(q23, q23);

        // Row 0
        {
            let t0 = _mm256_xor_ps(sign256, off0);
            let t1 = _mm256_xor_ps(off1, sign256);
            let t2 = _mm256_xor_ps(sign256, off2);

            let m_lo = _mm256_and_ps(
                _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(t1, e1_lo), _mm256_cmp_ps::<_CMP_LT_OS>(t2, e2_lo)),
                _mm256_cmp_ps::<_CMP_LT_OS>(t0, e0_lo),
            );
            let m_hi = _mm256_and_ps(
                _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(t1, e1_hi), _mm256_cmp_ps::<_CMP_LT_OS>(t2, e2_hi)),
                _mm256_cmp_ps::<_CMP_LT_OS>(t0, e0_hi),
            );
            let d_lo = _mm256_and_ps(_mm256_add_ps(zz_lo, offz), m_lo);
            let d_hi = _mm256_and_ps(_mm256_add_ps(zz_hi, offz), m_hi);
            unsafe {
                let o_lo = _mm256_loadu_ps(row0_ptr);
                let o_hi = _mm256_loadu_ps(row0_ptr.add(8));
                _mm256_storeu_ps(row0_ptr, _mm256_max_ps(o_lo, d_lo));
                _mm256_storeu_ps(row0_ptr.add(8), _mm256_max_ps(o_hi, d_hi));
            }
        }

        let neg_a = _mm_xor_ps(sign, a);
        let da0 = _mm256_broadcastss_ps(neg_a);
        let da1 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(neg_a, neg_a));
        let da2 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(neg_a, neg_a));
        let da3 = _mm256_broadcastss_ps(_mm_shuffle_ps::<0xff>(neg_a, neg_a));

        let mut t0 = _mm256_sub_ps(da0, off0);
        let mut t1 = _mm256_sub_ps(da1, off1);
        let mut t2 = _mm256_sub_ps(da2, off2);
        let mut tz = _mm256_sub_ps(da3, offz);

        // Rows 1, 2, 3 (+128, +256, +384 floats)
        for row in 1..4usize {
            let m_lo = _mm256_and_ps(
                _mm256_cmp_ps::<_CMP_LT_OS>(t0, e0_lo),
                _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(t1, e1_lo), _mm256_cmp_ps::<_CMP_LT_OS>(t2, e2_lo)),
            );
            let m_hi = _mm256_and_ps(
                _mm256_and_ps(_mm256_cmp_ps::<_CMP_LT_OS>(t1, e1_hi), _mm256_cmp_ps::<_CMP_LT_OS>(t2, e2_hi)),
                _mm256_cmp_ps::<_CMP_LT_OS>(t0, e0_hi),
            );
            let d_lo = _mm256_and_ps(m_lo, _mm256_sub_ps(zz_lo, tz));
            let d_hi = _mm256_and_ps(m_hi, _mm256_sub_ps(zz_hi, tz));
            unsafe {
                let p = row0_ptr.add(row * 128);
                let o_lo = _mm256_loadu_ps(p);
                let o_hi = _mm256_loadu_ps(p.add(8));
                _mm256_storeu_ps(p, _mm256_max_ps(o_lo, d_lo));
                _mm256_storeu_ps(p.add(8), _mm256_max_ps(o_hi, d_hi));
            }
            if row < 3 {
                t0 = _mm256_add_ps(t0, da0);
                t1 = _mm256_add_ps(da1, t1);
                t2 = _mm256_add_ps(t2, da2);
                tz = _mm256_add_ps(tz, da3);
            }
        }
    }
}

/// [`SMALL`] with AVX-512: a row of four quads of samples in one register.
#[target_feature(enable = "avx512f")]
unsafe extern "win64" fn small_avx512(
    tri_indices: *const u16,
    tri_count: u32,
    tri_data: *const u8,
    depth_tile: *mut f32,
    tile_origin: *const [f32; 4],
) {
    if tri_count == 0 {
        return;
    }
    let orig = unsafe { _mm_loadu_ps(tile_origin.cast()) };
    let tile_xy = _mm_permute_ps::<0x50>(orig);
    let tile_xy_max = _mm_add_ps(tile_xy, _mm_set_ps(20.0, 20.0, 28.0, 28.0));

    let sub_y = _mm_set_ps(0.5, 0.5, 0.0, 0.0);
    let sub_x = _mm_set_ps(0.5, 0.0, 0.5, 0.0);
    let sign = _mm_set1_ps(-0.0);
    let q0123_mul = _mm512_set_ps(
        3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0,
        1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0,
    );

    for i in 0..(tri_count as usize) {
        let tri_idx = unsafe { tri_indices.add(i).read() as usize };
        let tp = unsafe { tri_data.add(tri_idx << 6) };

        let c = unsafe { _mm_loadu_ps(tp.cast()) };
        let a = unsafe { _mm_loadu_ps(tp.add(0x10).cast()) };
        let b = unsafe { _mm_loadu_ps(tp.add(0x20).cast()) };
        let bbox = unsafe { _mm_loadu_ps(tp.add(0x30).cast()) };

        let off0_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0x00>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0x00>(a, a)));
        let off1_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0x55>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0x55>(a, a)));
        let off2_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0xaa>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0xaa>(a, a)));
        let offz_128 = _mm_fnmadd_ps(sub_x, _mm_shuffle_ps::<0xff>(b, b), _mm_mul_ps(sub_y, _mm_shuffle_ps::<0xff>(a, a)));

        let clamped = _mm_min_ps(_mm_max_ps(bbox, tile_xy), tile_xy_max);
        let offs_i = _mm_cvttps_epi32(_mm_sub_ps(clamped, tile_xy));
        let x_off = _mm_cvtsi128_si32(offs_i) as isize;
        let y_off_shifted = (_mm_extract_epi32::<2>(offs_i).wrapping_shl(5)) as isize;
        let row0_ptr = unsafe { depth_tile.offset((x_off << 2) + (y_off_shifted << 2)) };

        let bx = _mm_shuffle_ps::<0x00>(clamped, clamped);
        let by = _mm_shuffle_ps::<0xaa>(clamped, clamped);
        let base_128 = _mm_fnmadd_ps(b, bx, _mm_fmadd_ps(by, a, c));
        let neg_b_128 = _mm_xor_ps(sign, b);

        // Single 512-bit FMA across all 4 horizontal quads [0, 1, 2, 3].
        let q0123 = _mm512_fmadd_ps(
            _mm512_broadcast_f32x4(neg_b_128),
            q0123_mul,
            _mm512_broadcast_f32x4(base_128),
        );
        let e0 = _mm512_permute_ps::<0x00>(q0123);
        let e1 = _mm512_permute_ps::<0x55>(q0123);
        let e2 = _mm512_permute_ps::<0xaa>(q0123);
        let zz = _mm512_permute_ps::<0xff>(q0123);

        // Row 0
        {
            let t0 = _mm512_broadcast_f32x4(_mm_xor_ps(sign, off0_128));
            let t1 = _mm512_broadcast_f32x4(_mm_xor_ps(sign, off1_128));
            let t2 = _mm512_broadcast_f32x4(_mm_xor_ps(sign, off2_128));
            let k = _mm512_cmp_ps_mask::<_CMP_LT_OS>(t0, e0);
            let k = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k, t1, e1);
            let k = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k, t2, e2);
            let d = _mm512_maskz_add_ps(k, zz, _mm512_broadcast_f32x4(offz_128));
            unsafe {
                let old = _mm512_loadu_ps(row0_ptr);
                _mm512_storeu_ps(row0_ptr, _mm512_max_ps(old, d));
            }
        }

        let neg_a = _mm_xor_ps(sign, a);
        let da0_128 = _mm_shuffle_ps::<0x00>(neg_a, neg_a);
        let da1_128 = _mm_shuffle_ps::<0x55>(neg_a, neg_a);
        let da2_128 = _mm_shuffle_ps::<0xaa>(neg_a, neg_a);
        let da3_128 = _mm_shuffle_ps::<0xff>(neg_a, neg_a);

        // Broadcast row-1 offsets and per-row deltas to 512-bit once; step directly in ZMM.
        let mut t0 = _mm512_broadcast_f32x4(_mm_sub_ps(da0_128, off0_128));
        let mut t1 = _mm512_broadcast_f32x4(_mm_sub_ps(da1_128, off1_128));
        let mut t2 = _mm512_broadcast_f32x4(_mm_sub_ps(da2_128, off2_128));
        let mut tz = _mm512_broadcast_f32x4(_mm_sub_ps(da3_128, offz_128));
        let da0 = _mm512_broadcast_f32x4(da0_128);
        let da1 = _mm512_broadcast_f32x4(da1_128);
        let da2 = _mm512_broadcast_f32x4(da2_128);
        let da3 = _mm512_broadcast_f32x4(da3_128);

        // Rows 1, 2, 3 (+128, +256, +384 floats)
        for row in 1..4usize {
            let k = _mm512_cmp_ps_mask::<_CMP_LT_OS>(t0, e0);
            let k = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k, t1, e1);
            let k = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k, t2, e2);
            let d = _mm512_maskz_sub_ps(k, zz, tz);
            unsafe {
                let p = row0_ptr.add(row * 128);
                let old = _mm512_loadu_ps(p);
                _mm512_storeu_ps(p, _mm512_max_ps(old, d));
            }
            if row < 3 {
                t0 = _mm512_add_ps(t0, da0);
                t1 = _mm512_add_ps(da1, t1);
                t2 = _mm512_add_ps(t2, da2);
                tz = _mm512_add_ps(tz, da3);
            }
        }
    }
}

/// [`LARGE`] with AVX2. Rows are stepped in registers, where the title keeps
/// them all on its stack.
#[target_feature(enable = "avx2,fma")]
unsafe extern "win64" fn large_avx2(
    tri_indices: *const u16,
    tri_count: i32,
    tri_data: *const u8,
    depth_tile: *mut f32,
    tile_origin: *const [f32; 4],
) {
    if tri_count <= 0 {
        return;
    }
    let orig = unsafe { _mm_loadu_ps(tile_origin.cast()) };
    let tile_x = _mm_shuffle_ps::<0x00>(orig, orig);
    let tile_y = _mm_shuffle_ps::<0x55>(orig, orig);

    let sub_x_base = _mm_add_ps(tile_x, _mm_set_ps(0.5, 0.0, 0.5, 0.0));
    let sub_y_neg = _mm_sub_ps(_mm_set_ps(-0.5, -0.5, -0.0, -0.0), tile_y);

    let sub_x_lo = _mm_add_ps(tile_x, _mm_set_ps(24.0, 16.0, 8.0, 0.0));
    let sub_x_hi = _mm_add_ps(tile_x, _mm_set_ps(32.0, 24.0, 16.0, 8.0));
    let sub_y_lo = _mm_add_ps(tile_y, _mm_set_ps(18.0, 12.0, 6.0, 0.0));
    let sub_y_hi = _mm_add_ps(tile_y, _mm_set_ps(24.0, 18.0, 12.0, 6.0));

    let sign = _mm_set1_ps(-0.0);
    let eight = _mm_set1_ps(8.0);
    let six = _mm_set1_ps(6.0);
    let col_offs256 = _mm256_set_ps(24.0, 16.0, 8.0, 0.0, 24.0, 16.0, 8.0, 0.0);
    let r01_mul = _mm256_set_ps(-1.0, -1.0, -1.0, -1.0, -0.0, -0.0, -0.0, -0.0);
    let r23_mul = _mm256_set_ps(-3.0, -3.0, -3.0, -3.0, -2.0, -2.0, -2.0, -2.0);
    let q01_mul = _mm256_set_ps(1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0);
    let q23_mul = _mm256_set_ps(3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0);
    let q45_mul = _mm256_set_ps(5.0, 5.0, 5.0, 5.0, 4.0, 4.0, 4.0, 4.0);
    let q67_mul = _mm256_set_ps(7.0, 7.0, 7.0, 7.0, 6.0, 6.0, 6.0, 6.0);

    for i in 0..(tri_count as usize) {
        let tri_idx = unsafe { tri_indices.add(i).read() as usize };
        let tp = unsafe { tri_data.add(tri_idx << 6) };

        let c = unsafe { _mm_loadu_ps(tp.cast()) };
        let a = unsafe { _mm_loadu_ps(tp.add(0x10).cast()) };
        let b = unsafe { _mm_loadu_ps(tp.add(0x20).cast()) };
        let bbox = unsafe { _mm_loadu_ps(tp.add(0x30).cast()) };

        let min_x = _mm_shuffle_ps::<0x00>(bbox, bbox);
        let max_x = _mm_shuffle_ps::<0x55>(bbox, bbox);
        let min_y = _mm_shuffle_ps::<0xaa>(bbox, bbox);
        let max_y = _mm_shuffle_ps::<0xff>(bbox, bbox);

        let col_ok4 = (_mm_movemask_ps(_mm_and_ps(
            _mm_cmp_ps::<_CMP_LT_OS>(min_x, sub_x_hi),
            _mm_cmp_ps::<_CMP_LT_OS>(sub_x_lo, max_x),
        )) & 0x0f) as u16;
        let row_ok4 = _mm_movemask_ps(_mm_and_ps(
            _mm_cmp_ps::<_CMP_LT_OS>(min_y, sub_y_hi),
            _mm_cmp_ps::<_CMP_LT_OS>(sub_y_lo, max_y),
        )) & 0x0f;
        let bbox_mask16 = (col_ok4 | (col_ok4 << 4) | (col_ok4 << 8) | (col_ok4 << 12))
            & ((if row_ok4 & 1 != 0 { 0x000f_u16 } else { 0 })
                | (if row_ok4 & 2 != 0 { 0x00f0_u16 } else { 0 })
                | (if row_ok4 & 4 != 0 { 0x0f00_u16 } else { 0 })
                | (if row_ok4 & 8 != 0 { 0xf000_u16 } else { 0 }));
        if bbox_mask16 == 0 {
            continue;
        }

        let neg_b = _mm_xor_ps(sign, b);
        let neg_a = _mm_xor_ps(sign, a);
        let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(b, neg_b), eight);
        let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(a, neg_a), six);

        let mut corner_e = _mm_mul_ps(b, tile_x);
        corner_e = _mm_fnmadd_ps(a, tile_y, corner_e);
        corner_e = _mm_fnmadd_ps(a, corner_y, corner_e);
        corner_e = _mm_fmadd_ps(b, corner_x, corner_e);

        let step6a = _mm_mul_ps(six, a);
        let step6a256 = _mm256_set_m128(step6a, step6a);
        let ce256 = _mm256_set_m128(corner_e, corner_e);
        let rows01 = _mm256_fmadd_ps(step6a256, r01_mul, ce256);
        let rows23 = _mm256_fmadd_ps(step6a256, r23_mul, ce256);

        let rhs0 = _mm256_fmadd_ps(col_offs256, _mm256_broadcastss_ps(neg_b), _mm256_broadcastss_ps(c));
        let rhs1 = _mm256_fmadd_ps(
            col_offs256,
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(neg_b, neg_b)),
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0x55>(c, c)),
        );
        let rhs2 = _mm256_fmadd_ps(
            col_offs256,
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(neg_b, neg_b)),
            _mm256_broadcastss_ps(_mm_shuffle_ps::<0xaa>(c, c)),
        );

        let hit01 = _mm256_movemask_ps(_mm256_and_ps(
            _mm256_and_ps(
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x00>(rows01, rows01), rhs0),
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x55>(rows01, rows01), rhs1),
            ),
            _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0xaa>(rows01, rows01), rhs2),
        )) as u16;
        let hit23 = _mm256_movemask_ps(_mm256_and_ps(
            _mm256_and_ps(
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x00>(rows23, rows23), rhs0),
                _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0x55>(rows23, rows23), rhs1),
            ),
            _mm256_cmp_ps::<_CMP_LT_OS>(_mm256_shuffle_ps::<0xaa>(rows23, rows23), rhs2),
        )) as u16;

        let mut active_mask = (hit01 | (hit23 << 8)) & bbox_mask16;
        if active_mask == 0 {
            continue;
        }

        // Compute row-0 subpixel quad offsets and per-row increments once per triangle.
        let r0_e0 = _mm_fmadd_ps(sub_y_neg, _mm_shuffle_ps::<0x00>(a, a), _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x00>(b, b)));
        let r0_e1 = _mm_fmadd_ps(sub_y_neg, _mm_shuffle_ps::<0x55>(a, a), _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x55>(b, b)));
        let r0_e2 = _mm_fmadd_ps(sub_y_neg, _mm_shuffle_ps::<0xaa>(a, a), _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xaa>(b, b)));
        let r0_zz = _mm_fmadd_ps(sub_y_neg, _mm_shuffle_ps::<0xff>(a, a), _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xff>(b, b)));

        let da0 = _mm_shuffle_ps::<0x00>(neg_a, neg_a);
        let da1 = _mm_shuffle_ps::<0x55>(neg_a, neg_a);
        let da2 = _mm_shuffle_ps::<0xaa>(neg_a, neg_a);
        let da3 = _mm_shuffle_ps::<0xff>(neg_a, neg_a);

        let neg_b256 = _mm256_set_m128(neg_b, neg_b);

        while active_mask != 0 {
            let sub = active_mask.trailing_zeros() as usize;
            active_mask &= active_mask - 1;
            let sx = sub & 3;
            let sy = sub >> 2;

            let sub_ox = _mm_set1_ps((sx * 8) as f32);
            let sub_oy = _mm_set1_ps((sy * 6) as f32);
            let sub_base_128 = _mm_fnmadd_ps(sub_ox, b, _mm_fmadd_ps(a, sub_oy, c));
            let sub_base = _mm256_set_m128(sub_base_128, sub_base_128);

            let q01 = _mm256_fmadd_ps(neg_b256, q01_mul, sub_base);
            let q23 = _mm256_fmadd_ps(neg_b256, q23_mul, sub_base);
            let q45 = _mm256_fmadd_ps(neg_b256, q45_mul, sub_base);
            let q67 = _mm256_fmadd_ps(neg_b256, q67_mul, sub_base);

            let e0_0 = _mm256_shuffle_ps::<0x00>(q01, q01);
            let e1_0 = _mm256_shuffle_ps::<0x55>(q01, q01);
            let e2_0 = _mm256_shuffle_ps::<0xaa>(q01, q01);
            let zz_0 = _mm256_shuffle_ps::<0xff>(q01, q01);

            let e0_1 = _mm256_shuffle_ps::<0x00>(q23, q23);
            let e1_1 = _mm256_shuffle_ps::<0x55>(q23, q23);
            let e2_1 = _mm256_shuffle_ps::<0xaa>(q23, q23);
            let zz_1 = _mm256_shuffle_ps::<0xff>(q23, q23);

            let e0_2 = _mm256_shuffle_ps::<0x00>(q45, q45);
            let e1_2 = _mm256_shuffle_ps::<0x55>(q45, q45);
            let e2_2 = _mm256_shuffle_ps::<0xaa>(q45, q45);
            let zz_2 = _mm256_shuffle_ps::<0xff>(q45, q45);

            let e0_3 = _mm256_shuffle_ps::<0x00>(q67, q67);
            let e1_3 = _mm256_shuffle_ps::<0x55>(q67, q67);
            let e2_3 = _mm256_shuffle_ps::<0xaa>(q67, q67);
            let zz_3 = _mm256_shuffle_ps::<0xff>(q67, q67);

            let sub_ptr = unsafe { depth_tile.add(sy * 768 + sx * 32) };
            let mut cur_e0 = r0_e0;
            let mut cur_e1 = r0_e1;
            let mut cur_e2 = r0_e2;
            let mut cur_zz = r0_zz;

            for row in 0..6usize {
                let re0 = _mm256_set_m128(cur_e0, cur_e0);
                let re1 = _mm256_set_m128(cur_e1, cur_e1);
                let re2 = _mm256_set_m128(cur_e2, cur_e2);
                let rzz = _mm256_set_m128(cur_zz, cur_zz);

                let row_ptr = unsafe { sub_ptr.add(row * 128) };

                macro_rules! raster_chunk8 {
                    ($off:expr, $e0:expr, $e1:expr, $e2:expr, $zz:expr) => {{
                        let m = _mm256_and_ps(
                            _mm256_and_ps(
                                _mm256_cmp_ps::<_CMP_LT_OS>(re0, $e0),
                                _mm256_cmp_ps::<_CMP_LT_OS>(re1, $e1),
                            ),
                            _mm256_cmp_ps::<_CMP_LT_OS>(re2, $e2),
                        );
                        let d = _mm256_and_ps(m, _mm256_sub_ps($zz, rzz));
                        let p = unsafe { row_ptr.add($off) };
                        let old = unsafe { _mm256_loadu_ps(p) };
                        unsafe { _mm256_storeu_ps(p, _mm256_max_ps(old, d)) };
                    }};
                }

                raster_chunk8!(0, e0_0, e1_0, e2_0, zz_0);
                raster_chunk8!(8, e0_1, e1_1, e2_1, zz_1);
                raster_chunk8!(16, e0_2, e1_2, e2_2, zz_2);
                raster_chunk8!(24, e0_3, e1_3, e2_3, zz_3);

                if row < 5 {
                    cur_e0 = _mm_add_ps(cur_e0, da0);
                    cur_e1 = _mm_add_ps(cur_e1, da1);
                    cur_e2 = _mm_add_ps(cur_e2, da2);
                    cur_zz = _mm_add_ps(cur_zz, da3);
                }
            }
        }
    }
}

/// [`LARGE`] with AVX-512: all 16 sub-tiles tested in one register, then a
/// row of 8 quads of samples in two.
#[target_feature(enable = "avx512f")]
unsafe extern "win64" fn large_avx512(
    tri_indices: *const u16,
    tri_count: i32,
    tri_data: *const u8,
    depth_tile: *mut f32,
    tile_origin: *const [f32; 4],
) {
    if tri_count <= 0 {
        return;
    }
    let orig = unsafe { _mm_loadu_ps(tile_origin.cast()) };
    let tile_x = _mm_shuffle_ps::<0x00>(orig, orig);
    let tile_y = _mm_shuffle_ps::<0x55>(orig, orig);

    let sub_x_base = _mm_add_ps(tile_x, _mm_set_ps(0.5, 0.0, 0.5, 0.0));
    let sub_y_neg = _mm_sub_ps(_mm_set_ps(-0.5, -0.5, -0.0, -0.0), tile_y);

    let sub_x_lo = _mm_add_ps(tile_x, _mm_set_ps(24.0, 16.0, 8.0, 0.0));
    let sub_x_hi = _mm_add_ps(tile_x, _mm_set_ps(32.0, 24.0, 16.0, 8.0));
    let sub_y_lo = _mm_add_ps(tile_y, _mm_set_ps(18.0, 12.0, 6.0, 0.0));
    let sub_y_hi = _mm_add_ps(tile_y, _mm_set_ps(24.0, 18.0, 12.0, 6.0));

    let sign = _mm_set1_ps(-0.0);
    let eight = _mm_set1_ps(8.0);
    let six = _mm_set1_ps(6.0);
    let col_offs512 = _mm512_broadcast_f32x4(_mm_set_ps(24.0, 16.0, 8.0, 0.0));
    let r0123_mul = _mm512_set_ps(
        -3.0, -3.0, -3.0, -3.0, -2.0, -2.0, -2.0, -2.0,
        -1.0, -1.0, -1.0, -1.0, -0.0, -0.0, -0.0, -0.0,
    );
    let q0123_mul = _mm512_set_ps(
        3.0, 3.0, 3.0, 3.0, 2.0, 2.0, 2.0, 2.0,
        1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0,
    );
    let q4567_mul = _mm512_set_ps(
        7.0, 7.0, 7.0, 7.0, 6.0, 6.0, 6.0, 6.0,
        5.0, 5.0, 5.0, 5.0, 4.0, 4.0, 4.0, 4.0,
    );

    for i in 0..(tri_count as usize) {
        let tri_idx = unsafe { tri_indices.add(i).read() as usize };
        let tp = unsafe { tri_data.add(tri_idx << 6) };

        let c = unsafe { _mm_loadu_ps(tp.cast()) };
        let a = unsafe { _mm_loadu_ps(tp.add(0x10).cast()) };
        let b = unsafe { _mm_loadu_ps(tp.add(0x20).cast()) };
        let bbox = unsafe { _mm_loadu_ps(tp.add(0x30).cast()) };

        let min_x = _mm_shuffle_ps::<0x00>(bbox, bbox);
        let max_x = _mm_shuffle_ps::<0x55>(bbox, bbox);
        let min_y = _mm_shuffle_ps::<0xaa>(bbox, bbox);
        let max_y = _mm_shuffle_ps::<0xff>(bbox, bbox);

        let col_ok4 = (_mm_movemask_ps(_mm_and_ps(
            _mm_cmp_ps::<_CMP_LT_OS>(min_x, sub_x_hi),
            _mm_cmp_ps::<_CMP_LT_OS>(sub_x_lo, max_x),
        )) & 0x0f) as u16;
        let row_ok4 = _mm_movemask_ps(_mm_and_ps(
            _mm_cmp_ps::<_CMP_LT_OS>(min_y, sub_y_hi),
            _mm_cmp_ps::<_CMP_LT_OS>(sub_y_lo, max_y),
        )) & 0x0f;
        let bbox_mask16 = (col_ok4 | (col_ok4 << 4) | (col_ok4 << 8) | (col_ok4 << 12))
            & ((if row_ok4 & 1 != 0 { 0x000f_u16 } else { 0 })
                | (if row_ok4 & 2 != 0 { 0x00f0_u16 } else { 0 })
                | (if row_ok4 & 4 != 0 { 0x0f00_u16 } else { 0 })
                | (if row_ok4 & 8 != 0 { 0xf000_u16 } else { 0 }));
        if bbox_mask16 == 0 {
            continue;
        }

        let neg_b = _mm_xor_ps(sign, b);
        let neg_a = _mm_xor_ps(sign, a);
        let corner_x = _mm_and_ps(_mm_cmp_ps::<_CMP_LT_OS>(b, neg_b), eight);
        let corner_y = _mm_and_ps(_mm_cmp_ps::<_CMP_NLT_US>(a, neg_a), six);

        let mut corner_e = _mm_mul_ps(b, tile_x);
        corner_e = _mm_fnmadd_ps(a, tile_y, corner_e);
        corner_e = _mm_fnmadd_ps(a, corner_y, corner_e);
        corner_e = _mm_fmadd_ps(b, corner_x, corner_e);

        let rows0123 = _mm512_fmadd_ps(
            _mm512_broadcast_f32x4(_mm_mul_ps(six, a)),
            r0123_mul,
            _mm512_broadcast_f32x4(corner_e),
        );

        let rhs0 = _mm512_fmadd_ps(
            col_offs512,
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x00>(neg_b, neg_b)),
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x00>(c, c)),
        );
        let rhs1 = _mm512_fmadd_ps(
            col_offs512,
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x55>(neg_b, neg_b)),
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x55>(c, c)),
        );
        let rhs2 = _mm512_fmadd_ps(
            col_offs512,
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0xaa>(neg_b, neg_b)),
            _mm512_broadcast_f32x4(_mm_shuffle_ps::<0xaa>(c, c)),
        );

        let active_mask = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(bbox_mask16, _mm512_permute_ps::<0x00>(rows0123), rhs0);
        let active_mask = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(active_mask, _mm512_permute_ps::<0x55>(rows0123), rhs1);
        let mut active_mask = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(active_mask, _mm512_permute_ps::<0xaa>(rows0123), rhs2);
        if active_mask == 0 {
            continue;
        }

        let r0_e0 = _mm512_broadcast_f32x4(_mm_fmadd_ps(
            sub_y_neg,
            _mm_shuffle_ps::<0x00>(a, a),
            _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x00>(b, b)),
        ));
        let r0_e1 = _mm512_broadcast_f32x4(_mm_fmadd_ps(
            sub_y_neg,
            _mm_shuffle_ps::<0x55>(a, a),
            _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0x55>(b, b)),
        ));
        let r0_e2 = _mm512_broadcast_f32x4(_mm_fmadd_ps(
            sub_y_neg,
            _mm_shuffle_ps::<0xaa>(a, a),
            _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xaa>(b, b)),
        ));
        let r0_zz = _mm512_broadcast_f32x4(_mm_fmadd_ps(
            sub_y_neg,
            _mm_shuffle_ps::<0xff>(a, a),
            _mm_mul_ps(sub_x_base, _mm_shuffle_ps::<0xff>(b, b)),
        ));

        let da0 = _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x00>(neg_a, neg_a));
        let da1 = _mm512_broadcast_f32x4(_mm_shuffle_ps::<0x55>(neg_a, neg_a));
        let da2 = _mm512_broadcast_f32x4(_mm_shuffle_ps::<0xaa>(neg_a, neg_a));
        let da3 = _mm512_broadcast_f32x4(_mm_shuffle_ps::<0xff>(neg_a, neg_a));

        let neg_b512 = _mm512_broadcast_f32x4(neg_b);

        while active_mask != 0 {
            let sub = active_mask.trailing_zeros() as usize;
            active_mask &= active_mask - 1;
            let sx = sub & 3;
            let sy = sub >> 2;

            let sub_ox = _mm_set1_ps((sx * 8) as f32);
            let sub_oy = _mm_set1_ps((sy * 6) as f32);
            let sub_base_128 = _mm_fnmadd_ps(sub_ox, b, _mm_fmadd_ps(a, sub_oy, c));
            let sub_base = _mm512_broadcast_f32x4(sub_base_128);

            let q_lo = _mm512_fmadd_ps(neg_b512, q0123_mul, sub_base);
            let q_hi = _mm512_fmadd_ps(neg_b512, q4567_mul, sub_base);

            let e0_lo = _mm512_permute_ps::<0x00>(q_lo);
            let e1_lo = _mm512_permute_ps::<0x55>(q_lo);
            let e2_lo = _mm512_permute_ps::<0xaa>(q_lo);
            let zz_lo = _mm512_permute_ps::<0xff>(q_lo);

            let e0_hi = _mm512_permute_ps::<0x00>(q_hi);
            let e1_hi = _mm512_permute_ps::<0x55>(q_hi);
            let e2_hi = _mm512_permute_ps::<0xaa>(q_hi);
            let zz_hi = _mm512_permute_ps::<0xff>(q_hi);

            let sub_ptr = unsafe { depth_tile.add(sy * 768 + sx * 32) };
            let mut re0 = r0_e0;
            let mut re1 = r0_e1;
            let mut re2 = r0_e2;
            let mut rzz = r0_zz;

            for row in 0..6usize {
                let row_ptr = unsafe { sub_ptr.add(row * 128) };

                // Low 16 floats (quads 0..3)
                let k_lo = _mm512_cmp_ps_mask::<_CMP_LT_OS>(re0, e0_lo);
                let k_lo = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k_lo, re1, e1_lo);
                let k_lo = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k_lo, re2, e2_lo);
                let d_lo = _mm512_maskz_sub_ps(k_lo, zz_lo, rzz);
                unsafe {
                    let old_lo = _mm512_loadu_ps(row_ptr);
                    _mm512_storeu_ps(row_ptr, _mm512_max_ps(old_lo, d_lo));
                }

                // High 16 floats (quads 4..7)
                let k_hi = _mm512_cmp_ps_mask::<_CMP_LT_OS>(re0, e0_hi);
                let k_hi = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k_hi, re1, e1_hi);
                let k_hi = _mm512_mask_cmp_ps_mask::<_CMP_LT_OS>(k_hi, re2, e2_hi);
                let d_hi = _mm512_maskz_sub_ps(k_hi, zz_hi, rzz);
                unsafe {
                    let p_hi = row_ptr.add(16);
                    let old_hi = _mm512_loadu_ps(p_hi);
                    _mm512_storeu_ps(p_hi, _mm512_max_ps(old_hi, d_hi));
                }

                if row < 5 {
                    re0 = _mm512_add_ps(re0, da0);
                    re1 = _mm512_add_ps(re1, da1);
                    re2 = _mm512_add_ps(re2, da2);
                    rzz = _mm512_add_ps(rzz, da3);
                }
            }
        }
    }
}

// ============================================================================
// Direct ISA-pinned `extern "win64"` entry points (selected once at `apply()`
// time after runtime `is_x86_feature_detected!`) + runtime-dispatched wrappers
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const Z_SCALE_OFF: usize = 0xcc;
    /// A graph's header, tile lists and triangles.
    const GRAPH_BYTES: usize = GRAPH_TRI_BUFFER_OFF + MAX_BATCH_TRIS as usize * 64 + 0x40;
    const TILE: usize = 32 * 24 * 4;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as u32
        }

        fn within(&mut self, lo: f32, hi: f32) -> f32 {
            lo + self.next() as f32 / u32::MAX as f32 * (hi - lo)
        }

        /// A triangle at `x`, `y` whose other corners lie `span` away at most.
        fn triangle(&mut self, x: f32, y: f32, span: f32) -> [[f32; 4]; 3] {
            [
                [x, y, self.within(0.2, 20.0), 1.0],
                [x + self.within(0.2, span), y + self.within(-2.0, span), self.within(0.2, 20.0), 1.0],
                [x + self.within(-2.0, span), y + self.within(0.2, span), self.within(0.2, 20.0), 1.0],
            ]
        }
    }

    /// 16-byte aligned, as the title's graph and tiles are.
    #[derive(Clone)]
    struct Graph(Vec<u128>);

    impl Graph {
        fn new(flags: u32, z_thresh: f32) -> Self {
            let mut graph = Self(vec![0; GRAPH_BYTES.div_ceil(16)]);
            for tile in 0..12 {
                graph.put(GRAPH_COUNTS_SMALL_OFF + tile * 4, 0x6ff);
            }
            graph.put(GRAPH_Z_THRESH_OFF, z_thresh.to_bits());
            graph.put(GRAPH_FLAGS_OFF, flags);
            graph
        }

        /// The first word where `other` differs. In a triangle's numbers any two NaNs are one: Rust's `fmsub`
        /// may negate its last operand, and with it a NaN's sign, where the instruction does not.
        fn differs(&self, other: &Self) -> Option<String> {
            let words = |graph: &Self| -> Vec<u32> {
                graph.0.iter().flat_map(|&w| [w, w >> 32, w >> 64, w >> 96].map(|w| w as u32)).collect()
            };
            words(self).into_iter().zip(words(other)).enumerate().find_map(|(i, (a, b))| {
                let nan = i * 4 >= GRAPH_TRI_BUFFER_OFF && f32::from_bits(a).is_nan() && f32::from_bits(b).is_nan();
                (a != b && !nan).then(|| format!("+{:#x}: {a:08x} and {b:08x}", i * 4))
            })
        }

        fn at(&mut self) -> *mut u8 {
            self.0.as_mut_ptr().cast()
        }

        fn put(&mut self, off: usize, value: u32) {
            assert!(off + 4 <= GRAPH_BYTES);
            // SAFETY: inside the graph.
            unsafe { self.at().add(off).cast::<u32>().write(value) }
        }

        fn get(&self, off: usize) -> i32 {
            assert!(off + 4 <= GRAPH_BYTES);
            // SAFETY: inside the graph.
            unsafe { self.0.as_ptr().cast::<u8>().add(off).cast::<i32>().read() }
        }

        fn matrix(&mut self, matrix: [[f32; 4]; 4], z_scale: f32) {
            for (i, value) in matrix.iter().flatten().enumerate() {
                self.put(GRAPH_MATRIX_OFF + i * 4, value.to_bits());
            }
            self.put(Z_SCALE_OFF, z_scale.to_bits());
        }

        /// Set `corners` up as triangle `index` of the graph's own.
        fn triangle(&mut self, set: &Set, corners: &[[f32; 4]; 3], index: i32, base: i32) -> u64 {
            let graph = self.at();
            // The title loads them as aligned.
            let [a, b, c] = corners.map(AlignedVec4);
            // SAFETY: a graph with room for the triangle.
            unsafe { (set.triangle)(graph, &a.0, &b.0, &c.0, graph.add(GRAPH_TRI_BUFFER_OFF), index, base) }
        }

        fn mesh(&mut self, set: &Set, verts: &[[f32; 4]], indices: &[u8], counts: (i32, i32)) {
            assert!(counts.0 <= indices.len() as i32 && counts.1 <= verts.len() as i32);
            // SAFETY: a graph, and as many vertices and indices as it says.
            unsafe { (set.mesh)(self.at(), verts.as_ptr(), indices.as_ptr(), counts.0, counts.1, 0) }
        }

        /// Draw triangles into the tile at `origin`, as `small` or large ones.
        fn draw(&mut self, set: &Set, small: bool, ids: &[u16], depth: &mut Tile, origin: [f32; 2]) {
            // The title's loop over the small ones reads the first before it looks at the count.
            if ids.is_empty() {
                return;
            }
            let origin = [origin[0], origin[1], origin[0], origin[0]];
            // SAFETY: triangles this graph holds, and one tile's samples.
            unsafe {
                let triangles = self.at().add(GRAPH_TRI_BUFFER_OFF);
                let depth = depth.0.as_mut_ptr();
                match small {
                    true => (set.small)(ids.as_ptr(), ids.len() as u32, triangles, depth, &origin),
                    false => (set.large)(ids.as_ptr(), ids.len() as i32, triangles, depth, &origin),
                }
            }
        }
    }

    #[repr(C, align(64))]
    #[derive(Clone)]
    struct Tile([f32; TILE]);

    impl Tile {
        fn bits(&self) -> impl Iterator<Item = u32> {
            self.0.iter().map(|d| d.to_bits())
        }
    }

    const MATRIX: [[f32; 4]; 4] =
        [[30.0, 0.0, 0.0, 0.0], [0.0, 22.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.1], [64.0, 36.0, 2.0, 1.5]];

    /// Every function of `ours` over random and awkward input, each result what
    /// `reference` writes, bit for bit but for the NaNs of [`Graph::differs`].
    fn same(reference: &Set, ours: &Set) {
        let mut rng = Rng(0xc0de_5120_2026_1219);
        let odd = [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 32.0, 24.0, -5.0, 128.0];
        let mut binned = 0;
        for case in 0..6000 {
            let z_thresh = if case % 5 == 0 { 0.5 } else { rng.within(-5.0, 50.0) };
            let (x, y) = (rng.within(-20.0, 148.0), rng.within(-20.0, 92.0));
            let corners = match case % 20 {
                0..=2 => rng.triangle(x, y, 1.9),
                3..=5 => rng.triangle(x, y, 4.5),
                6 => [[x, y, 2.0, 1.0], [x + 5.0, y + 5.0, 2.0, 1.0], [x + 10.0, y + 10.0, 2.0, 1.0]],
                7 => std::array::from_fn(|_| {
                    std::array::from_fn(|i| if i == 3 { 1.0 } else { odd[rng.next() as usize % odd.len()] })
                }),
                _ => std::array::from_fn(|_| {
                    [rng.within(-20.0, 148.0), rng.within(-20.0, 92.0), rng.within(0.05, 50.0), 1.0]
                }),
            };
            let mut theirs = Graph::new(case % 8, z_thresh);
            let mut mine = theirs.clone();
            let (index, base) = (case as i32 % 32, case as i32 / 32 % 64);
            let expected = theirs.triangle(reference, &corners, index, base);
            assert_eq!(mine.triangle(ours, &corners, index, base), expected, "triangle {case}: {corners:?}");
            assert_eq!(mine.differs(&theirs), None, "triangle {case}: {corners:?} leaves another graph");
            binned += expected;
        }
        assert!(binned > 1000, "only {binned} triangles were binned");

        let mut emitted = 0;
        for case in 0..400 {
            let matrix = [
                [rng.within(10.0, 40.0), rng.within(-5.0, 5.0), 0.0, rng.within(-0.02, 0.02)],
                [rng.within(-5.0, 5.0), rng.within(10.0, 30.0), 0.0, rng.within(-0.02, 0.02)],
                [0.0, 0.0, rng.within(0.5, 2.0), rng.within(0.05, 0.2)],
                [rng.within(10.0, 110.0), rng.within(5.0, 65.0), rng.within(1.0, 10.0), rng.within(1.0, 3.0)],
            ];
            let mut theirs = Graph::new(case % 8, 50.0);
            theirs.matrix(matrix, rng.within(0.5, 2.0));
            let before = [0x6fe, 0x6fd, 0x6f8].get(case as usize).copied().unwrap_or(case as i32 % 16);
            theirs.put(GRAPH_TRI_COUNT_OFF, before as u32);
            let mut mine = theirs.clone();
            // The counts a caller may give: none, fewer than a triangle, and
            // every remainder of the four vertices done at once.
            let vertices = [0, 1, 3, 5].get(case as usize).copied().unwrap_or(3 + rng.next() as i32 % 250);
            let count = [0, -3, 2].get(case as usize).copied().unwrap_or(3 * (1 + (rng.next() % 45) as i32));
            let vertices = vertices.abs().max(if count > 0 { 1 } else { 0 });
            let verts: Vec<[f32; 4]> = (0..vertices.max(1))
                .map(|_| [rng.within(-2.5, 2.5), rng.within(-2.5, 2.5), rng.within(0.2, 8.0), 1.0])
                .collect();
            let indices: Vec<u8> =
                (0..count.max(3)).map(|_| (rng.next() % vertices.max(1) as u32) as u8).collect();
            theirs.mesh(reference, &verts, &indices, (count, vertices));
            mine.mesh(ours, &verts, &indices, (count, vertices));
            assert_eq!(mine.differs(&theirs), None, "mesh {case} of {vertices} vertices and {count} indices");
            emitted += theirs.get(GRAPH_TRI_COUNT_OFF) - before;
        }
        assert!(emitted > 1000, "only {emitted} triangles were emitted");

        for round in 0..1000 {
            let origin = [(round % 4 * 32) as f32, (round / 4 % 3 * 24) as f32];
            let mut graph = Graph::new(7, 100.0);
            let mut ids = [Vec::new(), Vec::new()];
            for index in 0..24 {
                let small = index % 2 == 0;
                let (x, y) = (origin[0] + rng.within(-4.0, 34.0), origin[1] + rng.within(-4.0, 26.0));
                let corners = rng.triangle(x, y, if small { 3.5 } else { 30.0 });
                if graph.triangle(reference, &corners, index, 0) != 0 {
                    ids[small as usize].push(index as u16);
                }
            }
            let mut theirs = Tile([0.0; TILE]);
            for (i, d) in theirs.0.iter_mut().enumerate() {
                *d = match round % 10 {
                    0 => -0.0,
                    1 if i % 17 == 0 => f32::NAN,
                    1 if i % 7 == 0 => -1.5,
                    2 => rng.within(0.0, 1.0),
                    _ => 0.0,
                };
            }
            let mut mine = theirs.clone();
            for small in [false, true] {
                let ids = &ids[small as usize];
                graph.draw(reference, small, ids, &mut theirs, origin);
                graph.draw(ours, small, ids, &mut mine, origin);
                let differs = theirs.bits().zip(mine.bits()).position(|(a, b)| a != b);
                assert_eq!(differs, None, "round {round}, small: {small}");
            }
        }
    }

    /// Both instruction sets write the same bits. The AVX2 one is the
    /// title's arithmetic a register at a time.
    #[test]
    fn avx_512_writes_what_avx2_does() {
        let sets: Vec<Set> = sets().collect();
        let [avx512, avx2] = sets.as_slice() else { return };
        same(avx2, avx512);
    }

    #[test]
    fn a_triangle_is_binned_and_drawn_at_its_depth() {
        for set in sets() {
            let mut graph = Graph::new(7, 100.0);
            let large = [[2.0, 2.0, 2.0, 1.0], [10.0, 16.0, 2.0, 1.0], [20.0, 2.0, 2.0, 1.0]];
            let small = [[5.0, 5.0, 1.25, 1.0], [6.5, 8.0, 1.25, 1.0], [8.0, 5.0, 1.25, 1.0]];
            assert_eq!(graph.triangle(&set, &large, 0, 0), 1);
            assert_eq!(graph.triangle(&set, &small, 1, 0), 1);
            // The large ones' lists grow up, the small ones' down.
            assert_eq!(graph.get(GRAPH_COUNTS_LARGE_OFF), 1);
            assert_eq!(graph.get(GRAPH_COUNTS_SMALL_OFF), 0x6fe);
            for (is_small, id, depth, least) in [(false, 0, 0.5, 50), (true, 1, 0.8, 5)] {
                let mut tile = Tile([0.0; TILE]);
                graph.draw(&set, is_small, &[id], &mut tile, [0.0, 0.0]);
                let drawn: Vec<f32> = tile.0.iter().copied().filter(|&d| d > 0.0).collect();
                assert!(drawn.len() > least, "{}: {} samples", set.name, drawn.len());
                assert!(drawn.iter().all(|d| (d - depth).abs() < 1e-4), "{}: {drawn:?}", set.name);
            }
        }
    }

    #[test]
    fn a_mesh_loses_its_back_faces_and_stops_at_a_full_graph() {
        for set in sets() {
            let mut graph = Graph::new(7, 50.0);
            let one = |i: usize| std::array::from_fn(|j| if i == j { 1.0 } else { 0.0 });
            graph.matrix(std::array::from_fn(one), 1.0);
            let verts = [[4.0, 4.0, 2.0, 1.0], [20.0, 4.0, 2.0, 1.0], [12.0, 18.0, 2.0, 1.0]];
            let indices = [0, 1, 2, 0, 2, 1];
            graph.mesh(&set, &verts, &indices, (6, 3));
            assert_eq!(graph.get(GRAPH_TRI_COUNT_OFF), 1, "{}", set.name);
            graph.put(GRAPH_TRI_COUNT_OFF, 0x6fe);
            graph.mesh(&set, &verts, &indices, (6, 3));
            assert_eq!(graph.get(GRAPH_TRI_COUNT_OFF), 0x6fe, "{}", set.name);
        }
    }

    /// The title's own functions, from its program file.
    fn titles() -> Set {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        let path = std::env::var("LARP_RETAIL_PE").expect("LARP_RETAIL_PE names the title's program file");
        let file = std::fs::read(path).unwrap();
        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let half = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) as usize;
        let pe = word(0x3c);
        let size = word(pe + 24 + 56);
        // SAFETY: a new mapping, kept for the life of the test process, given
        // the file's sections where they belong.
        unsafe {
            let base =
                VirtualAlloc(std::ptr::null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE).cast::<u8>();
            assert!(!base.is_null());
            for section in 0..half(pe + 6) {
                let at = pe + 24 + half(pe + 20) + section * 40;
                let (rva, len, from) = (word(at + 12), word(at + 16), word(at + 20));
                let len = len.min(size - rva);
                std::ptr::copy_nonoverlapping(file[from..from + len].as_ptr(), base.add(rva), len);
            }
            for (rva, entry) in
                [(MESH, MESH_ENTRY), (TRIANGLE, TRIANGLE_ENTRY), (SMALL, SMALL_ENTRY), (LARGE, LARGE_ENTRY)]
            {
                assert_eq!(std::slice::from_raw_parts(base.add(rva), entry.len()), entry, "{rva:#x}");
            }
            // The large rasteriser makes a table of its sub-tiles' offsets on
            // first use, behind a thread-local guard this process does not
            // have: make the table and skip the guard.
            let offset: unsafe extern "win64" fn(i32, i32) -> i32 = std::mem::transmute(base.add(0x44_fe60));
            for y in 0..4 {
                for x in 0..4 {
                    base.add(0x9e4_ff40).cast::<i32>().add((y * 4 + x) as usize).write(offset(x, y));
                }
            }
            std::ptr::write_bytes(base.add(0x528_3c6a), 0x90, 0x528_3c8f - 0x528_3c6a);
            Set {
                name: "the title's",
                mesh: std::mem::transmute::<*mut u8, MeshFn>(base.add(MESH)),
                triangle: std::mem::transmute::<*mut u8, TriangleFn>(base.add(TRIANGLE)),
                small: std::mem::transmute::<*mut u8, SmallFn>(base.add(SMALL)),
                large: std::mem::transmute::<*mut u8, LargeFn>(base.add(LARGE)),
            }
        }
    }

    /// How long each function takes, in ns a triangle.
    fn time(set: &Set) -> [f64; 3] {
        let mut rng = Rng(7);
        let verts: Vec<[f32; 4]> =
            (0..64).map(|_| [rng.within(-2.0, 2.0), rng.within(-2.0, 2.0), rng.within(0.5, 6.0), 1.0]).collect();
        let indices: Vec<u8> = (0..288).map(|_| (rng.next() % 64) as u8).collect();
        let mut graph = Graph::new(7, 100.0);
        graph.matrix(MATRIX, 1.0);
        let clean = graph.0[..GRAPH_TILE_LISTS_OFF / 16 + 1].to_vec();
        let started = std::time::Instant::now();
        for _ in 0..20_000 {
            graph.0[..clean.len()].copy_from_slice(&clean);
            graph.mesh(set, &verts, &indices, (288, 64));
        }
        let mesh = started.elapsed().as_nanos() as f64 / (20_000.0 * 96.0);
        let mut draw = |small: bool| {
            let mut graph = Graph::new(7, 100.0);
            let mut ids = Vec::new();
            for index in 0..256 {
                let (x, y) = (rng.within(0.0, 24.0), rng.within(0.0, 18.0));
                if graph.triangle(set, &rng.triangle(x, y, if small { 3.5 } else { 16.0 }), index, 0) != 0 {
                    ids.push(index as u16);
                }
            }
            let mut tile = Tile([0.0; TILE]);
            let started = std::time::Instant::now();
            for _ in 0..5_000 {
                graph.draw(set, small, &ids, &mut tile, [0.0, 0.0]);
            }
            started.elapsed().as_nanos() as f64 / (5_000.0 * ids.len() as f64)
        };
        [mesh, draw(true), draw(false)]
    }

    #[test]
    #[ignore = "needs the title's program file, in LARP_RETAIL_PE"]
    fn the_titles_code_writes_the_same() {
        let titles = titles();
        for set in sets() {
            same(&titles, &set);
        }
        for set in std::iter::once(titles).chain(sets()) {
            let [mesh, small, large] = time(&set);
            println!("{:12} mesh {mesh:6.1}, small {small:6.1}, large {large:6.1} ns a triangle", set.name);
        }
    }
}
