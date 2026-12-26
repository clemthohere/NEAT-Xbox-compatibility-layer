// What the programs of this folder have in common: the words of the tables, and numbers as the title's vertices keep them.
// From Tequila (github.com/recompdev/tequila, `shaders/native`, GPL-3.0).
static const float TINY = 1.17549435e-38;

// A buffer behind a word of a table.
struct Buf {
    uint slot, base;
    uint L(uint at) { ByteAddressBuffer b = ResourceDescriptorHeap[slot]; return b.Load(base + at); }
    uint2 L2(uint at) { ByteAddressBuffer b = ResourceDescriptorHeap[slot]; return b.Load2(base + at); }
    uint3 L3(uint at) { ByteAddressBuffer b = ResourceDescriptorHeap[slot]; return b.Load3(base + at); }
    uint4 L4(uint at) { ByteAddressBuffer b = ResourceDescriptorHeap[slot]; return b.Load4(base + at); }
};
Buf buf(uint w) { Buf b; bool s = (int)w < 0; b.slot = min(s ? 606783u : w & 268435455u, 999999u); b.base = s ? w << 4 : (w >> 26) & 12u; return b; }
Buf cbv(uint w) { Buf b; bool s = (int)w < 0; b.slot = min(s ? 606783u : w & 268435455u, 999999u); b.base = s ? w << 4 : 0u; return b; }

float mul0(float x, float r) { return x == 0 ? 0 : x * r; }
float2 mul0(float2 x, float r) { return select(x == 0, 0, x * r); }
float3 mul0(float3 x, float r) { return select(x == 0, 0, x * r); }
float len2(float3 v) { return mad(v.z, v.z, mad(v.x, v.x, v.y * v.y)); }
// (To the bit: a place is made of what this gives, by a hash.)
float unorm8(uint x) { precise float f = (float)x, s = f * 0.00390625 + f * 1.53186284e-05; return x == 255 ? 1 : s; }
float snorm16(int x) {
    float f = (float)(uint)(x < 0 ? -x : x);
    return x <= -32767 ? -1 : x >= 32767 ? 1 : asfloat(asuint(f * 3.05175781e-05 + f * 9.31350996e-10) | (x < 0 ? 0x80000000u : 0u));
}
uint bits(uint x, uint from, uint n) { return (x >> from) & ((1u << n) - 1u); }
float2 folded(float2 e, float z) { float w = saturate(-z); return select(e >= 0, -w, w) + e; }

// Values the title has in half precision: two go to a word where the pair is packed (native/docs/PC_RENDER.md, "Outputs that nothing reads").
#ifdef PACKED_HALVES
#define HALF3 nointerpolation uint2
#define HALF4 nointerpolation uint2
uint2 halves(float3 v) { const uint3 h = f32tof16(v); return uint2(h.x | h.y << 16, h.z); }
uint2 halves(float4 v) { const uint4 h = f32tof16(v); return h.xz | h.yw << 16; }
#else
#define HALF3 float3
#define HALF4 float4
float3 halves(float3 v) { return f16tof32(f32tof16(v)); }
float4 halves(float4 v) { return f16tof32(f32tof16(v)); }
#endif
