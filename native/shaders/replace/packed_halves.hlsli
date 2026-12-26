// For the versions built with PACKED_HALVES: values the title's mesh programs have in 16 bits arrive two to a dword, as they do on the console
// (`larp_shader::emit::translate_packed`), and are weighed here. The card then holds more groups of the mesh program at a time.
// From Tequila (github.com/recompdev/tequila, `shaders/native-replace`, GPL-3.0).
#ifndef PACKED_HALVES_HLSLI
#define PACKED_HALVES_HLSLI

float4 halves_of(uint2 x) { return f16tof32(uint4(x.x, x.x >> 16, x.y, x.y >> 16)); }

float4 weighed_halves(uint2 a, uint2 b, uint2 c, float3 bary)
{
    const float4 at = halves_of(a);
    return mad(halves_of(c) - at, bary.z, mad(halves_of(b) - at, bary.y, at));
}

// Element `name` of the entry point's parameter `p`, whose weights are `p.bary`.
#define WEIGHED(p, name) weighed_halves(GetAttributeAtVertex(p.name, 0), GetAttributeAtVertex(p.name, 1), GetAttributeAtVertex(p.name, 2), p.bary)

#endif
