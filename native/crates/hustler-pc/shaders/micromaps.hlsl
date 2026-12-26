// What micromaps of leaves are made of (src/render/micromaps.rs): where a texture has holes, and which piece of it each triangle shows.
//
//   dxc -T cs_6_6 -E holes -Fo micromaps_holes.dxil micromaps.hlsl
//   dxc -T cs_6_6 -E places -Fo micromaps_places.dxil micromaps.hlsl
//
// `holes`: a bit for each of 1024 by 1024 cells of a texture: set where no sample in the cell gets an alpha of `least` or more, whichever of the
// first four levels it is taken from and however it is filtered. A sample mixes the texels around its place, so every texel is looked at that one
// in the cell may take a part of. (The texture is taken to go on beyond its edges. A sampler that stops there takes the texels at the edge, which
// lie in the cell as well.) Behind the bits comes a word that is nought if there is no texture at the slot.
//
// `places`: the three corners of each triangle in the texture, six floats. The corners' numbers lie in clusters and their places in the texture
// in a stream of the corners', the way the title's own programs read them (shaders/replace/sun_leaf_alpha.hlsli has the same lookup and says
// what the words are).
#define ROOT                                                                                                                                   \
    "RootFlags(CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED), RootConstants(num32BitConstants = 12, b0), UAV(u0), "                                       \
    "StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_POINT, addressU = TEXTURE_ADDRESS_WRAP, addressV = TEXTURE_ADDRESS_WRAP, addressW = TEXTURE_ADDRESS_WRAP)"

RWByteAddressBuffer to : register(u0);
SamplerState texel : register(s0);

static const uint CELLS = 1024;
static const uint LEVELS = 4;
// A sampler counts the place between two texels in steps of 1/256.
static const float STEP = 1.0 / 128;

cbuffer Looking : register(b0) {
    // The texture's slot, the alpha from which on something is there, where in `to` the bits go.
    uint image;
    float least;
    uint bits_at;
};

[RootSignature(ROOT)]
[numthreads(32, 1, 1)]
void holes(uint3 id : SV_DispatchThreadID) {
    Texture2D<float4> t = ResourceDescriptorHeap[image];
    uint levels = 0;
    uint2 sizes[LEVELS] = { uint2(0, 0), uint2(0, 0), uint2(0, 0), uint2(0, 0) };
    t.GetDimensions(0, sizes[0].x, sizes[0].y, levels);
    bool there = all(sizes[0] != 0);
    if (all(id == 0)) to.Store(bits_at + CELLS * CELLS / 8, there ? sizes[0].x | sizes[0].y << 16 : 0);
    levels = min(levels, LEVELS);
    uint l;
    for (l = 1; l < levels; ++l) sizes[l] = max(sizes[0] >> l, 1);
    uint bits = 0;
    for (uint i = 0; i < 32 && there; ++i) {
        float2 cell = float2(32 * id.x + i, id.y);
        bool hole = true;
        for (l = 0; l < levels && hole; ++l) {
            float2 many = float2(sizes[l]) / CELLS;
            int2 first = int2(floor(cell * many - 0.5 - STEP)), last = int2(floor((cell + 1) * many - 0.5 + STEP)) + 1;
            for (int y = first.y; y <= last.y && hole; ++y)
                for (int x = first.x; x <= last.x && hole; ++x) hole = t.SampleLevel(texel, (float2(x, y) + 0.5) / float2(sizes[l]), l).w < least;
        }
        bits |= uint(hole) << i;
    }
    to.Store(bits_at + 4 * (CELLS / 32 * id.y + id.x), bits);
}

cbuffer Placing : register(b0) {
    // Triangles, and where in `to` the first one's places go.
    uint count, places_at;
    // The slots with the corners' numbers and with their streams, and how many bytes in front of the title's their views begin.
    uint numbers, numbers_shift, streams, streams_shift;
    // The first corner and the last change places.
    uint turned, unused;
    // Factors and what is added.
    float4 fit;
};

uint number_word(uint at) {
    ByteAddressBuffer b = ResourceDescriptorHeap[numbers];
    return b.Load(numbers_shift + (at & ~3u));
}
uint stream_word(uint at) {
    ByteAddressBuffer b = ResourceDescriptorHeap[streams];
    return b.Load(streams_shift + (at & ~3u));
}
uint corner_at(uint at) { return (number_word(at) >> (8 * (at & 2))) & 0xffff; }

[RootSignature(ROOT)]
[numthreads(64, 1, 1)]
void places(uint3 id : SV_DispatchThreadID) {
    if (id.x >= count) return;
    uint words = ((number_word(0) << 4) & 0x1ffff0) | 12;
    uint t = number_word(words + 4 * id.x);
    uint cluster = 12 + ((t >> 17) & 0x7ff0);
    uint list = words + (number_word(4) << 2) + ((((number_word(cluster) << 2) & 0x10000) | (number_word(cluster + 4) & 0xffff)) << 1);
    uint3 c = uint3(corner_at(list + ((t << 1) & 254)), corner_at(list + ((t >> 6) & 254)), corner_at(list + ((t >> 13) & 254)));
    if (turned != 0) c = c.zyx;

    uint stream = stream_word(12), stride = (stream >> 3) & 60, first = (stream >> 7) & 0x1fffffc;
    bool floats = (stream & 15) == 2;
    float scale = asfloat(stream_word(124));
    for (uint i = 0; i < 3; ++i) {
        uint at = first + stride * c[i], w = stream_word(at);
        float2 place = floats ? asfloat(uint2(w, stream_word(at + 4))) : scale * max(float2(int(w << 16) >> 16, int(w) >> 16) / 32767.0, -1);
        to.Store2(places_at + 24 * id.x + 8 * i, asuint(place * fit.xy + fit.zw));
    }
}
