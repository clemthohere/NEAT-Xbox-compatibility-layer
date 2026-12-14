// The facing walk in two opaque queries.
//
// Eighteen ray tracing programs (the vertex buffer's ray, the gathers, the screen probes) walk a
// structure with every triangle non-opaque: each candidate comes back to the shader, a front face
// keeps the nearest front t (F, the walk's own min) and a back face commits (B, the nearest back
// face, as the query keeps it). Every candidate is a trip out of the ray tracing unit and back.
//
// facing_fast gives the same B, hit and F class from two opaque queries the hardware runs whole:
// - Q1, FORCE_OPAQUE | CULL_FRONT_FACING_TRIANGLES over [0, tmax]: the nearest back face, B*.
//   The walk's committed hit is the nearest back face in [0, tmax]: the same triangle and t.
// - Q2, FORCE_OPAQUE | CULL_BACK_FACING_TRIANGLES over [0, max(next float after B*, band_end)]:
//   the nearest front face, F*. The walk's F is the min of the front faces it was offered, which
//   are every front face below B* (the query's committed t only shrinks to B*) and some of those at
//   or past it, in an order the hardware picks. Below B*: F = min(F0, F*), exactly. At or past B*
//   up to band_end (the consumer's X, the only place F is compared with a value of its own other
//   than B): the walk's F depends on the order, so the lane falls back to the walk.
// The lane falls back to the walk (exact = false) where the two queries cannot answer for it:
//   why 1: Q1 committed a front face (an instance with TRIANGLE_CULL_DISABLE: culling is off for it,
//          so Q1 saw both sides);
//   why 2: Q2 found a front face at or past B* (a tie, or one in the consumer's band).
// Each site keeps its original walk for those lanes, so every lane's result is the walk's.
//
// FACING_FAST 0: each site compiles its original lines (#else), token for token today's code.
// FACING_VALIDATE 1: each site runs both, keeps the walk's values and counts per site at
// FACING_COUNTS_AT in u252 space1 (rt_counts): see facing_count.

#ifndef FACING_FAST
#define FACING_FAST 1
#endif
#ifndef FACING_VALIDATE
#define FACING_VALIDATE 0
#endif

struct FacingFast {
    bool exact;   // the queries answer for the lane; else run the walk
    bool hit;     // a back face committed
    float t;      // its t (tmax without one)
    uint front;   // the walk's F: min(F0, the nearest front face below B*)
    uint why;     // 0, or why the walk is needed (1 front face in Q1, 2 front face at or past B*)
};

// The walks' min: as the translation computes it (signed zeros kept as the console's v_min does).
uint facing_min(uint f, float t) {
    uint o = f | asuint(t);
    return asuint(((o & 0x7FFFFFFFu) == 0u) ? asfloat(o) : min(asfloat(f), t));
}

// The end of the band where the walk's F depends on the order: the consumer's X when F0 is not
// below it (else F stays F0 or below, whatever the walk meets past B*), clamped to tmax.
float facing_band_end(float x, uint f0, float tmax) {
    return (x <= asfloat(f0)) ? min(x, tmax) : 0.0f;
}

FacingFast facing_fast(RaytracingAccelerationStructure s, float3 o, float3 d, float tmax, uint f0,
                       bool keep_front, float band_end, bool front_on_miss) {
    FacingFast r;
    r.exact = true;
    r.hit = false;
    r.t = tmax;
    r.front = f0;
    r.why = 0u;
    {
        RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_FRONT_FACING_TRIANGLES | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
        RayDesc ray = { o, 0.0f, d, tmax };
        q.TraceRayInline(s, RAY_FLAG_NONE, 0xFFu, ray);
        q.Proceed();
        if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
            if (q.CommittedTriangleFrontFace()) {
                r.exact = false;
                r.why = 1u;
                return r;
            }
            r.hit = true;
            r.t = q.CommittedRayT();
        }
    }
    if (!keep_front || (!r.hit && !front_on_miss)) {
        return r;
    }
    // Up to the next float after B*: a front face at B* itself is found, and falls back (tie).
    float t2max = r.hit ? max(asfloat(asuint(r.t) + 1u), band_end) : tmax;
    {
        RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_BACK_FACING_TRIANGLES | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
        RayDesc ray = { o, 0.0f, d, t2max };
        q.TraceRayInline(s, RAY_FLAG_NONE, 0xFFu, ray);
        q.Proceed();
        if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
            float t2 = q.CommittedRayT();
            if (!q.CommittedTriangleFrontFace() || (r.hit && t2 >= r.t)) {
                r.exact = false;
                r.why = q.CommittedTriangleFrontFace() ? 2u : 1u;
                return r;
            }
            r.front = facing_min(f0, t2);
        }
    }
    return r;
}

// A lane the queries were not tried for: the walk answers.
FacingFast facing_walk_needed() {
    FacingFast r;
    r.exact = false;
    r.hit = false;
    r.t = 0.0f;
    r.front = 0u;
    r.why = 0u;
    return r;
}

// Whether a lane that traces runs the walk: where the queries did not answer for it, and on
// every lane in the validate build (which keeps the walk's results).
bool facing_walks(bool traced, FacingFast ff) {
#if FACING_VALIDATE
    return traced;
#else
    return traced && !ff.exact;
#endif
}

// The walk's starting F: the queries' F where they answered (the walk then does not run).
uint facing_front0(FacingFast ff, uint f0) {
#if FACING_VALIDATE
    return f0;
#else
    return ff.exact ? ff.front : f0;
#endif
}

#if FACING_VALIDATE
// Per site, 12 dwords from FACING_COUNTS_AT + 48 * site: lanes, exact, why 1, why 2, the cap guard
// off, walk capped, hit differs, B differs, F class differs, F bits differ (same class), the most
// candidates a walk ran (max), the lanes whose walk hit.
#ifndef FACING_COUNTS_AT
#define FACING_COUNTS_AT 34064u
#endif
RWByteAddressBuffer facing_counts : register(u252, space1);

void facing_add(uint site, uint cell, uint n) {
    if (n != 0u) {
        uint was;
        facing_counts.InterlockedAdd(FACING_COUNTS_AT + 48u * site + 4u * cell, n, was);
    }
}

// The F class: what the consumers can tell apart. On a hit F is read as X > F and B < F (and
// 0 != F); two values whose answers agree for this X and B are the same class. On a miss
// (not capped) F is read as 0 != F.
bool facing_same_class(bool hit, uint fa, uint fb, float b, float x) {
    if (fa == fb) {
        return true;
    }
    float a = asfloat(fa);
    float c = asfloat(fb);
    if (!hit) {
        return (fa != 0u) == (fb != 0u);
    }
    return ((x > a) == (x > c)) && ((b < a) == (b < c)) && ((fa != 0u) == (fb != 0u));
}

// One lane's comparison, counted wave-wide (one atomic per cell per wave).
void facing_count(uint site, bool lane, FacingFast ff, bool guard_off, bool walk_capped, bool walk_hit,
                  float walk_t, uint walk_front, uint walk_n, float x) {
    bool cmp = lane && ff.exact && !walk_capped;
    bool hit_differs = cmp && (ff.hit != walk_hit);
    bool b_differs = cmp && !hit_differs && walk_hit && (asuint(ff.t) != asuint(walk_t));
    bool same = facing_same_class(walk_hit, ff.front, walk_front, walk_t, x);
    bool f_class = cmp && !hit_differs && !same;
    bool f_bits = cmp && !hit_differs && same && (ff.front != walk_front);
    uint counts[10] = {
        WaveActiveCountBits(lane),
        WaveActiveCountBits(lane && ff.exact),
        WaveActiveCountBits(lane && ff.why == 1u),
        WaveActiveCountBits(lane && ff.why == 2u),
        WaveActiveCountBits(lane && guard_off),
        WaveActiveCountBits(lane && walk_capped),
        WaveActiveCountBits(hit_differs),
        WaveActiveCountBits(b_differs),
        WaveActiveCountBits(f_class),
        WaveActiveCountBits(f_bits),
    };
    uint hits = WaveActiveCountBits(lane && walk_hit);
    uint most = WaveActiveMax(lane ? walk_n : 0u);
    if (WaveIsFirstLane()) {
        [unroll] for (uint i = 0u; i < 10u; i++) {
            facing_add(site, i, counts[i]);
        }
        facing_add(site, 11u, hits);
        if (most != 0u) {
            uint was;
            facing_counts.InterlockedMax(FACING_COUNTS_AT + 48u * site + 40u, most, was);
        }
    }
}
// The validate build's probe: the original walk (every triangle non-opaque, a front face keeps the
// least t, a back face commits, stopped at the cap) and the two queries on another structure with
// the same ray and X, counted at their own site. The facing walks' own structure can be empty where
// a run stands; the probe checks the queries against a walk that meets triangles.
struct FacingRef {
    bool hit;
    float t;
    uint front;
    uint n;
    bool capped;
};

FacingRef facing_walk_ref(RaytracingAccelerationStructure s, float3 o, float3 d, float tmax, uint f0, uint cap) {
    FacingRef r;
    r.hit = false;
    r.t = 0.0f;
    r.front = f0;
    r.n = 0u;
    r.capped = false;
    RayQuery<RAY_FLAG_FORCE_NON_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
    RayDesc ray = { o, 0.0f, d, tmax };
    q.TraceRayInline(s, RAY_FLAG_FORCE_NON_OPAQUE, 0xFFu, ray);
    while (q.Proceed()) {
        r.n += 1u;
        if (cap <= r.n) {
            q.Abort();
            r.capped = true;
            break;
        }
        float ct = q.CandidateTriangleRayT();
        if (q.CandidateTriangleFrontFace()) {
            r.front = facing_min(r.front, ct);
        } else {
            q.CommitNonOpaqueTriangleHit();
        }
    }
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
        r.hit = true;
        r.t = q.CommittedRayT();
    }
    return r;
}

void facing_probe(uint site, RaytracingAccelerationStructure s, bool lane, float3 o, float3 d, float tmax, uint f0,
                  uint cap, float x) {
    if (lane) {
        FacingRef w = facing_walk_ref(s, o, d, tmax, f0, cap);
        FacingFast ff = facing_fast(s, o, d, tmax, f0, true, facing_band_end(x, f0, tmax), false);
        facing_count(site, true, ff, false, w.capped, w.hit, w.t, w.front, w.n, x);
    }
}
#endif
