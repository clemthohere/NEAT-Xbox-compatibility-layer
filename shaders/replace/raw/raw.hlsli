// No filter for the sun's shadows: the body of the raw versions of the game's two blurs (c256ba4a5ae07ebe, X, and
// 58eaf4a171102e0a, Y), which run in place of those while DLSS Ray Reconstruction upscales, for it to clean the picture by
// itself (crates/larp-gpu/src/raw_shadows.rs). Each pixel keeps what its own ray found, lit or dark. Ray Reconstruction
// averages the noise of single rays over the frames, but takes for part of the scene what a filter has smeared over
// several pixels.
// X passes each word on; Y stores the game's word for lit or dark (raw_sun_lit), with the greatest count: 0x0fff where lit,
// 0x0f00 where dark.
#include "../sun_blur.hlsli"

// Decode a word left by the traces:
// - 0x0f00..0x0fff: already a final packed word from the raw sun traces (including multi-spp fractional visibility);
//   pass through unchanged.
// - bit 15 set (0xffff / 0x8000): legacy raw binary markers; map to 0x0fff / 0x0f00.
// - anything else: the game's own word (e.g. far-cascade shadow map from eab96ed5 or non-raw trace); keep unchanged.
uint raw_sun_word(uint word)
{
    if ((word & 0xff00u) == 0x0f00u)
    {
        return word;
    }
    if ((word & 0x8000u) != 0u)
    {
        return (word == 0xffffu) ? 0x0fffu : 0x0f00u;
    }
    return word;
}

[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint2 pixel = group.xy * 8u + uint2(lane & 7u, lane >> 3u);
    uint pass_table = ud[1].y;
    Texture2D<uint4> words = ResourceDescriptorHeap[table_slot(pass_table, 0x40u)];
    RWTexture2D<float4> words_out = ResourceDescriptorHeap[table_slot(pass_table, 0xa0u)];
    uint word = words.Load(int3(pixel, 0)).x;  // 0 past the picture's edge, where the store does nothing
#if SUN_BLUR_AXIS == 1
    word = raw_sun_word(word);
#endif
    words_out[pixel] = asfloat(word).xxxx;
}
