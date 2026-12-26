// Things hung on bones, a group for each piece: fd08d25a8c755b78 and 0a2ea81ca59d6510 (one bone a vertex; the first hands on the second set of
// texture directions too: SECOND_FRAME) and 29f7805ffefc2e63 (up to four, weighted: FOUR_BONES). Each program's own file has its bindings' digest.
//
// Same values as the translated program, in its order of calculation. That waits for one word after the other, fifteen times in a row
// (twenty with four bones); here all that can be asked for at a time is, which leaves seven, and the three sets of places in a texture share one
// matrix.
// From Tequila (github.com/recompdev/tequila, `shaders/native`, GPL-3.0).
cbuffer Roots : register(b0, space0) { uint4 c[5]; }
ByteAddressBuffer tables : register(t252, space1);
ByteAddressBuffer vertices_ : register(t3, space1);
ByteAddressBuffer bones_ : register(t0, space2);
#include "things.hlsli"

// (The place is `precise`: the depth pass before draws some of these pieces with a translated program, 3cb9c0c4c2b74d03, and the test against its
// depth is GREATER_EQUAL. A last bit less would let the ground through.)
struct Out {
    precise float4 pos : SV_Position;
    HALF4 c0 : COLOR0;
    HALF4 c1 : COLOR1;
    nointerpolation uint c3 : COLOR3;
    nointerpolation uint t20 : TEXCOORD20;
    float4 t0 : TEXCOORD0;
    float2 t1 : TEXCOORD1;
    float2 t2 : TEXCOORD2;
    HALF3 t3 : TEXCOORD3;
    HALF3 t4 : TEXCOORD4;
    HALF3 t13 : TEXCOORD13;
    HALF4 t5 : TEXCOORD5;
    HALF4 t6 : TEXCOORD6;
#ifdef SECOND_FRAME
    HALF3 t7 : TEXCOORD7;
    HALF3 t8 : TEXCOORD8;
#endif
    float3 t10 : TEXCOORD10;
    float t22 : TEXCOORD22;
    float4 t19 : TEXCOORD19;
};

[numthreads(128, 1, 1)]
[outputtopology("triangle")]
void main(uint tid : SV_GroupIndex, uint3 group : SV_GroupID, out vertices Out verts[128], out indices uint3 tris[128]) {
    // ---- The tables, and the heads of the vertex buffer's streams.
    const uint a0 = (c[2].x >> 5) << 2, a1 = (c[2].y >> 5) << 2, a2 = (c[2].z >> 5) << 2, cmd = c[3].y, bs = (c[4].z >> 28) & 12;
    const uint wUvs = tables.Load(a0 + 192), wTypes = tables.Load(a0 + 320), wFade = tables.Load(a0 + 340), wList = tables.Load(a0 + 344), wProps = tables.Load(a0 + 356);
    const uint4 w0 = tables.Load4(a1), w5 = tables.Load4(a1 + 20); const uint wCam = tables.Load(a1 + 36), wK = tables.Load(a2);
    const uint4 h0 = vertices_.Load4(0), h44 = vertices_.Load4(44); const uint hUv1 = vertices_.Load(16), hBone = vertices_.Load(32), hUv3 = vertices_.Load(60);
    const uint4 vbMin = vertices_.Load4(96); const float4 vbScale = asfloat(vertices_.Load4(112));

    // ---- What needs a word.
    const Buf what = buf(w0.x), mesh = buf(w5.x), world = buf(w5.z), shades = buf(w5.w), mats = buf(w0.w), cam = cbv(wCam), types = buf(wTypes), props = buf(wProps);
    const uint gid = group.x & 33554431u; uint piece;
    const uint2 head = mesh.L2(0);
    if ((cmd & 268435456u) != 0) { Buffer<float4> pieces = ResourceDescriptorHeap[cmd & 1023]; piece = WaveReadLaneFirst(asuint(pieces[((cmd >> 6) & 2097136u) + gid].x)) & 65535u; }
    else piece = (head.x & 131071u) > gid ? gid : 0;
    const uint prop = buf(w0.z).L(20) * 48;
    const uint2 boneBase = what.L2(48); const uint listAt = what.L(116), listOf = what.L(84), shadeBase = shades.L(1024);
    const float3 k180 = asfloat(cbv(wK).L3(180));

    // ---- The piece.
    const uint idxHead = ((head.x << 4) & 2097136u) | 12u;
    const uint2 desc = mesh.L2((piece << 4) | 12u);
    const uint nv = (desc.x & 127) + 1, np = bits(desc.x, 7, 7) + 1;
    const uint type = (props.L(prop + 36) >> 16) * 1580, matrix_ = (props.L(prop | 4) >> 16) * 96 + (uint)k180.x * 12;

    const uint vAt = (tid << 1) + (((((desc.x << 2) & 65536u) | (desc.y & 65535u)) << 1) + idxHead) + (head.y << 2);
    const uint vWord = mesh.L(vAt & 2147483644u), vtx = (vAt & 2) != 0 ? vWord >> 16 : vWord & 65535u;
    const uint tri = mesh.L(((((desc.x << 1) & 65536u) | (desc.y >> 16)) + tid) * 4 + idxHead);
    const uint mode = types.L(type + 944); const Buf uvs = buf(wUvs);
    const bool turned = !(k180.x < 0);
    const float3 u0 = turned ? asfloat(uvs.L3(matrix_)) : float3(1, 0, 0), u1 = turned ? asfloat(uvs.L3(matrix_ + 48)) : float3(0, 1, 0);

    SetMeshOutputCounts(nv, min(np, 128));
    if (tid < min(np, 128)) { const uint3 t = uint3(tri & 127, bits(tri, 7, 7), bits(tri, 14, 7)); tris[tid] = all(t < nv) ? t : uint3(0, 0, 0); }
    if (tid >= nv) return;

    // ---- The vertex, all of it.
#ifdef FOUR_BONES
    const uint2 boneWord = vertices_.Load2(place(hBone, vtx)); const uint weightWord = vertices_.Load(place(vertices_.Load(24), vtx));
#else
    const uint boneAt = ((hBone >> 7) & 33554428u) + (vtx << (bits(head.x, 17, 5)));
    const uint boneWord = vertices_.Load(boneAt & 4294967292u);
#endif
    const uint2 pw = vertices_.Load2(place(h0.x, vtx)); const uint4 cw = vertices_.Load4(place(h0.y, vtx)); const uint nw = vertices_.Load(place(h0.z, vtx));
    const uint2 uw0 = vertices_.Load2(place(h0.w, vtx)), uw1 = vertices_.Load2(place(hUv1, vtx)), uw2 = vertices_.Load2(place(h44.w, vtx)), uw3 = vertices_.Load2(place(hUv3, vtx));
    const uint sw = vertices_.Load(place(h44.x, vtx)), c1w = vertices_.Load(place(h44.y, vtx)), c2w = vertices_.Load(place(h44.z, vtx));

    // ---- What hangs on it: which bone, which shade, which material.
#ifdef FOUR_BONES
    uint4 bone; float4 much; fourBones(hBone, boneWord, weightWord, bone, much);
#else
    const uint count = bits(head.x, 17, 12);
    uint bone = (head.x & 1610612736u) == 1610612736u ? count : (count != 0 ? 65535u : 255u) & (boneWord >> (24 & (boneAt << 3)));
#endif
    const float4 col = (h0.y & 15) == 6 ? float4(unorm8(cw.x & 255), unorm8(bits(cw.x, 8, 8)), unorm8(bits(cw.x, 16, 8)), unorm8(cw.x >> 24)) : asfloat(cw);
    const float4 col1 = float4(unorm8(c1w & 255), unorm8(bits(c1w, 8, 8)), unorm8(bits(c1w, 16, 8)), unorm8(c1w >> 24));
    const uint part = (uint)(255 * col.w), mat = (uint)(255 * col1.w); const Buf list = buf(wList);
#ifdef FOUR_BONES
    if (listAt != 0xffffffffu) {
        const uint4 want = listOf + bone, o = listAt + ((want >> 2) & 1020); const uint4 listed = uint4(list.L(o.x), list.L(o.y), list.L(o.z), list.L(o.w));
        bone = uint4(loaded(want.x, listed.x), loaded(want.y, listed.y), loaded(want.z, listed.z), loaded(want.w, listed.w));
    }
#else
    if (listAt != 0xffffffffu) bone = loaded(listOf + bone, list.L(listAt + (((listOf + bone) >> 2) & 1020)));
#endif
    const uint own = types.L(type + 876 + ((part >> 3) & 536870908u)) & (1u << (part & 31)), shadeAt = shades.L(part << 2), matWord = mats.L((mat << 4) + 12);
    bone &= 4095;
    const uint shade = 256 > shadeAt ? shadeAt : 0;

    // ---- The bones, and what only the end needs.
#ifdef FOUR_BONES
    const uint4 now_ = (boneBase.x + bone) * 48 + bs, then_ = (boneBase.y + bone) * 48 + bs;
    float4 b0, b1, b2, d0, d1, d2; blended(now_, then_, much, b0, b1, b2, d0, d1, d2);
#else
    const uint now_ = (boneBase.x + bone) * 48 + bs, then_ = (boneBase.y + bone) * 48 + bs;
    const float4 b0 = asfloat(bones_.Load4(now_)), b1 = asfloat(bones_.Load4(now_ + 16)), b2 = asfloat(bones_.Load4(now_ + 32));
    const float4 d0 = asfloat(bones_.Load4(then_)), d1 = asfloat(bones_.Load4(then_ + 16)), d2 = asfloat(bones_.Load4(then_ + 32));
#endif
    const uint fade = buf(wFade).L((shadeBase + (shade & 255)) * 100 + 52);
    const float3 m0 = asfloat(world.L3(0)), m1 = asfloat(world.L3(16)), m2 = asfloat(world.L3(32)), m3 = asfloat(world.L3(48));
    const float4 n0 = asfloat(world.L4(64)), n1 = asfloat(world.L4(80)), n2 = asfloat(world.L4(96)), n3 = asfloat(world.L4(112));
    const float4 p0 = asfloat(cam.L4(352)), p1 = asfloat(cam.L4(368)), p2 = asfloat(cam.L4(384)), p3 = asfloat(cam.L4(400)), q0 = asfloat(cam.L4(416)), q1 = asfloat(cam.L4(432)), q2 = asfloat(cam.L4(448)), q3 = asfloat(cam.L4(464));
    const float2 jitter = asfloat(buf(w5.y).L2(68));

    // ---- Where it is, now and in the frame before.
    const float px = vbScale.x * (float)(pw.x >> 8) + asfloat(vbMin.x), py = vbScale.y * (float)((pw.x & 255) | ((pw.y << 8) & 16776960u)) + asfloat(vbMin.y), pz = vbScale.z * (float)(pw.y >> 16) + asfloat(vbMin.z);
    const float3 local = vbMin.w == 0 ? float3(pz, py, px) : vbMin.w == 1 ? float3(py, pz, px) : float3(px, py, pz);
#define ON_BONE(b) (b.w + ((b.z * local.z) + ((b.y * local.y) + (local.x * b.x))))
    const float3 r = float3(ON_BONE(b0), ON_BONE(b1), ON_BONE(b2)), o = float3(dot3(d0.xyz, local) + d0.w, dot3(d1.xyz, local) + d1.w, dot3(d2.xyz, local) + d2.w);
    const float3 at = m3 + ((m2 * r.z) + ((m1 * r.y) + (m0 * r.x)));
    const float4 was = n3 + mad(n2, o.z, mad(n1, o.y, n0 * o.x)), clip = mad(q3, was.w, mad(q2, was.z, mad(q1, was.y, q0 * was.x)));

    // ---- Its directions.
    float3 N, T; directions(nw, N, T);
    const float3 U = float3(mad(unorm10(sw & 1023), 2, -1), mad(unorm10(bits(sw, 10, 10)), 2, -1), mad(unorm10(bits(sw, 20, 10)), 2, -1));
    const float side = (nw & 1073741824u) != 0 ? -1 : 1;
#define ALONG_BONE(v) float3(dot3(b0.xyz, v), dot3(b1.xyz, v), dot3(b2.xyz, v))
#define IN_WORLD(v) unit(mad(m2, v.z, mad(m1, v.y, m0 * v.x)))
    const float3 nb = ALONG_BONE(N), tb = ALONG_BONE(T), ub = ALONG_BONE(U);
    const float3 nw3 = IN_WORLD(nb), tw = IN_WORLD(tb), bt = unit(crossed(tw, nw3, side));

    const float turn = turnOf(tb, nb, ub, side);

    const float2 uv0 = uvOf(h0.w, uw0, vbScale.w), uv1 = uvOf(hUv1, uw1, vbScale.w), uv2 = uvOf(h44.w, uw2, vbScale.w);
#define PLACED(uv) float2(mad(k180.y, u0.z, mad(u0.x, uv.x, u0.y * uv.y)), mad(k180.z, u1.z, mad(u1.x, uv.x, u1.y * uv.y)))
    Out v;
    v.pos = p3 + ((p2 * at.z) + ((p1 * at.y) + (p0 * at.x)));
    v.c0 = halves(float4(mode == 2 ? float3(unorm8(c2w & 255), unorm8(bits(c2w, 8, 8)), unorm8(bits(c2w, 16, 8))) : mode == 1 ? col1.xyz : col.xyz, mode == 1 ? col1.w : mode == 0 ? col.w : saturate(f16tof32(fade >> 16) + saturate(N.z))));
    v.c1 = halves(float4(col1.xyz, 0));
    v.c3 = (mat << 8) | shade | (own != 0 ? 4278190080u : (matWord << 24) + 4278190080u) | (own != 0 ? 16711680u : 16711680u & (16711680u + (16711680u & (matWord << 8))));
    v.t20 = 0;
    v.t0 = float4(PLACED(uv0), PLACED(uv1));
    v.t1 = PLACED(uv2);
    v.t2 = uvOf(hUv3, uw3, vbScale.w);
    v.t3 = halves(at);
    v.t4 = halves(nw3);
    v.t13 = halves(N);
    v.t5 = halves(float4(tw, side));
    v.t6 = halves(float4(bt, turn));
#ifdef SECOND_FRAME
    const float3 uw = IN_WORLD(ub); const uint sw2 = sw >> 30; const float fs = (float)sw2;
    v.t7 = halves(uw);
    v.t8 = halves(unit(crossed(uw, nw3, mad(sw2 == 3 ? 1 : fs * 0.33203125 + fs * 0.00130208337, 2, -1))));
#endif
    v.t10 = local;
    v.t22 = 0;
    v.t19 = float4(jitter.x * (clip.x * 0.5), jitter.y * (-0.5 * clip.y), clip.z, clip.w);
    verts[tid] = v;
}
