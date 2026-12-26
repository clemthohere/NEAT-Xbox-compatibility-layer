// a6a6702e5c2a8ba9, mesh: the ground cover's instanced plants, bent by the wind (behind pixel program 43fc2af1f70920f1).
// From Tequila (github.com/recompdev/tequila, `shaders/native`, GPL-3.0).
//
// It stands in for the translated program and binds just what that binds (the renderer's table words: a view's number and shift, or a short
// address), so it goes in its place as it is. The replacements in the folder above read tables of other words. The maker of the pack
// (native/tools/pack-builder/src/meshes.rs) knows the bindings it was written for.
//
// Same counts, triangles and calculation, in the translated program's order; what is hashed is `precise` to the bit. What is quicker, as
// Tequila measured it with the draws of a frame outside the game (NVIDIA RTX 4080):
//   - both frames' wind in one go, all samples placed by the plant's place together;
//   - little is held while it waits: volumes before gusts, the end's constants loaded at the end. (All loads at the start and four gusts a
//     turn make the shortest chain of loads, and were slower than the translated program.)
//   - in the loops one load a wave brings all rows of a volume or gust: each lane asks for another row. The same for the constants at the
//     start was slower.
#define GUSTS 2
#define TILES 4

#include "plants.hlsli"
