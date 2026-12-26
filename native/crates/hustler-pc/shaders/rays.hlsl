// What a ray-tracing structure is built of, in forms a PC's builder takes, and what its hits are looked up in (src/render/rays.rs).
//
//   dxc -T cs_6_6 -E triangles -Fo rays_triangles.dxil rays.hlsl
//   dxc -T cs_6_6 -E corners -Fo rays_corners.dxil rays.hlsl
//   dxc -T cs_6_6 -E positions -Fo rays_positions.dxil rays.hlsl
//   dxc -T cs_6_6 -E instances -Fo rays_instances.dxil rays.hlsl
//
// `triangles`: packed triangles become the numbers of their corners, 16 bits each, three a triangle. A packed buffer begins with three words
// (how many blocks, in bits 0 to 16; how many triangles are described; one more), then come four words a block, a word a triangle, and the
// corners' numbers, 16 bits each. A triangle's word has its corners' places within a block (7 bits each) and above them the block's number;
// a block says from which of the numbers on its places count (bit 14 of its first word above the lower half of its second). A triangle that
// is not described, or has a corner past the last one, becomes three times corner 0: nothing a ray can hit.
//
// `corners`: positions in 8 bytes become three floats. The 32 bytes in front of the first say where counting begins (three floats), in which
// order the axes are, and how far a step is (three floats); a position is three numbers of steps, of 24, 24 and 16 bits. One that is no number
// or lies far out of any world is no number afterwards, which has the builder leave its triangles out, as the console's does.
//
// `positions`: a structure of the console's has its triangles in it, and a program that hit one reads its corners there, to know which way it
// faces. A PC's keeps them to itself, so that is kept beside it, in the pool all such programs share: how many geometries (one word), the
// first triangle of each and behind them how many there are in all, then a word a triangle: the direction of
// cross(normalize(p1 - p0), normalize(p2 - p0)) on an octahedron, 16 bits each way, or 0x80008000 where it has none
// (shaders/replace/rt_normal.hlsli reads it). Behind them all comes one word more: the leaves' entry of the structure (all ones: it has none).
//
// `instances`: for a structure of structures, where in the pool each instance's are: found by the address of its structure, in the list of
// places with an entry for every 256 bytes of the structures' memory. All ones: nowhere. The builder gets a copy of the descriptions in which
// an instance of a structure nobody built has none: it is left out, where with the address the card may never come back.
//
// An instance whose structure has leaves (bit 0 of its place, src/render/micromaps.rs) gets the same structure with micromaps in its stead, if
// there is one and the records of the instance's materials are those it was made by. An entry of `leaves`, of eight words: whose it is (the
// structure's number in the list of places), what there is of it (0 nothing, 1 it waits for its materials, 2 its double), for which geometries,
// the number made of their records, and the double's address. What was found goes to `seen`: whose entry it is, and the record of the instance's first
// geometry and one more, with bit 31 where the double was taken. A structure that moves has 3, or 4 when its micromaps are not right any more:
// then only the double moves along, so every instance gets that, and those the micromaps are not for have them switched off.
#define ROOT "RootConstants(num32BitConstants = 25, b0), SRV(t0), SRV(t1), UAV(u0), UAV(u1), SRV(t2), SRV(t3), UAV(u2)"

ByteAddressBuffer from : register(t0);
ByteAddressBuffer others : register(t1);
RWByteAddressBuffer to : register(u0);
RWByteAddressBuffer beside : register(u1);
ByteAddressBuffer leaves : register(t2);
ByteAddressBuffer records : register(t3);
RWByteAddressBuffer seen : register(u2);

cbuffer Unpacking : register(b0) {
    // Triangles, or corners.
    uint count;
    // Where the source begins, and where what may be read ends (bytes).
    uint at, end;
    // Triangles: numbers of corners lie below this. Corners: bytes from one to the next.
    uint most;
    // Triangles: the first corner and the last change places.
    uint turned;
};

// (`a` on four bytes. An address given to the card directly has no end of its own.)
uint word(uint a) { return a < end && end - a >= 4 ? from.Load(a) : 0; }
uint half_word(uint a) { return (word(a & ~3u) >> (8 * (a & 2))) & 0xffff; }

struct Packed {
    uint blocks, described, words, numbers;
};

uint3 triangle_at(Packed p, uint n) {
    if (n >= count || n >= p.described) return 0;
    uint t = word(p.words + 4 * n);
    uint block = t >> 21;
    if (block >= p.blocks) return 0;
    uint first = ((word(at + 12 + 16 * block) >> 14 & 1) << 16) + (word(at + 16 + 16 * block) & 0xffff);
    uint3 places = first + uint3(t & 0x7f, (t >> 7) & 0x7f, (t >> 14) & 0x7f);
    if (turned != 0) places = places.zyx;
    uint3 c = uint3(half_word(p.numbers + 2 * places.x), half_word(p.numbers + 2 * places.y), half_word(p.numbers + 2 * places.z));
    return any(c >= most) ? 0 : c;
}

// Two triangles a thread: six numbers are three whole words, so no two threads write the same one.
[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void triangles(uint3 id : SV_DispatchThreadID) {
    if (2 * id.x >= count) return;
    Packed p;
    p.blocks = word(at) & 0x1ffff;
    p.described = word(at + 4);
    p.words = at + 12 + 16 * p.blocks;
    if (p.words >= end || p.described > (end - p.words) / 4) p.described = 0;
    p.numbers = p.words + 4 * p.described;
    uint3 a = triangle_at(p, 2 * id.x), b = triangle_at(p, 2 * id.x + 1);
    to.Store3(12 * id.x, uint3(a.x + (a.y << 16), a.z + (b.x << 16), b.y + (b.z << 16)));
}

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void corners(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    float3 begin = asfloat(uint3(word(at), word(at + 4), word(at + 8)));
    float3 far_a_step = asfloat(uint3(word(at + 16), word(at + 20), word(at + 24)));
    uint order = word(at + 12), v = at + 32 + most * id.x;
    uint low = word(v), high = word(v + 4);
    float3 p = float3(low >> 8, ((high & 0xffff) << 8) + (low & 0xff), high >> 16) * far_a_step + begin;
    uint3 bits = asuint(order == 0 ? p.zyx : order == 1 ? p.yzx : p);
    // (1e10, as bits: a comparison of floats may be taken for one of numbers.)
    to.Store3(12 * id.x, any((bits & 0x7fffffff) > 0x501502f9) ? 0x7fc00000 : bits);
}

cbuffer Keeping : register(b0) {
    // How the geometry lies in its structure's space.
    float4 rows[3];
    // Its triangles, the number of its first one among all, which geometry it is, and of how many.
    uint here, first, geometry, geometries;
    // Its corners: the API's format, bytes from one to the next, where they begin in `from`, how many.
    uint format, stride, corners_at, corners_all;
    // Their numbers: bytes each (0: they count themselves), where they begin in `others`. Where in the pool all this goes. Triangles in all.
    uint number_bytes, numbers_at, place, all_triangles;
    // The structure's entry of the leaves (all ones: none).
    uint leaf;
};

uint bits_at(uint a, uint n) { return (from.Load(a & ~3u) >> (8 * (a & 3))) & ((1u << n) - 1); }
float3 three(uint a, uint n) { return float3(bits_at(a, n), bits_at(a + n / 8, n), bits_at(a + n / 4, n)); }
float3 of_one(float3 v, uint n) { return v / float((1u << n) - 1); }
float3 of_both(float3 v, uint n) {
    float turn = float(1u << (n - 1));
    return max(select(v >= turn, v - 2 * turn, v) / (turn - 1), -1);
}
static const float3 FLAT = float3(1, 1, 0);

// As the API reads a corner of its formats: a missing third number is none.
float3 corner(uint n) {
    uint a = corners_at + stride * min(n, corners_all - 1);
    switch (format) {
        case 6: return asfloat(from.Load3(a));
        case 10: return f16tof32(uint3(three(a, 16)));
        case 11: return of_one(three(a, 16), 16);
        case 13: return of_both(three(a, 16), 16);
        case 34: return float3(f16tof32(uint2(bits_at(a, 16), bits_at(a + 2, 16))), 0);
        case 35: return of_one(float3(bits_at(a, 16), bits_at(a + 2, 16), 0), 16);
        case 37: return of_both(float3(bits_at(a, 16), bits_at(a + 2, 16), 0), 16);
        case 24: { uint w = from.Load(a); return float3(w & 0x3ff, (w >> 10) & 0x3ff, (w >> 20) & 0x3ff) / 1023.0; }
        case 28: return of_one(three(a, 8), 8);
        case 31: return of_both(three(a, 8), 8);
        case 49: return of_one(float3(bits_at(a, 8), bits_at(a + 1, 8), 0), 8);
        case 51: return of_both(float3(bits_at(a, 8), bits_at(a + 1, 8), 0), 8);
    }
    return 0;
}

uint number(uint n) {
    if (number_bytes == 0) return n;
    uint a = numbers_at + number_bytes * n;
    return number_bytes == 4 ? others.Load(a) : (others.Load(a & ~3u) >> (8 * (a & 2))) & 0xffff;
}

uint facing(float3 a, float3 b) {
    static const uint NOWHERE = 0x80008000;
    float along_a = dot(a, a), along_b = dot(b, b);
    if (!(along_a > 0 && along_b > 0)) return NOWHERE;
    float3 n = cross(a * rsqrt(along_a), b * rsqrt(along_b));
    float size = dot(n, n);
    if (!(size > 0 && size < 3.4e38)) return NOWHERE;
    n *= rsqrt(size);
    float2 o = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    if (n.z < 0) o = (1 - abs(o.yx)) * select(o >= 0, float2(1, 1), float2(-1, -1));
    int2 q = clamp(int2(round(o * 32767)), -32767, 32767);
    return (uint(q.x) & 0xffff) | uint(q.y) << 16;
}

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void positions(uint3 id : SV_DispatchThreadID) {
    if (id.x == 0) {
        to.Store(place + 4 + 4 * geometry, first);
        if (geometry == 0) to.Store(place, geometries);
        if (geometry + 1 == geometries) {
            to.Store(place + 4 + 4 * geometries, all_triangles);
            to.Store(place + 4 * (geometries + 2) + 4 * all_triangles, leaf);
        }
    }
    if (id.x >= here) return;
    float3 p[3];
    for (uint c = 0; c < 3; ++c) {
        float4 v = float4(corner(number(3 * id.x + c)), 1);
        p[c] = float3(dot(rows[0], v), dot(rows[1], v), dot(rows[2], v));
    }
    to.Store(place + 4 * (geometries + 2) + 4 * (first + id.x), facing(p[1] - p[0], p[2] - p[0]));
}

// What the list of places says of memory without a structure, and of one whose triangles are not kept.
static const uint NOBODY = 0xffffffff, UNKEPT = 0xfffffffe;

cbuffer Finding : register(b0) {
    // How many instances, where their descriptions begin in `from`, where in the pool the answers go (all ones: nobody asks).
    uint many, descriptions, answers;
    // Where the structures' memory begins, and how many entries `others` has.
    uint low, high, entries;
    // How many entries `leaves` has (0: there are no micromaps), and where the materials' records begin and end in `records`.
    uint leaves_all, records_at, records_end;
};

static const uint RECORD = 116;

// The number of what counts in a record, on top of `sum` (src/render/micromaps_bake.rs, `COUNTS`).
uint with_record(uint sum, uint n) {
    static const uint2 COUNTS[10] = { uint2(0, 0x3db07), uint2(1, 0x60), uint2(3, 0x7ffffff), uint2(4, 0x7ffffff), uint2(13, 0x7ffffff),
                                      uint2(17, ~0u), uint2(18, ~0u), uint2(19, ~0u), uint2(20, ~0u), uint2(21, ~0u) };
    uint a = records_at + RECORD * n;
    if (a + RECORD > records_end) return ~sum;
    for (uint i = 0; i < 10; ++i) {
        sum ^= (records.Load(a + 4 * COUNTS[i].x) & COUNTS[i].y) * 0xcc9e2d51;
        sum = ((sum << 13) | (sum >> 19)) * 5 + 0xe6546b64;
    }
    return sum;
}

// An instance's last four words, with the double of its structure `n`, whose place in the pool is `place`, if there is one for it.
uint4 double_of(uint n, uint place, uint4 words) {
    // (Flags of an instance: all of it is solid, and its micromaps are switched off.)
    static const uint SOLID = 4 << 24, WITHOUT = 0x20 << 24;
    uint geometries = to.Load(place);
    uint leaf = to.Load(place + 4 * (geometries + 2) + 4 * to.Load(place + 4 + 4 * geometries));
    if (leaf >= leaves_all) return words;
    uint4 entry = leaves.Load4(32 * leaf);
    if (entry.x != n || entry.y == 0) return words;
    uint record = words.y & 0x3fff;
    bool same = entry.y == 2 || entry.y == 3;
    if (same) {
        uint sum = 0x9e3779b9;
        for (uint which = entry.z; which != 0; which &= which - 1) sum = with_record(sum, record + firstbitlow(which));
        same = sum == entry.w;
    }
    seen.Store2(8 * leaf, uint2(n, record + 1 | (same ? 0x80000000 : 0)));
    // (An instance that is to be solid as a whole stays so.)
    bool takes = same && (words.y & SOLID) == 0;
    bool moves = entry.y >= 3;
    if (takes || moves) words.zw = leaves.Load2(32 * leaf + 16);
    if (moves && !takes) words.y |= WITHOUT;
    return words;
}

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void instances(uint3 id : SV_DispatchThreadID) {
    if (id.x >= many) return;
    // (Three rows of a matrix, two words of numbers and flags, the address of its structure.)
    uint4 d[4];
    bool finite = true;
    for (uint i = 0; i < 4; ++i) {
        d[i] = from.Load4(descriptions + 64 * id.x + 16 * i);
        if (i < 3) finite = finite && all((d[i] & 0x7f800000) != 0x7f800000);
    }
    uint2 a = d[3].zw;
    uint n = (a.x - low) / 256;
    bool ours = a.y - high == (a.x < low ? 1 : 0) && n < entries && (a.x & 255) == 0;
    uint place = ours ? others.Load(4 * n) : NOBODY;
    bool leafy = place < UNKEPT && (place & 1) != 0;
    if (leafy) place &= ~1u;
    if (place == NOBODY || !finite) d[3].zw = 0;
    else if (leafy) d[3] = double_of(n, place, d[3]);
    for (uint j = 0; j < 4; ++j) beside.Store4(64 * id.x + 16 * j, d[j]);
    if (answers != NOBODY) to.Store(answers + 4 * id.x, place == UNKEPT ? NOBODY : place);
}
