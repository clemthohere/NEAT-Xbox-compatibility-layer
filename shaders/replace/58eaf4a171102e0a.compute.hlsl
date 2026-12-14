// 58eaf4a171102e0a, compute: CS_DenoiseSpatialSeparableY_0e2554f4, the blur of the sun's shadow down the image's columns,
// on the output of c256ba4a5ae07ebe, which blurs along the rows. The filter, its departures from the console code, what
// was measured and the bindings are in that file's header; the body is sun_blur.hlsli. The offsets there are X's; here the
// taps are at 0x3f4-0x524, the store at 0x6b8.
//
// What Y does besides (0x52c-0x668): where the visibilities of the tile's blurred pixels are not all equal, the first of
// those pixels (the lowest lane), if the larger of its radii along the two axes is over 3 pixels, marks the 16x16 tile for
// the lighting, which filters the shadow again in marked tiles: unless bit 0x80 of the tile's byte in table 1 +0x80 is
// set, bit 0x4000 of dword 2 * tiles + tile of table 0 +0x780. The same here, the load and the store not atomic as on the
// console (the groups that share a tile all write the same bit). The console compares every lane's mean with the first
// lane's; here the least and the greatest of the means are compared, which is the same question.
// The new taps change the means, so a few percent of the marked tiles are others than before.
// On the card the translation also marks some tiles (11 to 67 of some 2500 to 3000 in several checks) whose first blurred
// pixel has no radius over 3; where looked at, a later pixel of the group has one. By the console code (0x580-0x5a4) the
// first decides, as here, and no tile that rule gives is missed. Why the translation differs is not established.
//
// Lanes: lane t of the console's wave of 64 is SV_GroupIndex t. What the lanes share is the three group words of that test,
// to which each host wave adds its part.

#define SUN_BLUR_AXIS 1
#include "sun_blur.hlsli"

// The tile's blurred pixels: the least and the greatest of their visibilities (as bits, which order as the values do: none
// is negative), and the first of them.
groupshared uint group_least;
groupshared uint group_greatest;
groupshared uint group_first;

[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    if (lane == 0u)
    {
        group_least = 0xffffffffu;
        group_greatest = 0u;
        group_first = 64u;
    }
    Blur blur = sun_blur(group.xy * 8u + uint2(lane & 7u, lane >> 3u));
    GroupMemoryBarrierWithGroupSync();

    // Each host wave adds its own part.
    uint least = WaveActiveMin(blur.blurred ? asuint(blur.mean) : 0xffffffffu);
    uint greatest = WaveActiveMax(blur.blurred ? asuint(blur.mean) : 0u);
    uint first = WaveActiveMin(blur.blurred ? lane : 64u);
    if (WaveIsFirstLane() && first < 64u)
    {
        InterlockedMin(group_least, least);
        InterlockedMax(group_greatest, greatest);
        InterlockedMin(group_first, first);
    }
    GroupMemoryBarrierWithGroupSync();

    // A tile whose blurred pixels are not all alike is marked for the lighting's filter, by its first blurred lane and that
    // lane's radii (0x4d4-0x67c).
    if (lane == group_first && group_least != group_greatest && blur.widest > 3.0f)
    {
        uint2 tile = blur.pixel >> 4u;
        Texture2D<uint4> tile_info = ResourceDescriptorHeap[table_slot(ud[1].y, 0x80u)];
        if ((tile_info.Load(int3(tile, 0)).x & 0x80u) == 0u)
        {
            Constants pass = constants_of(table_entry(ud[1].y, 0x00u), true);
            uint2 tiles = (uint2(constant2(pass, 0x44u)) + 15u) >> 4u;
            uint index = min(tile.y * tiles.x + tile.x + 2u * tiles.x * tiles.y, 134217727u);
            RWBuffer<float4> tile_flags = ResourceDescriptorHeap[table_slot(ud[1].x, 0x780u)];
            tile_flags[index] = asfloat(asuint(tile_flags[index].x) | 0x4000u).xxxx;
        }
    }
}
