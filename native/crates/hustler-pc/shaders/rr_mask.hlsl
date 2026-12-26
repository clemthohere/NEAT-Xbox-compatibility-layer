cbuffer Constants : register(b0)
{
    uint width;
    uint height;
    uint r_max_x;
    uint r_max_y;
    uint t_max_x;
    uint t_max_y;
    uint c_max_x;
    uint c_max_y;
    uint flags;
};
static const uint TRANSPARENCY_ALPHA = 1u << 0;
static const uint NO_REACTIVE        = 1u << 1;
static const uint NO_TRANSPARENCY    = 1u << 2;
static const uint CONTINUOUS_RR      = 1u << 3;
static const uint USE_COLOR_FIREFLY  = 1u << 4;
static const uint WRITE_MASK         = 1u << 5;
static const uint WRITE_COLOR        = 1u << 6;
static const uint RESPONSIVITY_MODE  = 1u << 7;

Texture2D<float4> reactive_in : register(t0);
Texture2D<float4> transparency_in : register(t1);
Texture2D<float4> color_in : register(t2);
RWTexture2D<float> mask_out : register(u0);
RWTexture2D<float4> color_out : register(u1);

float clean_mask(float v)
{
    return isfinite(v) ? saturate(v) : 0.0;
}

float clean_hdr(float v)
{
    return (isfinite(v) && v > 0.0) ? min(v, 65000.0) : 0.0;
}

float hdr_luma(float4 c)
{
    float3 rgb = float3(clean_hdr(c.x), clean_hdr(c.y), clean_hdr(c.z));
    return dot(rgb, float3(0.2126, 0.7152, 0.0722));
}

[numthreads(8, 8, 1)]
void larp_dlss_mask_combine(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= width || id.y >= height)
        return;

    float firefly = 0.0;
    if ((flags & (USE_COLOR_FIREFLY | WRITE_COLOR)) != 0u)
    {
        uint2 cq = min(id.xy, uint2(c_max_x, c_max_y));
        float4 c = color_in.Load(int3(cq, 0));
        float3 rgb = float3(clean_hdr(c.x), clean_hdr(c.y), clean_hdr(c.z));
        if ((flags & WRITE_COLOR) != 0u)
        {
            float alpha = isfinite(c.w) ? saturate(c.w) : 1.0;
            color_out[id.xy] = float4(rgb, alpha);
        }
        if ((flags & USE_COLOR_FIREFLY) != 0u)
        {
            float luma = dot(rgb, float3(0.2126, 0.7152, 0.0722));
            if (luma > 4.0)
            {
                // Local 3x3 spatial-contrast guard: average finite non-negative luma of
                // in-bounds 8-neighbors so flat sunlit facades (ratio ~ 1.0) stay at 0.0
                // while isolated specular fireflies / glints keep full reactive protection.
                float n_sum = 0.0;
                uint n_cnt = 0u;
                int2 ci = int2(cq);
                int2 c_max = int2(int(min(c_max_x, width - 1u)), int(min(c_max_y, height - 1u)));
                [unroll] for (int dy = -1; dy <= 1; ++dy)
                {
                    [unroll] for (int dx = -1; dx <= 1; ++dx)
                    {
                        if (dx == 0 && dy == 0)
                            continue;
                        int2 nq = ci + int2(dx, dy);
                        if (nq.x < 0 || nq.y < 0 || nq.x > c_max.x || nq.y > c_max.y)
                            continue;
                        n_sum += hdr_luma(color_in.Load(int3(nq, 0)));
                        n_cnt += 1u;
                    }
                }
                if (n_cnt > 0u)
                {
                    float neighbor_mean = n_sum / float(n_cnt);
                    if (luma > max(neighbor_mean * 2.5, 2.0))
                    {
                        float ratio = luma / max(neighbor_mean, 0.25);
                        float contrast = saturate((ratio - 2.5) / 1.5);
                        firefly = saturate((luma - 4.0) / 12.0) * 0.85 * contrast;
                    }
                }
            }
        }
    }

    if ((flags & WRITE_MASK) != 0u)
    {
        uint2 rq = min(id.xy, uint2(r_max_x, r_max_y));
        uint2 tq = min(id.xy, uint2(t_max_x, t_max_y));
        float r = (flags & NO_REACTIVE) != 0u ? 0.0 : clean_mask(reactive_in.Load(int3(rq, 0)).x);
        float4 ts = transparency_in.Load(int3(tq, 0));
        float t = (flags & NO_TRANSPARENCY) != 0u ? 0.0 : clean_mask(ts.x);
        if ((flags & (TRANSPARENCY_ALPHA | NO_TRANSPARENCY)) == TRANSPARENCY_ALPHA)
            t = max(t, clean_mask(ts.w));
        float title_mask = max(r, t);
        if ((flags & CONTINUOUS_RR) != 0u)
        {
            float m = max(title_mask, firefly);
            mask_out[id.xy] = (flags & RESPONSIVITY_MODE) != 0u ? clamp(m, -1.0, 1.0) : saturate(m);
        }
        else
        {
            mask_out[id.xy] = title_mask >= 0.5 ? 1.0 : 0.0;
        }
    }
}
