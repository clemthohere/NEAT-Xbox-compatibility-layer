// mirror_leaves.hlsli: how many leaves a reflected ray looks through, an addition of ours and not the console's, used by the
// replacements of the six programs that trace the reflections (RaytraceVBuffer_ShaderBinning and its _RayBinning, _Shared, _Mixed and
// _WithFar forms).
//
// What the console does, read in these programs. A leaf is two triangles with a picture on them. Where a ray meets one the program reads the
// picture and goes on through a hole, but it counts the holes. The pixel's word from the pass before says whether leaves are looked at for
// this ray at all (bit 27), and the constants how many holes it may go through, by how far the pixel is; a ray whose word has no bit 30 goes
// through one at the most. The next leaf after that is taken whole, hole or not: its two triangles stand in the mirror as a flat piece with
// straight edges. That is what makes trees in a window look like blocks. (The rays are traced at the size that is drawn while Ray
// Reconstruction makes the picture, and the picture is read as fine as it has to be: neither makes the blocks.)
//
// What this changes, only for the rays of the reflections (kind 0 of the program's three) and only while the word below says so: every ray
// looks at leaves, and goes through MIRROR_LEAVES holes. Whether the materials are there to look at is still the title's to say (the mask
// in its constants, which the programs go on to test). The walk's own end after a number of triangles stays as it is.
//
// The cost is the reads of the pictures behind the first hole. On a card that knows of the holes by itself (opacity micromaps,
// src/render/micromaps.rs) most of them never come here, and are not counted either.
//
// The word: user-data dword 0, which none of the six reads. The renderer writes MIRROR_LEAVES_ON there, or 0 (LARP_MIRROR_LEAVES=0): then
// everything is the title's (src/render/mirror_leaves.rs).
//
// Not established (nothing here was run on a card):
// - that the blocks seen in a window's trees are all from this: a picture with the word and one without are to show it;
// - what the second kind of rays is for (kind 1, taken from a list as kind 2 is): it stays as it is;
// - the cost.
//
// It binds nothing of its own.
#ifndef MIRROR_LEAVES_HLSLI
#define MIRROR_LEAVES_HLSLI

static const uint MIRROR_LEAVES_ON = 0x4641454Cu;
static const uint MIRROR_LEAVES = 24;

// Leaves are looked at, whatever the ray's word says.
bool mirror_leaves(uint word, uint kind) { return word == MIRROR_LEAVES_ON && kind == 0; }

// How many holes a ray goes through. `title`: as many as the title has it.
uint mirror_leaves(uint word, uint kind, uint title) { return mirror_leaves(word, kind) ? max(title, MIRROR_LEAVES) : title; }

#endif
