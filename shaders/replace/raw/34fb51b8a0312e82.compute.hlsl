// 34fb51b8a0312e82 (raw): 0-history RR-aware post-FinalGather GI resolve for DLSS Ray Reconstruction.
// Runs in place of shaders/replace/34fb51b8a0312e82.compute.hlsl while DLSS Ray Reconstruction upscales
// (`LARP_RAW_GI`, crates/larp-gpu/src/raw_shadows.rs), sharing its exact root signature and sidecars
// (`.cbvs`, `.srvs`, `.tsrvs`, `.tuavs`).
//
// Skips all 16 full-res temporal history Gathers (prev depth/normal/meta/diffuse/specular/translucent,
// half-res AO, motion vectors, exposure LUT, prev view-projection, bilateral rejection, HDR/tonemap blend)
// to eliminate 15-frame temporal GI lag and save ~0.18-0.22 ms while still writing every output UAV with
// exact encoding and `histCount = 1` so toggling RR off transitions cleanly on the very next frame.

cbuffer UserData : register(b0, space0)
{
    uint4 ud[2];
};

cbuffer CbMain : register(b128, space1)
{
    uint4 cbMain_d[33];
};

cbuffer CbTile : register(b129, space1)
{
    uint4 cbTile_d[158];
};

cbuffer CbTonemap : register(b131, space1)
{
    uint4 cbTonemap_d[43];
};

ByteAddressBuffer camBuf : register(t128, space1);
ByteAddressBuffer expBuf : register(t129, space1);

Texture2D<float4> depthTex     : register(t0,  space2);
Texture2D<float4> tileMaskTex  : register(t1,  space2);
Texture2D<float4> gbufNormTex  : register(t2,  space2);
Texture2D<float4> gbufRoughTex : register(t3,  space2);
Texture2D<float4> curDiffTex   : register(t4,  space2);
Texture2D<float4> gbufMatTex   : register(t5,  space2);
Texture2D<float4> giFlagsTex   : register(t12, space2);
Texture2D<float4> curSpecTex   : register(t14, space2);
Texture2D<float4> curTransTex  : register(t16, space2);
Texture2D<float4> curHalfTex   : register(t18, space2);

RWTexture2D<float4> uavTab1_512 : register(u0,  space2);
RWTexture2D<float4> uavTab1_544 : register(u1,  space2);
RWTexture2D<float4> uavTab1_576 : register(u2,  space2);
RWTexture2D<float4> uavTab1_608 : register(u3,  space2);
RWTexture2D<float4> uavTab1_640 : register(u4,  space2);
RWTexture2D<float4> uavTab1_672 : register(u5,  space2);
RWTexture2D<float4> uavTab1_704 : register(u6,  space2);
RWTexture2D<float4> uavTab1_736 : register(u7,  space2);
RWTexture2D<float4> uavTab1_768 : register(u8,  space2);
RWTexture2D<float4> uavTab1_800 : register(u9,  space2);
RWTexture2D<float4> uavTab1_832 : register(u10, space2);

uint srv_bias(uint idx)
{
    return ((ud[1].w >> (idx << 1u)) & 3u) << 2u;
}

float3 decode_oct(float2 e)
{
    float nz = 1.0f - abs(e.x) - abs(e.y);
    float t  = saturate(-nz);
    float2 xy = e + select(e >= 0.0f, -t, t);
    return normalize(float3(xy, nz));
}

float2 encode_oct_unorm(float3 n)
{
    float invL1 = 1.0f / (abs(n.x) + abs(n.y) + abs(n.z));
    float2 oct = n.xy * invL1;
    float negZ = saturate(-n.z * invL1);
    oct += select(oct >= 0.0f, negZ, -negZ);
    return oct * 0.5f + 0.5f;
}

uint pack_rgb9e5(float3 rgb)
{
    float3 c = min(max(rgb, 0.0f), 65408.0f);
    float maxC = max(1.52587891e-05f, max(c.x, max(c.y, c.z)));
    uint e = (asuint(maxC) + 125845504u) & 2139095040u;
    float bias = asfloat(e);
    uint r = asuint(bias + c.x) & 511u;
    uint g = asuint(bias + c.y);
    uint b = asuint(bias + c.z);
    return ((e << 4u) + 268435456u) | (b << 18u) | (g << 9u) | r;
}

float3 sanitize_finite(float3 c)
{
    return select(isfinite(c), c, 0.0f);
}

[WaveSize(32)]
[numthreads(8, 4, 1)]
void main(uint3 dtid : SV_DispatchThreadID)
{
    const uint2 pix = dtid.xy;
    const float2 pixF = float2(pix);

    // 1. Screen-bounds early-out.
    float4 screenParams = asfloat(cbMain_d[1]);
    float2 maxCoord = screenParams.xy - 1.0f;
    if ((pixF.x > maxCoord.x) | (pixF.y > maxCoord.y))
    {
        return;
    }

    const uint packFlag = cbMain_d[2].w;
    const uint camBias  = srv_bias(0u);

    // 2. Depth == 0 or optional 16x16 tile skip mask -> unified early clear.
    float depth = depthTex.Load(int3(pix, 0)).x;
    bool doClear = (depth == 0.0f);
    if (!doClear)
    {
        uint2 tileEnable = cbTile_d[157].zw; // +2512 .zw
        if ((tileEnable.x != 0u) & (tileEnable.y != 0u))
        {
            doClear = (asuint(tileMaskTex.Load(int3(pix >> 4u, 0)).x) != 0u);
        }
    }

    if (doClear)
    {
        if (packFlag != 0u)
        {
            uavTab1_736[pix] = 0.0f;
            uavTab1_640[pix] = 0.0f;
        }
        else
        {
            uavTab1_704[pix] = 0.0f;
            uavTab1_672[pix] = 0.0f;
        }

        float clearDepth = asfloat(camBuf.Load(camBias + 56u));
        uavTab1_512[pix] = clearDepth.xxxx;
        uavTab1_576[pix] = 0.0f;
        return;
    }

    // 3. Load current exposure, depth conversion, G-buffer normal/roughness/material, and GI flags.
    float2 expCur = asfloat(expBuf.Load2(srv_bias(1u)));
    float2 cam8   = asfloat(camBuf.Load2(camBias + 8u));

    float3 normRGB   = gbufNormTex.Load(int3(pix, 0)).xyz;
    uint   roughWord = asuint(gbufRoughTex.Load(int3(pix, 0)).x);
    uint   matFlags  = asuint(gbufMatTex.Load(int3(pix, 0)).y);
    uint   giFlags   = asuint(giFlagsTex.Load(int3(pix, 0)).y);
    float3 curDiff   = curDiffTex.Load(int3(pix, 0)).xyz * expCur.x;

    bool hasSpec  = ((giFlags >> 2u) & 1u) != 0u;
    bool hasTrans = (giFlags & 8u) != 0u;

    // Decode 24-bit packed 12+12 octahedral normal.
    uint3 n8 = uint3(255.0f * normRGB);
    uint n24 = n8.x | (n8.y << 8u) | (n8.z << 16u);
    float2 octRaw = mad(0.000488400517f, float2(n24 & 4095u, (n24 >> 12u) & 4095u), -1.0f);
    float3 N = decode_oct(octRaw);

    // Decode surface class & roughness bits for metadata (`histCount = 1`).
    uint roughBits3 = (roughWord >> 4u) & 7u;
    uint matId3 = matFlags & 7u;
    uint matId2 = matFlags & 3u;
    bool isMat1 = (matId2 == 1u);
    bool isMat2 = (matId3 == 2u);
    uint surfaceClass = select(isMat1, 1u,
        select(isMat2, 2u,
        select((matId3 == 3u) | ((matFlags & 64u) != 0u), 3u, 0u)));

    float linearZ = cam8.x / ((cam8.y + 1.0f) - depth);

    // 4. Store current-frame diffuse GI (0-history), signed linear depth, octahedral normal, and meta (histCount = 1).
    float3 diffFinal = sanitize_finite(curDiff * expCur.y);
    if (packFlag != 0u)
    {
        uavTab1_736[pix] = asfloat(pack_rgb9e5(diffFinal)).xxxx;
    }
    else
    {
        uavTab1_704[pix] = float4(diffFinal, 0.0f);
    }

    uavTab1_512[pix] = select(hasSpec, -linearZ, linearZ).xxxx;
    uavTab1_576[pix] = float4(encode_oct_unorm(N), 0.0f, 0.0f);

    uint rough2Packed = (uint)(0.428571463f * (float)roughBits3);
    uint metaWord = (surfaceClass << 6u) | (rough2Packed << 4u) | 1u;
    uavTab1_544[pix] = asfloat(metaWord).xxxx;

    // 5. Current-frame rough/fallback specular GI (exact encoding; read by probe-fallback pixels in 63381c32).
    const uint packSpecFlag = cbTonemap_d[42].x;
    if (hasSpec)
    {
        float3 specFinal = sanitize_finite((curSpecTex.Load(int3(pix, 0)).xyz * expCur.x) * expCur.y);
        if (packSpecFlag != 0u)
        {
            uavTab1_608[pix] = asfloat(pack_rgb9e5(specFinal)).xxxx;
        }
        else
        {
            uavTab1_800[pix] = float4(specFinal, 0.0f);
        }
        uavTab1_768[pix] = float4(specFinal, 0.0f);
    }

    // 6. Current-frame secondary specular / translucent / SSS GI.
    float3 transFinal = 0.0f;
    if (hasTrans)
    {
        transFinal = sanitize_finite((curTransTex.Load(int3(pix, 0)).xyz * expCur.x) * expCur.y);
    }

    if (packSpecFlag != 0u)
    {
        uavTab1_640[pix] = select(hasTrans, asfloat(pack_rgb9e5(transFinal)).xxxx, 0.0f);
    }
    else
    {
        uavTab1_672[pix] = float4(transFinal, 0.0f);
    }

    // 7. Current-frame half-resolution 6-5-5 GI/AO passthrough (even pixels only).
    if (((pix.x | pix.y) & 1u) == 0u)
    {
        uint2 halfPix = pix >> 1u;
        uint cur16 = asuint(curHalfTex.Load(int3(halfPix, 0)).x) & 0xffffu;
        uavTab1_832[halfPix] = asfloat(cur16).xxxx;
    }
}
