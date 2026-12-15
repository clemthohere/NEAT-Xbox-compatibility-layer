// Raw lamp shadows, for DLSS Ray Reconstruction to clean with the rest of the picture: the switches and helpers of the
// lamp-shadow traces (96ccb14ef981fd85, 0e64f14fae060d04, 002e93a6cc2aa355, dbdbf36298727135). Ours, not the console's.
// Ray Reconstruction wants each pixel's own noisy sample, so with LAMP_RAW the traces store this frame's ray, 0 or 1, in
// every pixel, with no history blend, no mean of rays and no fill from other lanes, and the blur after them
// (b1eb5db361c10621, c07823591d4c66c0) passes each pixel on as it is. Without LAMP_RAW every program is as before.
//
// LAMP_EVERY, with LAMP_RAW:
//   1  every pixel of a traced tile traces its own ray each frame, at every rate (the default);
//   0  a lane traces one pixel of its cell, as the program chooses it, and the cell's other pixels copy that ray;
//   2  as 1, but where a tile's first rays (one a lane) all agree, each lane traces one more pixel, its program's own,
//      and its cell's other pixels copy that ray.
// LAMP_SURE: how many rays of a tile must agree, counted over consecutive frames, before the tile is stored as a constant
// 0 or 255 (below, lamp_constant).
//
// Include after reset_rays.hlsli (reset_slot, reset_load).
#ifndef RAW_LAMPS_HLSLI
#define RAW_LAMPS_HLSLI

#ifndef LAMP_RAW
#define LAMP_RAW 0
#endif
#ifndef LAMP_EVERY
#define LAMP_EVERY 1
#endif
#ifndef LAMP_SURE
#define LAMP_SURE 512u
#endif

// The highest step of the count kept in a constant tile's value (lamp_constant): 15 / 255 at most off the true 0 or 255.
static const uint LAMP_TOP = 15u;

// The programs' changes, as macros that leave the program's own expression where LAMP_RAW is off.
// LAMP_NOISE: the light-sample noise index (lamp_noise_index). LAMP_SPREAD: the test that makes a tile constant when its
// values spread less than a threshold; a tile whose values differ always gets a page, so no shadow edge is made flat.
// LAMP_CONST: the word of a constant tile (lamp_constant). LAMP_PIXEL: pixel p's value, its own ray where it traced one
// (the loop at the traced pixel), else the lane's ray. LAMP_COUNT: how many of its pixels a lane traced.
#if LAMP_RAW
#define LAMP_NOISE(old, pixel, light, frame) lamp_noise_index(pixel, light, frame)
#define LAMP_SPREAD(same, old) ((!(same)) || (old))
#define LAMP_CONST(agree, value, mean, prev, rays) lamp_constant(agree, value, mean, prev, rays)
#else
#define LAMP_NOISE(old, pixel, light, frame) (old)
#define LAMP_SPREAD(same, old) (old)
#define LAMP_CONST(agree, value, mean, prev, rays) (value)
#endif
#if LAMP_RAW && LAMP_EVERY
#define LAMP_PIXEL(p, own) ((((lamp_done >> (p)) & 1u) != 0u) ? ((((lamp_rays >> (p)) & 1u) != 0u) ? 1065353216u : 0u) : (own))
#define LAMP_COUNT countbits(lamp_done)
#else
#define LAMP_PIXEL(p, own) (own)
#define LAMP_COUNT 1u
#endif

// The index of a pixel's light-sample noise word, in the table the programs read it from (table 0 +1312: 8 slices of
// 128 x 128 words). The programs take a slice for 2, 4 or 8 frames running, and frame 0's slice in a tile that came in
// flagged; that is fine for one traced pixel in a cell whose choice of pixel moves, but a pixel that traces every frame
// would take the same sample frame after frame. Here the slice is the frame's own (frame mod 8), and every 8 frames the
// whole table moves by an odd step on each axis, so a pixel's sample comes back after 8 x 128 = 1024 frames. The light
// moves it by another odd step, so two lights at one pixel take different samples unless their record numbers differ by
// a multiple of 128. Pixels of one cell take their own coordinates, so they never share a word within 128 pixels.
uint lamp_noise_index(uint2 pixel, uint light, uint frame)
{
    uint k = frame >> 3u;
    uint x = (pixel.x + k * 97u + light * 59u) & 127u;
    uint y = (pixel.y + k * 73u + light * 37u) & 127u;
    return ((frame & 7u) << 14u) | (y << 7u) | x;
}

// The tile's word in last frame's table (table 1 +320), at the place the light's tile had last frame, as the history reads
// it but without motion: the light's last slot `slot` (record +52), its last offsets (table 1 +160) and its last range of
// columns (table 1 +128). 0xFFFFFFFF where the light casts no traced shadow, had no slot, or the tile was outside it.
uint lamp_prev_value(uint table1, bool casts, uint slot, uint2 tile)
{
    if (!casts || (slot >= 511u))
    {
        return 4294967295u;
    }
    uint bounds = reset_slot(table1, 128u);
    uint offsets = reset_slot(table1, 160u);
    uint x = tile.x << 3u;
    if ((reset_load(bounds, slot << 3u) > x) || (reset_load(bounds, (slot << 3u) + 4u) < x))
    {
        return 4294967295u;
    }
    int px = int(reset_load(offsets, slot << 3u) + x);
    int py = int(reset_load(offsets, (slot << 3u) + 4u) + (tile.y << 3u));
    Texture2D<float4> last = ResourceDescriptorHeap[min(reset_slot(table1, 320u), 999999u)];
    uint w, h;
    last.GetDimensions(w, h);
    int tx = px / 8;
    int ty = py / 8;
    if ((px < 0) || (py < 0) || (uint(tx) >= w) || (uint(ty) >= h))
    {
        return 4294967295u;
    }
    return asuint(last.Load(int3(tx, ty, 0)).x);
}

// The word a tile stores when the program makes it constant. The programs make a tile constant when its 64 values are
// equal, or when their spread is below a threshold, or when no page is left; with raw rays the threshold is 0 (the
// callers), so `agree` says the 64 values are equal: every ray of the tile this frame said 0, or every ray said 1.
//
// A constant 0 is not harmless: the classifier (2620618869072a85) counts last frame's 0 words around a tile, lowers its
// weight and can stop tracing it, and a tile that is not traced stays 0. So a dark tile is confirmed only when LAMP_SURE
// rays in a row agreed, over consecutive frames: until then it stores the count of frames so far, 1 to LAMP_TOP (1/255
// to 15/255, which the lighting reads as nearly dark and the classifier as a tile with light), and 0 once enough frames
// agreed. A lit tile does the same downwards from 254, so a half-lit tile does not drop to the lowest rate either. A tile
// whose visibility is v becomes a wrong constant 0 with odds (1 - v)^LAMP_SURE: at 512 rays, 0.6% at v = 0.01 and
// 4e-12 at v = 0.05.
//
// `rays` is this frame's rays of the tile (0 where the light casts no traced shadow: its values are 1 by rule, not by
// chance); `prev` is lamp_prev_value. Where `agree` is false the tile was made constant for want of a page: it stores its
// mean, kept off 0, 255 and the counts.
uint lamp_constant(bool agree, uint value, float mean, uint prev, uint rays)
{
    if (!agree)
    {
        return clamp(uint(mad(mean, 255.0f, 0.5f)), LAMP_TOP + 1u, 254u - LAMP_TOP);
    }
    if (rays == 0u)
    {
        return value;
    }
    uint need = min((LAMP_SURE + rays - 1u) / rays, LAMP_TOP + 1u);
    if (need <= 1u)
    {
        return value;
    }
    if (value == 0u)
    {
        if (prev == 0u)
        {
            return 0u;
        }
        uint c = ((prev >= 1u) && (prev <= LAMP_TOP)) ? prev : 0u;
        return ((c + 1u) >= need) ? 0u : (c + 1u);
    }
    if (value == 255u)
    {
        if (prev == 255u)
        {
            return 255u;
        }
        uint c = ((prev >= (255u - LAMP_TOP)) && (prev <= 254u)) ? (255u - prev) : 0u;
        return ((c + 1u) >= need) ? 255u : (254u - c);
    }
    return value;
}

#endif
