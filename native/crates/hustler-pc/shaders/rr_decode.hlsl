cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    // bit 0: hit distance snapshot bound; bit 1: depth inverted (1 near); bit 2: depth bound;
    // bits 3..4: hit filter mode (0 = bilateral3, 1 = nearest, 2 = legacy);
    // bit 5: specular motion vectors; bit 6: the snapshot holds the mirror image's view depth
    uint flags;
    float near_plane;
    float far_plane;
    uint hit_width;
    uint hit_height;
    uint paths_say;             // with PATHS: the PATHS_ bits, 255ths of the relief from bit 8 on, of the quickness from bit 16 on
    float3 camera_right;
    float projection_x;
    float3 camera_up;
    float projection_y;
    float3 camera_forward;
    float padding2;
    // The last frame's camera axes in the world, w: this frame's eye along each
    // (a point x from this frame's eye is at dot(axis, x) + w in the last frame's view).
    float4 previous_right;
    float4 previous_up;
    float4 previous_forward;
    float2 previous_projection; // the last frame's view-to-clip [0][0] and [1][1]
    float2 mv_scale;            // a motion vector's value to render pixels (MV.Scale)
    uint layers;                // the LAYER_ bits (rrhit.rs)
    float water_bias;           // the water's roughness bias of the frame
    uint padding3;
    uint padding4;
};
#define LAYER_WATER 1u      // water_in, water_depth_in and water_hit_in are bound
#define LAYER_WATER_RAYS 2u // with LAYER_WATER: water_rays_in too
#define LAYER_GLASS 4u      // glass_in and glass_hit_in are bound
#define LAYER_GLASS_RAYS 8u // with LAYER_GLASS: glass_rays_in too
#define LAYER_ASIDE 16u     // the guides of what is behind the layers, whose place is only marked: 0 water, 0.5 glass in albedo_out.a (never set by rrdecode.rs, as in theirs)

static const float FAR = 65504.0;

Texture2D<float4> albedo_in : register(t0);
Texture2D<float4> normals_in : register(t1);
Texture2D<float4> specular_in : register(t2);
// The reflections' hit distance (rrhit.rs): active guide size (half at GI-High, full at GI-Ultra), signed metres in red
// (with bit 6 of flags the mirror image's view depth, signed).
Texture2D<float4> hit_in : register(t3);
Texture2D<float> depth_in : register(t4);
// The title's motion vectors at the render size (specular motion vectors).
Texture2D<float4> vectors_in : register(t5);
// The water (rrhit.rs): its surface (normal in rgb, roughness bits in alpha), depth, rays' distances and words.
Texture2D<float4> water_in : register(t6);
Texture2D<float> water_depth_in : register(t7);
Texture2D<float2> water_hit_in : register(t8);
Texture2D<uint> water_rays_in : register(t9);
// The glass: its layer (normal bits, roughness, depth), rays' distances and words.
Texture2D<uint2> glass_in : register(t10);
Texture2D<float2> glass_hit_in : register(t11);
Texture2D<uint> glass_rays_in : register(t12);
// The picture, as the upscaler is given it.
Texture2D<float4> color_in : register(t13);
RWTexture2D<float4> albedo_out : register(u0);
RWTexture2D<float4> normal_roughness_out : register(u1);
RWTexture2D<float4> specular_out : register(u2);
RWTexture2D<float> hit_distance_out : register(u3);
RWTexture2D<float2> specular_mv_out : register(u4);
RWTexture2D<float4> color_out : register(u5);

#ifdef PATHS
// The path traced light (render/paths.rs): what it knows of each pixel's surface and of what that
// mirrors goes to the guides. From noasden's VIPT (rr/convert.rs), GPL-3.0-or-later. Where things
// lie in its buffer the lines in front of this file say (render/rrdecode.rs).
#define PATHS_DROWN 1u // the sun's shadows go into the water
RWTexture2D<float> quick_out : register(u6);
RWByteAddressBuffer paths : register(u7);
#define RAISE paths
#define RAISE_FACE FACE_AT
#include "paths/raise.hlsli"

uint index_of(uint2 pixel)
{
    return pixel.y * width + pixel.x;
}

// Whether the glass of this frame mirrors what rays of ours found (paths/glass.hlsl): the engine's pass
// that rrhit.rs knows glass by does not run then. The glass may come before the frame is counted.
static bool own_panes = false;
bool find_panes()
{
    return paths.Load(0) - paths.Load(PANES_AT + 184u) <= 1u && all(paths.Load2(PANES_AT + 16u) == uint2(width, height));
}

// The pane there, as glass_in has it.
uint2 pane_at(uint2 pixel)
{
    return paths.Load2(PANES_AT + 256u + PANE_PIXELS * 4u + index_of(pixel) * 8u);
}

// How far its ray went; FAR if it left the scene, 0 for none.
float pane_distance(uint2 pixel)
{
    uint2 found = paths.Load2(PANES_AT + 256u + PANE_PIXELS * 12u + index_of(pixel) * 8u);
    float away = asfloat(found.y);
    return found.x == 0xffffffffu ? 0.0 : away > 5000.0 ? FAR : max(away, 1e-3);
}
#endif

// Depth as rz: 1 at the near plane, 0 at the far one.
float rz_of(float d)
{
    return (flags & 2u) != 0u ? d : 1.0 - d;
}

// The distance along the view of rz; 0 at the far plane (the sky) and for no number.
float view_distance(float rz)
{
    bool ok = rz > 1e-6 && isfinite(rz);
    // Finite for an infinite far plane too (near/far = 0); planes come ordered from Rust.
    return ok ? near_plane / (rz + (1.0 - rz) * (near_plane / far_plane)) : 0.0;
}

float linear_depth(float d)
{
    return view_distance(rz_of(d));
}

// From the eye through the point `at` (pixels) of the screen: one along the view.
float3 ray_at(float2 at)
{
    float2 ndc = (at / float2(width, height) * 2.0 - 1.0) * float2(1.0, -1.0);
    return ndc.x / projection_x * camera_right + ndc.y / projection_y * camera_up + camera_forward;
}

// The title's 24-bit octahedral normal: green, blue, alpha bytes; 12 bits
// of u, then 12 of v, low byte first.
float3 oct24(float4 t)
{
    uint3 b = (uint3)round(saturate(t.yzw) * 255.0);
    uint u = b.x | ((b.y & 15u) << 8);
    uint v = (b.y >> 4) | (b.z << 4);
    float2 e = float2(u, v) * (2.0 / 4095.0) - 1.0;
    float3 n = float3(e, 1.0 - abs(e.x) - abs(e.y));
    float f = saturate(-n.z);
    n.x += n.x >= 0.0 ? -f : f;
    n.y += n.y >= 0.0 ? -f : f;
    return normalize(n);
}

// The same 24 bits as one word (the glass's), safe for a zero vector.
float3 oct_bits(uint p)
{
    float2 e = float2(p & 0xfffu, (p >> 12) & 0xfffu) * (2.0 / 4095.0) - 1.0;
    float3 n = float3(e, 1.0 - abs(e.x) - abs(e.y));
    float t = saturate(-n.z);
    n.x += n.x >= 0.0 ? -t : t;
    n.y += n.y >= 0.0 ? -t : t;
    float l = dot(n, n);
    return l > 1e-8 ? n * rsqrt(l) : float3(0.0, 0.0, 1.0);
}

float valid_sample(float value, float fallback)
{
    return isfinite(value) && value >= 0.0 ? value : fallback;
}

// Environment BRDF fit used by RR guide conversion. The input is
// the material's F0; NGX needs the view-dependent specular albedo.
float3 environment_brdf(float3 f0, float alpha, float n_dot_v)
{
    float nov = saturate(abs(n_dot_v));
    float3 x = float3(1.0, nov, nov * nov * nov);
    float3 y = float3(1.0, alpha, alpha * alpha * alpha);
    float2x2 bias_num = float2x2(0.99044, -1.28514, 1.29678, -0.755907);
    float3x3 bias_den = float3x3(1.0, 2.92338, 59.4188, 20.3225, -27.0302, 222.592, 121.563, 626.13, 316.627);
    float2x2 scale_num = float2x2(0.0365463, 3.32707, 9.0632, -9.04756);
    float3x3 scale_den = float3x3(1.0, 3.59685, -1.36772, 9.04401, -16.3174, 9.22949, 5.56589, 19.7886, -20.2123);
    float bias = dot(mul(bias_num, x.xy), y.xy) / dot(mul(bias_den, x), y);
    float scale = dot(mul(scale_num, x.xy), y.xy) / dot(mul(scale_den, float3(1.0, nov * nov, x.z)), y);
    bias *= saturate(f0.g * 50.0);
    return f0 * max(0.0, scale) + max(0.0, bias);
}

// Water or glass in front of a pixel's G-buffer surface (rrhit.rs):
// its depth as rz, its normal, roughness and reflectance (F0).
struct Layer
{
    bool on;
    bool glass;
    float rz;
    float3 normal;
    float roughness;
    float f0;
};

// The water surface's roughness bits: alpha's low six.
uint water_mask(float4 w)
{
    return (uint)(saturate(w.a) * 255.0 + 0.5) & 63u;
}

// The water's normal: 24 bits over red, green and blue, as the G-buffer's.
float3 water_normal(float4 w)
{
    uint3 b = (uint3)(saturate(w.rgb) * 255.0 + 0.5);
    return oct_bits(b.x | (b.y << 8) | (b.z << 16));
}

Layer no_layer(float rz)
{
    Layer l;
    l.on = false;
    l.glass = false;
    l.rz = rz;
    l.normal = float3(0.0, 0.0, 1.0);
    l.roughness = 1.0;
    l.f0 = 0.04;
    return l;
}

// The layer in front of pixel p's G-buffer surface at rz (0: the sky), if
// one is: the water where its surface is drawn and its depth is in front,
// the glass where its layer has a normal and its depth is in front; of the
// two, the nearer (the glass, as near).
Layer layer_at(int2 p, float rz)
{
    Layer l = no_layer(rz);
    int3 p3 = int3(p, 0);
    [branch] if ((layers & LAYER_WATER) != 0u)
    {
        float4 w = water_in.Load(p3);
        float wrz = rz_of(water_depth_in.Load(p3));
        uint mask = water_mask(w);
        if (any(w.rgb) && mask != 0u && wrz > 0.0 && wrz >= rz * 0.999)
        {
            l.on = true;
            l.rz = wrz;
            l.normal = water_normal(w);
            l.roughness = saturate((float)mask / 63.0 + water_bias);
            l.f0 = 0.02;
        }
    }
    bool panes = (layers & LAYER_GLASS) != 0u;
#ifdef PATHS
    panes = panes || own_panes;
#endif
    [branch] if (panes)
    {
        uint2 g = glass_in.Load(p3);
#ifdef PATHS
        if (own_panes)
            g = pane_at((uint2)p);
#endif
        float grz = rz_of(asfloat(g.y));
        if ((g.x & 0xffffffu) != 0u && grz > 0.0 && grz >= rz * 0.999 && (!l.on || grz >= l.rz))
        {
            l.on = true;
            l.glass = true;
            l.rz = grz;
            l.normal = oct_bits(g.x & 0xffffffu);
            l.roughness = (float)((g.x >> 24) & 31u) / 31.0;
            l.f0 = 0.04;
        }
    }
    return l;
}

// A layer's ray at texel t: its distance (below 0: it left the scene), and
// whether it was traced this frame with a distance: by its word where the
// words are bound (the water's: not all ones, bit 29 clear; the glass's: bit
// 31 set, bit 29 clear), else by its distance not being 0.
float layer_ray(int2 t, bool glass, out bool traced)
{
    float d;
    uint word = 0u;
    bool words;
    [branch] if (glass)
    {
        d = glass_hit_in.Load(int3(t, 0)).x;
        words = (layers & LAYER_GLASS_RAYS) != 0u;
        if (words)
            word = glass_rays_in.Load(int3(t, 0));
        traced = !words || (word & 0xa0000000u) == 0x80000000u;
    }
    else
    {
        d = water_hit_in.Load(int3(t, 0)).x;
        words = (layers & LAYER_WATER_RAYS) != 0u;
        if (words)
            word = water_rays_in.Load(int3(t, 0));
        traced = !words || (word != 0xffffffffu && (word & 0x20000000u) == 0u);
    }
    traced = traced && d != 0.0 && (asuint(d) & 0x7f800000u) != 0x7f800000u;
    return d;
}

// The 24 texels around a layer's ray texel, nearest first.
static const int2 AROUND[24] = {
    int2(-1, 0), int2(1, 0), int2(0, -1), int2(0, 1),
    int2(-1, -1), int2(1, -1), int2(-1, 1), int2(1, 1),
    int2(-2, 0), int2(2, 0), int2(0, -2), int2(0, 2),
    int2(-2, -1), int2(-2, 1), int2(2, -1), int2(2, 1),
    int2(-1, -2), int2(1, -2), int2(-1, 2), int2(1, 2),
    int2(-2, -2), int2(2, -2), int2(-2, 2), int2(2, 2)
};

// A layer's rays' distance at pixel p (normal n): its texel's where its ray
// was traced this frame, else the nearest of the 24 texels around whose ray
// was, at a pixel of the layer (glass: facing within 18 degrees of n); FAR
// for a ray that left the scene, 0 for none (Beer's search).
float layer_distance(int2 p, bool glass, float3 n)
{
#ifdef PATHS
    [branch] if (glass && own_panes)
        return pane_distance((uint2)p);
#endif
    uint2 size = uint2(width, height);
    uint2 grid = uint2(0u, 0u);
    [branch] if (glass)
        glass_hit_in.GetDimensions(grid.x, grid.y);
    else
        water_hit_in.GetDimensions(grid.x, grid.y);
    grid = max(grid, uint2(1u, 1u)); // (unbound: a null view reads 0, its distance 0, none)
    int2 centre = (int2)min((uint2)p * grid / size, grid - 1u);
    // A texel's pixels across: 1 at the render size, 2 at half of it.
    int2 step = (int2)max((size + grid / 2u) / grid, uint2(1u, 1u));
    bool own;
    float d = layer_ray(centre, glass, own);
    [branch] if (!own)
    {
        d = 0.0;
        [loop] for (uint i = 0u; i < 24u; ++i)
        {
            int2 t = centre + AROUND[i];
            int2 q = p + AROUND[i] * step;
            if (any(t < 0) || any(t >= (int2)grid) || any(q < 0) || any(q >= (int2)size))
                continue;
            bool traced;
            float o = layer_ray(t, glass, traced);
            [branch] if (traced)
            {
                bool of_layer;
                [branch] if (glass)
                {
                    uint2 g = glass_in.Load(int3(q, 0));
                    of_layer = (g.x & 0xffffffu) != 0u && rz_of(asfloat(g.y)) > 0.0;
                    if (of_layer)
                        of_layer = dot(n, oct_bits(g.x & 0xffffffu)) > 0.95;
                }
                else
                {
                    float4 w = water_in.Load(int3(q, 0));
                    of_layer = any(w.rgb) && water_mask(w) != 0u;
                }
                if (of_layer)
                {
                    d = o;
                    break;
                }
            }
        }
    }
    return d < 0.0 ? FAR : d;
}

// GI Ultra's snapshot holds the mirror image's view depth at dq; the hit
// distance is the stretch of the view ray beyond the surface at dq
// (Fidelity's mirror_distance). FAR for a ray that left the scene, 0 where
// the depth there is none.
float mirror_distance(float d, float zq, float2 at)
{
    if (d >= FAR)
        return FAR;
    if (zq <= 0.0)
        return 0.0;
    return (d - zq) * length(ray_at(at));
}

// Where a point (from this frame's eye, world axes) was on the last frame's
// screen had it kept its place, in pixels; false behind that frame's eye.
bool previous_pixel(float3 x, out float2 at)
{
    float z = dot(previous_forward.xyz, x) + previous_forward.w;
    bool ahead = z > 1e-4;
    float2 ndc = float2(dot(previous_right.xyz, x) + previous_right.w, dot(previous_up.xyz, x) + previous_up.w)
                 * previous_projection / max(z, 1e-4);
    at = ahead ? float2(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y) * float2(width, height) : float2(0.0, 0.0);
    return ahead;
}

// The specular motion vector at pixel p, in the units of the title's motion
// vectors: its own vector there plus how far the reflection's mirror image
// (on the view ray `ray`, one along the view, `hit` metres beyond the surface
// at view distance z, taken toward the surface as far as it is rough:
// Frostbite's specular dominant direction factor) moved on the last frame's
// screen from the surface itself. A flat mirror; the title's vector where
// that is not known (no surface, behind the last eye). (The motion of the
// reflected thing by itself, through the trace's hit words, is not here:
// theirs leaves those words unbound too.)
float2 specular_motion(int2 p, float z, float3 ray, float3 n, bool layer, float roughness, float hit)
{
    float2 mv = vectors_in.Load(int3(p, 0)).xy;
    float alpha = roughness * roughness;
    float smooth = saturate(1.0 - alpha);
    float follow = smooth * (sqrt(smooth) + alpha);
    float2 r = mv;
    [branch] if (z > 0.0 && follow > 0.0 && hit > 0.0)
    {
        float3 surface = z * ray;
        float3 dir = normalize(ray);
        float3 image = surface + follow * dir * min(hit, FAR);
        float2 from;
        float2 to;
        bool known = previous_pixel(surface, from);
        known = previous_pixel(image, to) && known;
        float2 moved = mv + (to - from) / mv_scale;
        if (known && all(isfinite(moved)))
            r = moved;
    }
    return r;
}

#ifdef PATHS
// Whether the light of this picture was made there.
bool traced()
{
    return paths.Load(16) == width && paths.Load(20) == height;
}

// How far away the mirrored rays of this very pixel ended; FAR for those that left the scene.
float path_distance(uint2 pixel)
{
    float away = f16tof32(paths.Load(GLOW_AT + index_of(pixel) * 8u + 4u) >> 16);
    return away > 5000.0 ? FAR : max(away, 1e-3);
}

// As much of the relief as is asked for.
float relief(uint2 pixel)
{
    float part = float((paths_say >> 8) & 255u) / 255.0;
    return part > 0.0 ? pow(raised(int2(pixel), int2(width, height)), part) : 1.0;
}

// How much of the light all around cloth gives back as sheen (a fit of Charlie's
// lobe: the finer its fibres, the more it is along the edges).
float sheen_of(float nov, float rough)
{
    float r = max(rough, 0.07), q = r * r;
    float a = r < 0.25 ? -339.2 * q + 161.4 * r - 25.9 : -8.48 * q + 14.3 * r - 9.95;
    float b = r < 0.25 ? 44.0 * q - 23.7 * r + 3.26 : 1.97 * q - 3.27 * r + 0.72;
    return saturate((exp(a * saturate(nov) + b) + (r < 0.25 ? 0.0 : 0.1 * (r - 0.25))) / 3.14159265);
}

// The surface as those rays took it.
void as_traced(uint2 pixel, float3 ray, inout float3 alb, inout float3 specular, inout float3 normal, inout float rough)
{
    float nov = dot(normal, -ray);
    uint2 over = paths.Load2(FACE_AT + index_of(pixel) * 16u + 8u);
    uint stuff = paths.Load(STUFF_AT + index_of(pixel) * 4u);
    bool velvet = (stuff & 0x400000u) != 0u && ((stuff >> 23) & 7u) == (paths.Load(0) & 7u);
    float raise = relief(pixel);
    [branch] if ((over.y >> 31) != 0u)
    {
        float second = float((over.y >> 24) & 127u) / 127.0;
        if (velvet)
        {
            // Velvet has no varnish: taken for one, its fibres were smoothed away.
            float3 tint = ((stuff >> 16) & 63u) == 32u ? float3(stuff & 31u, (stuff >> 5) & 63u, (stuff >> 11) & 31u) / float3(31.0, 63.0, 31.0) : (float3)0.1;
            float3 sheen = tint * sheen_of(nov, second);
            specular = specular * (1.0 - max(sheen.r, max(sheen.g, sheen.b))) + sheen * raise;
            rough = max(rough, second);
        }
        else
        {
            // Car paint and wet things: what mirrors is the varnish or the water on them, smoother than
            // the surface the normals' picture is of.
            float3 sheen = environment_brdf((float3)0.04, second * second, nov);
            specular = specular * (1.0 - sheen) + sheen;
            if (second < rough)
            {
                normal = oct_bits(over.x >> 8);
                rough = second;
            }
        }
    }
    // As rough as the rays' own mirrors are there (paths/path.hlsl, mirrorSpread).
    float sharp = float(paths.Load(112) >> 26) * 0.02;
    rough = sqrt(rough * rough * lerp(1.0, lerp(rough, 1.0, smoothstep(0.12, 0.3, rough)), sharp));
    // What is known of the relief is none of the noise.
    alb *= raise;
}

// The sun's shadows in the water, which the title has none of (paths/glass.hlsl, "drowned"): they
// take from the light that comes out of it, not from what it mirrors.
float3 drowned(uint2 pixel, float3 light)
{
    if (any(paths.Load2(SEA_AT + 16u) != uint2(width, height)) || paths.Load(SEA_AT + 184u) != paths.Load(0))
        return light;
    uint side = paths.Load(SEA_AT) & 1u, index = index_of(pixel);
    uint2 mine = paths.Load2(SEA_AT + 256u + (side * SEA_PIXELS + index) * 8u);
    // Something solid may stand before it.
    float front = asfloat(paths.Load(FACE_AT + index * 16u));
    if ((mine.y >> 26) == 0u || (front > 0.0 && f16tof32(mine.y) > front * 1.002 + 0.02))
        return light;
    float sum = 0.0, many = 0.0, root = 0.0, rays = 0.0;
    [loop] for (int y = -2; y <= 2; ++y)
    {
        [loop] for (int x = -2; x <= 2; ++x)
        {
            int2 q = int2(pixel) + int2(x, y);
            if (any(q < 0) || q.x >= int(width) || q.y >= int(height))
                continue;
            // (paths/pane.hlsl, "waterPut", put them there; the mirror's share is never 0)
            uint raw = paths.Load(SEA_AT + 256u + ((side ^ 1u) * SEA_PIXELS + uint(q.y) * width + uint(q.x)) * 8u);
            if ((raw >> 25) == 0u)
                continue;
            float w = 1.0 / (1.0 + 0.3 * float(x * x + y * y));
            root += w * float(raw >> 25) / 127.0;
            rays += w;
            if ((raw & 0x1000000u) == 0u)
                continue;
            sum += w * float((raw >> 16) & 255u) / 255.0;
            many += w;
        }
    }
    float left = many > 0.0 ? sum / many : 1.0;
    if (left > 0.995)
        return light;
    float share = root / rays;
    float3 mirrored = min(float3(mine.x & 511u, (mine.x >> 9) & 511u, (mine.x >> 18) & 511u) * (exp2(float(mine.x >> 27) - 24.0) * share * share), light);
    return mirrored + (light - mirrored) * left;
}
#endif

[numthreads(8, 8, 1)]
void larp_rr_decode(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;
    // The picture itself goes through here too, sanitised: without the numbers that would stay in the
    // denoiser's memory for good (no non-finite, no negative, nothing past 65000).
    float4 picture = color_in[id.xy];
    color_out[id.xy] = float4(min(float3(valid_sample(picture.x, 0.0), valid_sample(picture.y, 0.0), valid_sample(picture.z, 0.0)), 65000.0), 1.0);
#ifdef PATHS
    bool ours = traced();
    quick_out[id.xy] = float((paths_say >> 16) & 255u) / 255.0;
    [branch] if (ours && (paths_say & PATHS_DROWN) != 0u)
        color_out[id.xy] = float4(drowned(id.xy, min(float3(valid_sample(picture.x, 0.0), valid_sample(picture.y, 0.0), valid_sample(picture.z, 0.0)), 65000.0)), 1.0);
#endif
    bool smv = (flags & 32u) != 0u;
    bool mirror = (flags & 64u) != 0u;
    float3 alb = albedo_in[id.xy].rgb;
    float4 t = normals_in[id.xy];
    float3 s = specular_in[id.xy].rgb;
    bool with_depth = (flags & 4u) != 0u;
    float raw_depth = with_depth ? depth_in[id.xy] : 0.0;
    float sky_rz = with_depth ? rz_of(raw_depth) : 1.0;
    bool clear = !any(alb) && !any(t) && !any(s);
    bool sky = with_depth ? sky_rz <= 0.0 : clear;
    // Water or glass in front of the G-buffer's surface or the sky: the pixel's surface is the layer's.
    Layer layer = no_layer(0.0);
    bool layered = (layers & (LAYER_WATER | LAYER_GLASS)) != 0u;
#ifdef PATHS
    own_panes = find_panes();
    layered = layered || own_panes;
#endif
    [branch] if (with_depth && layered)
        layer = layer_at(int2(id.xy), sky_rz);
    float marked = 1.0;
    if ((layers & LAYER_ASIDE) != 0u)
    {
        marked = !layer.on ? 1.0 : layer.glass ? 0.5 : 0.0;
        layer = no_layer(0.0);
    }
    if ((sky || clear) && !layer.on)
    {
        // A clear texel has no surface. Use neutral diffuse albedo and no
        // specular or normal guide, also when these textures were used last frame.
        albedo_out[id.xy] = float4(0.5, 0.5, 0.5, 1.0);
        normal_roughness_out[id.xy] = 0.0;
        specular_out[id.xy] = float4(0.0, 0.0, 0.0, 1.0);
        hit_distance_out[id.xy] = (flags & 1u) != 0u ? FAR : 0.0;
#ifdef PATHS
        if (ours)
            hit_distance_out[id.xy] = FAR;
#endif
        // Nothing reflects there: the sky's own motion.
        if (smv)
            specular_mv_out[id.xy] = vectors_in.Load(int3(id.xy, 0)).xy;
        return;
    }
    alb = float3(valid_sample(alb.x, 0.0), valid_sample(alb.y, 0.0), valid_sample(alb.z, 0.0));
    if (!all(isfinite(t)) || any(t < 0.0))
        t = float4(0.0, 0.0, 8.0 / 255.0, 128.0 / 255.0); // Rough surface, normal near +Z.
    float3 normal = oct24(t);
    float rough = saturate(1.0 - t.x); // Red holds smoothness.
    s = saturate(float3(valid_sample(s.x, 0.0), valid_sample(s.y, 0.0), valid_sample(s.z, 0.0)));
    float3 squared = s * s;
    float3 f0 = squared * (2.0 - squared);
    if (layer.on)
    {
        normal = layer.normal;
        rough = layer.roughness;
        f0 = (float3)layer.f0;
        // Over the sky, the sky's albedo.
        if (clear)
            alb = float3(0.5, 0.5, 0.5);
    }
    float3 view_ray = ray_at(float2(id.xy) + 0.5);
    float3 ray = normalize(view_ray);
    float3 specular = environment_brdf(f0, rough * rough, dot(normal, -ray));
#ifdef PATHS
    [branch] if (ours && !layer.on)
        as_traced(id.xy, ray, alb, specular, normal, rough);
#endif
    // Behind a reflecting pane the room's diffuse albedo darkened (beer), so that Ray
    // Reconstruction is less likely to rebuild the room's edges over the reflection.
    if (layer.glass)
    {
        float fresnel = saturate(max(specular.r, max(specular.g, specular.b)));
        alb *= saturate(1.0 - saturate(fresnel * 2.5 + 0.35 * (1.0 - rough)));
    }
    albedo_out[id.xy] = float4(alb, marked);
    normal_roughness_out[id.xy] = float4(normal, rough);
    specular_out[id.xy] = float4(specular, 1.0);

    // The hit distance (after rickestrickster/larp's `DLSSD.SpecularHitDistance` fill, GPL-3.0) and,
    // with it, the mean the specular motion vectors take unfaded. A layer takes its own rays' distance,
    // faded in from roughness 0.48 to 0.36. The snapshot's fill by `LARP_RR_HIT_FILTER`:
    //   0 = bilateral3 (default): 3x3 center-weighted linear filter stopped on BOTH depth (<= max(4%, 0.08 m))
    //       and oct24 normal similarity (dot >= 0.90), rough < 0.85. Sky/far reflection misses
    //       (`abs(raw) >= 9999.0`) map to `max_hit` (`min(far_plane, 1000.0)` or `1000.0` when
    //       `far_plane <= 1.0` / infinite reverse-Z) rather than falling back to `0.0 m`.
    //   1 = nearest: single active-guide sample, rough < 0.85, mapping `abs(raw) >= 9999.0` to `max_hit`.
    //   2 = legacy: prior 5x5 depth-only harmonic mean with rough < 0.48 -> 64.0 m: rough
    //       surfaces (roughness 0.48 and up) hold a steady 64 m, so wide stochastic rays shimmer no
    //       history away; glossy ones take the mean of the snapshot around them, neighbours on another
    //       depth left out (a linear-depth step over 4 %), faded in alike.
    // With bit 6 the snapshot's numbers are mirror depths, turned into distances as they are read.
    uint filter_mode = (flags >> 3u) & 3u;
    float max_hit = (isfinite(far_plane) && far_plane > 1.0) ? min(far_plane, 1000.0) : 1000.0;
    float hit = (filter_mode == 2u) ? 64.0 : 0.0;
    float mv_hit = 0.0;
    float zc = with_depth ? linear_depth(raw_depth) : 0.0;
    [branch] if (layer.on)
    {
        float d = layer_distance(int2(id.xy), layer.glass, normal);
        if (d > 0.0)
        {
            hit = lerp(64.0, clamp(d, 0.12, 64.0), saturate((0.48 - rough) / 0.12));
            mv_hit = d;
        }
        zc = view_distance(layer.rz);
    }
#ifdef PATHS
    else if (ours)
    {
        hit = path_distance(id.xy);
        mv_hit = hit;
    }
#endif
    else if ((flags & 1u) != 0u && hit_width > 0u && hit_height > 0u)
    {
        int2 hit_max = int2(int(hit_width) - 1, int(hit_height) - 1);
        int2 full_max = int2(int(width) - 1, int(height) - 1);
        float2 uv = (float2(id.xy) + 0.5) / float2(width, height);
        int2 hc = clamp(int2(floor(uv * float2(hit_width, hit_height))), int2(0, 0), hit_max);
        float eps = zc > 0.0 ? max(zc * 0.04, 0.08) : 1e9;
        if (filter_mode == 2u)
        {
            if (rough < 0.48 || smv)
            {
                float inv_sum = 0.0;
                float w_sum = 0.0;
                [unroll] for (int dy = -2; dy <= 2; ++dy)
                {
                    [unroll] for (int dx = -2; dx <= 2; ++dx)
                    {
                        int2 q = clamp(hc + int2(dx, dy), int2(0, 0), hit_max);
                        float raw = hit_in.Load(int3(q, 0)).x;
                        float d = abs(raw);
                        if (!isfinite(raw) || d <= 0.001)
                            continue;
                        float w = (dx == 0 && dy == 0) ? 3.0 : 1.0 / (1.0 + 0.5 * float(dx * dx + dy * dy));
                        bool tested = with_depth && zc > 0.0 && (dx != 0 || dy != 0);
                        [branch] if (tested || mirror)
                        {
                            int2 dq = clamp(int2(((2u * uint2(q) + 1u) * uint2(width, height) - 1u) / (2u * uint2(hit_width, hit_height))), int2(0, 0), full_max);
                            float zq = with_depth ? linear_depth(depth_in.Load(int3(dq, 0))) : 0.0;
                            if (tested && (zq <= 0.0 || abs(zq - zc) > eps))
                                continue;
                            [branch] if (mirror)
                            {
                                d = mirror_distance(d, zq, float2(dq) + 0.5);
                                if (!(d > 1e-3))
                                    continue;
                            }
                        }
                        inv_sum += w / clamp(d, 0.12, 64.0);
                        w_sum += w;
                    }
                }
                if (inv_sum > 0.0)
                {
                    float mean = clamp(w_sum / inv_sum, 0.12, 64.0);
                    if (rough < 0.48)
                        hit = lerp(64.0, mean, saturate((0.48 - rough) / 0.12));
                    mv_hit = mean >= 63.9 ? FAR : mean;
                }
            }
        }
        else if (rough < 0.85 || smv)
        {
            if (filter_mode == 1u)
            {
                float raw = hit_in.Load(int3(hc, 0)).x;
                float d = abs(raw);
                if (isfinite(raw) && d > 0.001)
                {
                    [branch] if (mirror)
                        d = mirror_distance(d, zc, float2(id.xy) + 0.5);
                    if (d > 0.001)
                    {
                        float got = (d >= 9999.0) ? max_hit : clamp(d, 0.05, max_hit);
                        if (rough < 0.85)
                            hit = got;
                        mv_hit = got >= 63.9 ? FAR : got;
                    }
                }
            }
            else
            {
                float d_sum = 0.0;
                float w_sum = 0.0;
                bool center_miss = false;
                uint miss_count = 0u;
                [unroll] for (int dy = -1; dy <= 1; ++dy)
                {
                    [unroll] for (int dx = -1; dx <= 1; ++dx)
                    {
                        int2 q = hc + int2(dx, dy);
                        if (q.x < 0 || q.y < 0 || q.x > hit_max.x || q.y > hit_max.y)
                            continue;
                        float raw = hit_in.Load(int3(q, 0)).x;
                        float d = abs(raw);
                        if (!isfinite(raw) || d <= 0.001)
                            continue;
                        if (dx != 0 || dy != 0)
                        {
                            int2 dq = clamp(int2(((2u * uint2(q) + 1u) * uint2(width, height) - 1u) / (2u * uint2(hit_width, hit_height))), int2(0, 0), full_max);
                            if (with_depth && zc > 0.0)
                            {
                                float zq = linear_depth(depth_in.Load(int3(dq, 0)));
                                if (zq <= 0.0 || abs(zq - zc) > eps)
                                    continue;
                            }
                            float4 tq = normals_in.Load(int3(dq, 0));
                            if (!all(isfinite(tq)) || any(tq < 0.0))
                                continue;
                            if (!any(tq) && !any(albedo_in.Load(int3(dq, 0)).rgb) && !any(specular_in.Load(int3(dq, 0)).rgb))
                                continue;
                            if (dot(normal, oct24(tq)) < 0.90)
                                continue;
                            [branch] if (mirror)
                            {
                                float zq = with_depth ? linear_depth(depth_in.Load(int3(dq, 0))) : 0.0;
                                d = mirror_distance(d, zq, float2(dq) + 0.5);
                                if (!(d > 1e-3))
                                    continue;
                            }
                        }
                        else if (mirror)
                        {
                            d = mirror_distance(d, zc, float2(id.xy) + 0.5);
                            if (!(d > 1e-3))
                                continue;
                        }
                        // Keep sky misses out of the valid-hit average so real reflection hits
                        // near a sky silhouette are never smeared toward max_hit; output max_hit
                        // when the center ray missed to sky or when all surface-matched taps missed.
                        if (d >= 9999.0)
                        {
                            if (dx == 0 && dy == 0)
                                center_miss = true;
                            miss_count += 1u;
                            continue;
                        }
                        float w = (dx == 0 && dy == 0) ? 4.0 : ((dx == 0 || dy == 0) ? 2.0 : 1.0);
                        d_sum += w * clamp(d, 0.05, max_hit);
                        w_sum += w;
                    }
                }
                float got = 0.0;
                if (center_miss)
                    got = max_hit;
                else if (w_sum > 0.0)
                    got = clamp(d_sum / w_sum, 0.05, max_hit);
                else if (miss_count > 0u)
                    got = max_hit;
                if (got > 0.0)
                {
                    if (rough < 0.85)
                        hit = got;
                    mv_hit = got >= 63.9 ? FAR : got;
                }
            }
        }
    }
    hit_distance_out[id.xy] = hit;
    // The specular motion vectors take the mean unfaded (FAR beyond 64 m or unknown).
    [branch] if (smv)
        specular_mv_out[id.xy] = specular_motion(int2(id.xy), zc, view_ray, normal, layer.on, rough, mv_hit > 0.0 ? mv_hit : FAR);
}
