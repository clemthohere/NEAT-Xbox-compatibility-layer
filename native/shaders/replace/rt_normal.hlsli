// Packed unit geometric normals in the host ray-tracing pool (u254 space1; crates/larp-gpu/src/rt.rs).
//
// Each triangle is stored as one uint (4 bytes instead of 36 bytes of raw vertex positions):
// signed 16-bit octahedral encoding of normalize(cross(normalize(p1 - p0), normalize(p2 - p0)))
// in [-32767, +32767] per component, with RT_ZERO_NORMAL (0x80008000u) for degenerate triangles.
// Max angular error < 0.003 deg (~4.3e-5 rad).

#define RT_ZERO_NORMAL 0x80008000u

float3 rt_unpack_normal(uint packed)
{
    if (packed == RT_ZERO_NORMAL)
        return float3(0.0f, 0.0f, 0.0f);
    int sx = int(packed << 16u) >> 16;
    int sy = int(packed) >> 16;
    float2 o = float2(sx, sy) * (1.0f / 32767.0f);
    float3 n = float3(o.x, o.y, 1.0f - abs(o.x) - abs(o.y));
    if (n.z < 0.0f)
    {
        float2 s = float2(n.x >= 0.0f ? 1.0f : -1.0f, n.y >= 0.0f ? 1.0f : -1.0f);
        n.xy = (1.0f - abs(n.yx)) * s;
    }
    return normalize(n);
}
