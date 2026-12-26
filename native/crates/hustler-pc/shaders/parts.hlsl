// A dispatch of more groups in a row than a card takes, whose number the card itself wrote, as records of parts (src/render/parts.rs, whose
// `taken` and `part` say the same for a processor).
//
//   dxc -T cs_6_0 -E main -Fo parts.dxil parts.hlsl
#define ROOT "RootConstants(num32BitConstants = 2, b0), SRV(t0), UAV(u0)"

// The most groups in a row, how many parts there are, and the most groups in all of what is a dispatch and no leftover in memory.
static const uint MOST = 65535, PARTS = 4, ALL = 1u << 20;

cbuffer Places : register(b0) {
    // Where the numbers of groups stand in `from`, and where the parts' go in `to` (bytes).
    uint asked_at, parts_at;
};
ByteAddressBuffer from : register(t0);
RWByteAddressBuffer to : register(u0);

// (A PC runs none of a dispatch that has too many groups in any direction.)
uint3 taken(uint3 asked) {
    uint3 g = min(asked, MOST);
    if (g.y <= 1 && g.z <= 1 && asked.x <= PARTS * MOST) g.x = asked.x;
    // (Two of them fit in 32 bits, all three may not.)
    return g.z != 0 && g.x * g.y > ALL / g.z ? 0 : g;
}

uint part(uint x, uint n) {
    uint before = n * MOST;
    return x > before ? min(x - before, MOST) : 0;
}

[RootSignature(ROOT)]
[numthreads(4, 1, 1)]
void main(uint n : SV_GroupIndex) {
    uint3 g = taken(uint3(from.Load(asked_at), from.Load(asked_at + 4), from.Load(asked_at + 8)));
    to.Store3(parts_at + 12 * n, uint3(part(g.x, n), g.yz));
}
