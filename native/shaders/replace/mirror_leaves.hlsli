// mirror_leaves.hlsli: how well a reflected ray sees leaves, an addition of ours and not the console's, used by the replacements of the
// six programs that trace the reflections (RaytraceVBuffer_ShaderBinning and its _RayBinning, _Shared, _Mixed and _WithFar forms).
//
// What the console does, read in these programs. A leaf is two triangles with a picture on them, and there are two savings where a ray meets
// one:
// - The holes are counted. The pixel's word from the pass before says whether leaves are looked at for this ray at all (bit 27), and the
//   constants how many holes it may go through, by how far the pixel is; a ray whose word has no bit 30 goes through one at the most. The
//   next leaf after that is taken whole, hole or not: its two triangles stand in the mirror as a flat piece with straight edges.
// - What mirrors in glass (kind 2; 0 is solid things, 1 water) has a shorter way: one hole takes up all the holes there are, so the next leaf
//   is taken whole, and a leaf's picture is read at level 3 and is there from an alpha of 0.1 on, whatever its material says. Trees in a
//   window are made of whole cards.
// - Elsewhere the level of the picture is 7 + log2 of the ray's width where it meets the leaf, and the width grows with the way from the mirror by a
//   number of the constants, the same for every pixel and every size of the screen. On a console's screen that is wide. (No level is smaller
//   than 64 texels.) A coarse level gives leaves the shapes of its texels: ragged clumps of several pixels.
// Solid things in the same mirror have clean edges: the rays are traced at the size that is drawn while Ray Reconstruction makes the picture.
//
// What this changes, for solid things, water and glass alike, and only while the first word below says so:
// - Every ray looks at leaves, and goes through MIRROR_LEAVES holes. Whether the materials are there to look at is still the title's to say
//   (the mask in its constants, a bit for each kind, which the programs go on to test): all three read the same ones, so what one kind may
//   look at the others may too. The walk's own end after a number of triangles stays as it is.
// - A leaf in glass is there from its material's own least alpha on, one hole counts as one, and its picture is read at the ray's level, as
//   the title has it for solid things.
// - The ray is no wider than a pixel of the finished picture is at the leaf, with the way from the eye to the mirror counted in. Only while
//   Ray Reconstruction makes the picture: it gathers the frames that a finer level takes to come to rest.
//
// The cost is the reads of the pictures behind the first hole, and of finer levels. On a card that knows of the holes by itself (opacity
// micromaps, src/render/micromaps.rs) most of the holes never come here, and are not counted either.
//
// The words: user-data dwords 0 and 1, which none of the six reads. The renderer writes MIRROR_LEAVES_ON and the angle of a pixel of the
// finished picture (its width at a distance of 1; 0: the title's width stays), or 0 and 0 (LARP_MIRROR_LEAVES=0): then everything is the
// title's (src/render/mirror_leaves.rs).
//
// Not established (nothing here was run on a card):
// - which of the two makes how much of the ragged trees seen in a window: a picture with the words and one without are to show it;
// - how wide the title's constants make a ray: ours counts only where it is the narrower;
// - the cost.
//
// For tests, the lowest bits of the first word (`set mirror_leaves test<sum>` in a scene, LARP_MIRROR_LEAVES=test<sum>), all together 0 in play:
// - 1, 2, 4: the rays of solid things, water, glass hit nothing;
// - 8: they take the card of a simplified tree (0x20 of the mask) and not its solid twin (0x40);
// - 16: a leaf whose material has no least alpha is asked for its picture from 0.1 on, instead of being there whole;
// - 32: solid triangles are asked too, and what a micromap calls solid.
//
// It binds nothing of its own.
#ifndef MIRROR_LEAVES_HLSLI
#define MIRROR_LEAVES_HLSLI

static const uint MIRROR_LEAVES_ON = 0x4641454Cu;
static const uint MIRROR_LEAVES = 24;

// Of the ray this lane traces.
static bool mirror_leaves_on = false;
static float mirror_leaves_pixel = 0.0f;
static float mirror_leaves_from = 0.0f;
static uint mirror_leaves_kind = 0;
static uint mirror_leaves_test = 0;

// A ray of kind `kind` (0 solid things, 1 water, 2 glass) is set up, from a surface that is `from` away. `words`: ours.
void mirror_leaves_ray(float2 words, uint kind, float from)
{
    uint test = asuint(words.x) ^ MIRROR_LEAVES_ON;
    mirror_leaves_on = test < 64u;
    mirror_leaves_test = mirror_leaves_on ? test : 0u;
    mirror_leaves_kind = kind;
    mirror_leaves_pixel = mirror_leaves_on ? words.y : 0.0f;
    mirror_leaves_from = from;
}

// What it can hit, and how. `title`: as the title has it.
uint mirror_leaves_mask(uint title)
{
    if (mirror_leaves_test >> min(mirror_leaves_kind, 2u) & 1u) return 0u;
    return mirror_leaves_test & 8u ? title ^ 0x60u : title;
}
uint mirror_leaves_flags(uint title) { return mirror_leaves_test & 32u ? title | RAY_FLAG_FORCE_NON_OPAQUE : title; }

// From which alpha on a leaf is there, by its material's word (`material`) and what kind that is (`what`, its first word).
float mirror_leaves_limit(float material, uint what)
{
    return mirror_leaves_test & 16u && (what & 7u) == 3u && !(material > 0.0f) ? 0.1f : material;
}

// The kinds of rays one of which has to be allowed to look at leaves. `title`: this ray's own.
uint mirror_leaves_kinds(uint title) { return mirror_leaves_on ? 7u : title; }

// From which alpha on a leaf in glass is there. `title`: as the title has it; `material`: as its material says (0: it does not).
float mirror_leaves_least(float title, float material) { return mirror_leaves_on && material > 0.0f ? material : title; }

// How many holes it goes through. `title`: as many as the title has it.
uint mirror_leaves_holes(uint title) { return mirror_leaves_on ? max(title, MIRROR_LEAVES) : title; }

// How wide it is at a leaf that is `t` away from the surface. `title`: as wide as the title has it.
float mirror_leaves_width(float t, float title)
{
    return mirror_leaves_pixel > 0.0f ? min(title, mirror_leaves_pixel * (mirror_leaves_from + t)) : title;
}

#endif
