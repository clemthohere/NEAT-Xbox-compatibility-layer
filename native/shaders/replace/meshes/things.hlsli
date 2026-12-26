// What the programs of things (as against plants) have in common: directions, colours and places of a vertex, and the bones it hangs on.
// From Tequila (github.com/recompdev/tequila, `shaders/native`, GPL-3.0).
#include "words.hlsli"

uint place(uint head, uint vtx) { return ((head >> 3) & 60) * vtx + ((head >> 7) & 33554428u); }
float2 uvOf(uint head, uint2 w, float s) { return (head & 15) == 2 ? asfloat(w) : float2(s * snorm16((int)(w.x << 16) >> 16), s * snorm16((int)w.x >> 16)); }
float unorm10(uint x) { float f = (float)x; return x == 1023 ? 1 : f * 0.0009765625 + f * 9.54606548e-07; }
float dot3(float3 a, float3 b) { return mad(a.z, b.z, mad(a.y, b.y, a.x * b.x)); }
float3 unit(float3 v) { return rsqrt(max(len2(v), TINY)) * v; }
float3 crossed(float3 t, float3 n, float s) { return float3(mad(t.y, n.z, -(t.z * n.y)) * s, mad(t.z, n.x, -(t.x * n.z)) * s, mad(t.x, n.y, -(t.y * n.x)) * s); }

// The number of a bone in what this thing has loaded: some are left out, and a list says which are there, sixteen to a word.
uint loaded(uint wanted, uint word) {
    const uint bit = 1u << (wanted & 15), group_ = wanted & 4294963200u, there = word & 65535u;
    return (there & bit) != 0 ? ((word >> 16) + countbits(there & (bit - 1)) + 1) | group_ : group_;
}

// The normal and the first direction of the texture, both in one word, in one of two ways.
void directions(uint nw, out float3 N, out float3 T) {
    if ((int)nw < 0) {
        const float2 e = float2(mad(0.000977517106 * (float)(nw & 1023), 2, -1), mad(0.000977517106 * (float)bits(nw, 10, 10), 2, -1));
        const float ang = mad((float)bits(nw, 20, 10), 0.00614192151, -3.14159274), z = (1 - abs(e.x)) - abs(e.y);
        const float2 xy = folded(e, z); const float l = rsqrt(mad(z, z, mad(xy.x, xy.x, xy.y * xy.y)));
        N = float3(xy, z) * l;
        const float s = 0 <= N.z ? 1 : -1; float a = mad(ang, 0.159154937, -trunc(0.159154937 * ang)); a = (a - round(a)) * 6.28318548;
        const float sn = sin(a), cs = cos(a), q = 1 / mad(z, l, s), sx = s * N.x, yq = mul0(N.y, q), xyq = yq * N.x;
        T = float3(mad(mad(mul0(N.x, q), sx, -1), cs, -(xyq * sn)), mad(s * xyq, cs, -(mad(yq, N.y, -s) * sn)), mad(sx, cs, -(N.y * sn)));
    } else {
        const float2 e = float2(mad(0.00392156886 * (float)(nw & 255), 2, -1), mad(0.00392156886 * (float)bits(nw, 8, 8), 2, -1)), g = float2(mad(0.0157480314, (float)bits(nw, 16, 7), -1), mad(0.0157480314, (float)bits(nw, 23, 7), -1));
        const float z = (1 - abs(e.x)) - abs(e.y), y = (1 - abs(g.x)) - abs(g.y);
        N = unit(float3(folded(e, z), z)); T = unit(float3(folded(g, y), y));
    }
}

// How far the second set of directions is turned from the first, in half turns.
float turnOf(float3 tb, float3 nb, float3 ub, float side) {
    const float cs_ = mad(ub.z, tb.z, mad(ub.x, tb.x, ub.y * tb.y));
    const float sn_ = mad(ub.z, mad(tb.x, nb.y, -(tb.y * nb.x)) * side, mad(ub.x, mad(tb.y, nb.z, -(tb.z * nb.y)) * side, ub.y * (mad(tb.z, nb.x, -(tb.x * nb.z)) * side)));
    const float ratio = mul0(sn_, 1 / cs_), size = abs(ratio); const bool steep = !(size <= 1);
    const float m = steep ? 1 / size : size, mm = m * m, poly = mad(mad(mad(mad(mm, 0.0208350997, -0.0851330012), mm, 0.180141002), mm, -0.330299497), mm, 0.999866009);
    float turn = steep ? mad(-m, poly, 1.57079637) : m * poly; turn = !(0 <= ratio) ? -turn : turn;
    turn = (sn_ < 0 && cs_ < 0 ? -3.14159274 + turn : 0 <= sn_ && cs_ < 0 ? 3.14159274 + turn : turn) * 0.318309873;
    turn = cs_ == 0 && 0 <= sn_ ? 0.5 : cs_ == 0 && sn_ < 0 ? -0.5 : turn;
    return turn;
}

// Up to four bones and how much each counts. (Behind the first that counts for nothing none is looked at: those stand for the first again.)
void fourBones(uint head, uint2 boneWord, uint weightWord, out uint4 bone, out float4 much) {
    bone = (head & 15) == 5 ? uint4(boneWord.x & 255, bits(boneWord.x, 8, 8), bits(boneWord.x, 16, 8), boneWord.x >> 24) : uint4(boneWord.x & 65535u, boneWord.x >> 16, boneWord.y & 65535u, boneWord.y >> 16);
    much = float4(unorm8(weightWord & 255), unorm8(bits(weightWord, 8, 8)), unorm8(bits(weightWord, 16, 8)), unorm8(weightWord >> 24));
    much.z = much.y != 0 ? much.z : 0; much.w = much.z != 0 ? much.w : 0; bone.yzw = select(much.yzw != 0, bone.yzw, bone.xxx);
}

// The rows of those bones, now and in the frame before.
void blended(uint4 now_, uint4 then_, float4 much, out float4 b0, out float4 b1, out float4 b2, out float4 d0, out float4 d1, out float4 d2) {
    float4 r[4][6]; uint j;
    [unroll] for (j = 0; j < 4; j++) { r[j][0] = asfloat(bones_.Load4(now_[j])); r[j][1] = asfloat(bones_.Load4(now_[j] + 16)); r[j][2] = asfloat(bones_.Load4(now_[j] + 32)); r[j][3] = asfloat(bones_.Load4(then_[j])); r[j][4] = asfloat(bones_.Load4(then_[j] + 16)); r[j][5] = asfloat(bones_.Load4(then_[j] + 32)); }
    b0 = much.x * r[0][0]; b1 = much.x * r[0][1]; b2 = much.x * r[0][2]; d0 = r[0][3] * much.x; d1 = r[0][4] * much.x; d2 = r[0][5] * much.x;
    [unroll] for (j = 1; j < 4; j++) if (much[j] != 0) { b0 = (much[j] * r[j][0]) + b0; b1 = (much[j] * r[j][1]) + b1; b2 = (much[j] * r[j][2]) + b2; d0 = mad(r[j][3], much[j], d0); d1 = mad(r[j][4], much[j], d1); d2 = mad(r[j][5], much[j], d2); }
}
