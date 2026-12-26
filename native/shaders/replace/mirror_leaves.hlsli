// mirror_leaves.hlsli: how well a reflected ray sees leaves, an addition of ours and not the console's, used by the replacements of the
// six programs that trace the reflections (RaytraceVBuffer_ShaderBinning and its _RayBinning, _Shared, _Mixed and _WithFar forms).
//
// What the console does, read in these programs. A leaf is two triangles with a picture on them, and there are two savings where a ray meets
// one:
// - The holes are counted. The pixel's word from the pass before says whether leaves are looked at for this ray at all (bit 27), and the
//   constants how many holes it may go through, by how far the pixel is; a ray whose word has no bit 30 goes through one at the most. The
//   next leaf after that is taken whole, hole or not: its two triangles stand in the mirror as a flat piece with straight edges.
// - The level of the picture is 7 + log2 of the ray's width where it meets the leaf, and the width grows with the way from the mirror by a
//   number of the constants, the same for every pixel and every size of the screen. On a console's screen that is wide. (No level is smaller
//   than 64 texels.) A coarse level gives leaves the shapes of its texels: ragged clumps of several pixels.
// Solid things in the same mirror have clean edges: the rays are traced at the size that is drawn while Ray Reconstruction makes the picture.
//
// What this changes, only for the rays of the reflections (kind 0 of the program's three) and only while the first word below says so:
// - Every ray looks at leaves, and goes through MIRROR_LEAVES holes. Whether the materials are there to look at is still the title's to say
//   (the mask in its constants, which the programs go on to test). The walk's own end after a number of triangles stays as it is.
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
// - what the second kind of rays is for (kind 1, taken from a list as kind 2 is): it stays as it is;
// - the cost.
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

// A ray of kind `kind` is set up, from a surface that is `from` away. `words`: ours.
void mirror_leaves_ray(float2 words, uint kind, float from)
{
    mirror_leaves_on = asuint(words.x) == MIRROR_LEAVES_ON && kind == 0;
    mirror_leaves_pixel = mirror_leaves_on ? words.y : 0.0f;
    mirror_leaves_from = from;
}

// How many holes it goes through. `title`: as many as the title has it.
uint mirror_leaves_holes(uint title) { return mirror_leaves_on ? max(title, MIRROR_LEAVES) : title; }

// How wide it is at a leaf that is `t` away from the surface. `title`: as wide as the title has it.
float mirror_leaves_width(float t, float title)
{
    return mirror_leaves_pixel > 0.0f ? min(title, mirror_leaves_pixel * (mirror_leaves_from + t)) : title;
}

#endif
