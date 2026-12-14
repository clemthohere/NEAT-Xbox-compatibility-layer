// c256ba4a5ae07ebe, compute: CS_DenoiseSpatialSeparableX_0e2554f4, the blur of the sun's shadow along the image's rows.
// 58eaf4a171102e0a is the same down the columns and runs on this one's output; both bodies are sun_blur.hlsli, and what is
// said here of the axis holds for Y with the other one.
//
// The console program, for each pixel of an 8x8 tile (one wave of 64; pixel = 8 * group + (lane & 7, lane >> 3)):
// - uv = (pixel + 0.5) * (table 1 +0x0's float2 at 0x4c); a pixel with uv outside [0, 1) stores nothing (0x58-0xa4);
// - the normal (table 0 +0x680, decode_normal), the blur radius (table 1 +0x20, a 1/8 size map, sampled at uv, times 48
//   pixels) and the pixel's shadow word (table 1 +0x40: the square root of the visibility in the low byte, the frame
//   count in the four bits above) (0xd4-0x110);
// - the radius along the axis is the map's, down to a quarter of it as the surface turns edge on (axis_radius; the image's
//   axes are rows 8 and 9 of table 1 +0xc0, row 10 is the view axis). Under half a pixel the word is stored as it is
//   (0x288);
// - else the mean of the visibility over the taps on both sides at `spacing`, 2 * spacing, ... below the radius (at most
//   48), each weighted saturate(radius - distance), the pixel itself saturate(radius). The spacing is 1 below a radius of
//   4, 2 below 16, 3 from there. A tap counts where abs(1 - z / z_tap) is less than distance * (0.000625 + 0.004375 * (1 -
//   abs(normal . view axis))), z from table 1 +0x60's depth (0x2a4-0x4f8). The count stored is the weighted mean of the
//   taps' counts, rounded, but 0 as soon as one of the taps has count 0;
// - the store (table 1 +0xa0, 0x530): the word in all four components.
// Here z is not made: the two tests are the same one written with abs(1 + c - depth), a constant / z (c at 0xc of table 1
// +0x0; the constant at 0x8 cancels). The normal is not read where the map's radius alone is under half a pixel.
//
// Departure from the console code (stripes in soft sun shadows): the spacing is 1 at every radius, where the console takes
// every second pixel from a radius of 4 and every third from 16. The console's taps then come from one half (a third) of
// the pixels and the next pixel's from another, and the parts, which hold different rays, do not mix: the mean changes from
// pixel to pixel, stripes two or three pixels wide that the later passes keep.
// - Measured: the new Y rule run on a recorded X output (one frame, indoors) against the recorded Y output. The change from
//   row to row on two walls goes from 2.16 to 0.67 and from 1.56 to 0.21 (% of full, in the stored square root). X's input
//   was not recorded, so its own stripes, along the rows, could not be measured.
// - Simulated: both passes over drawn rays on the same walls. The change from row to row goes from 2.8 to 0.2 and from 2.2
//   to 0.2, from column to column from 2.7 to 0.3 and from 2.2 to 0.2. This takes away the stripes, not all of the noise
//   they are made of: blotches wider than the stripes stay, and the error against the smooth shadow goes from 5.5 to 5.3
//   and from 2.7 to 1.8.
//
// Departure from the console code (shadows on flat ground are not blurred down the image): a tap also counts when it lies
// on the pixel's own plane. The console's test allows a depth change of 0.06% to 0.5% a pixel. On a plane the change a
// pixel is the same for every tap, so the test takes all of them or none: none on level ground from about five times the
// eye's height away (some 12 m), and Y leaves the rows as X made them, each with its own noise. Here the plane comes from the
// pixel's two nearest neighbours on one side of the axis, the flatter of two sides that are planes, and a tap is compared
// with the plane's depth at its place, with the console's tolerance.
// - A tap the console's test takes keeps its weight, so a surface that is filtered today gets the same taps as before, and
//   those between them.
// - A tap only the plane's test takes is weighted by the radius that covers on the plane what the map's radius covers on a
//   surface facing the camera. On level ground far away that is a few pixels (4 to 5 where the map says 25 to 29), so
//   the shadows of thin things do not run together down the image.
// - Beside a depth edge the flatter side is the pixel's own surface, and a tap past the edge mostly fails its plane. On a
//   round body just in front of a wall the plane can meet the wall: in a drawn room 0.1% of the pixels, at a person's
//   outline, got 0.1 to 0.3 of full light more than with the console's rule.
// - Measured: the new Y rule on recorded frames. In one, street ground seen through a window (Y's recorded output equals
//   its input there), the change from row to row goes from 3.06 to 0.18 and from column to column from 3.31 to 0.88. In
//   another, a far road (run on Y's recorded output: the console's Y takes no tap there, so it is X's), they go from 2.67
//   to 0.43 and from 2.77 to 1.27, with the mean shadow the same to 0.1. On a further patch of that road, where the map
//   says 18 pixels and that covers 2.6 on the plane, it does little: 2.81 to 2.40 and 2.02 to 1.89. The stripes left are
//   the console's X's, three pixels wide.
// - Simulated: what passes between surfaces. On two recorded depth and normal images, the surfaces that face up fully lit
//   and the rest dark, both passes put 8.1% and 8.0% of full light on the wrong surface with the console's rule and 8.4%
//   and 8.3% with this one (a car and a person on a street; a person over open ground), most of the change from the
//   spacing. The plane's test makes 0.1% and 0.2% of the pixels worse by over a tenth of full, and 0.2% and 0.9% better.
// That this is the noise seen on roads while driving is not shown: no recording of driving was at hand.
//
// Departure from the console code (a rounding case): where the normal lies along the image's axis, rounding can make their
// product a hair over 1. The console takes the square root of 1 minus it, which is no number, and its minimum with 48 then
// gives the full 48 pixels whatever the map says (by the instructions' rules; not seen in a recording). Here the angle is 0
// and the radius a quarter of the map's, as beside it.
//
// The count 0 still comes only from the taps the console takes (its spacing and its depth test): counted over every new
// tap, resets would reach 1.5 to 2 times as many pixels on recorded shadows, and up to 7 times where single pixels reset.
//
// Departure from the console code, off (SUN_BLUR_KEEP_COUNT 0; set it to 1 to try it): one tap of count 0, a pixel the
// light's history was dropped for, gives count 0 to every pixel it reaches, up to 47 away in each pass, and the next frame
// starts them all anew. With 1 the count is 0 only where the pixel's own is or where such taps hold more than a quarter of
// the weight. No recording shows how much that changes.
//
// Checked: with SUN_BLUR_CONSOLE 1 and the translation's inputs, on the card, X and Y give the translation's words in
// 99.997% of the pixels or more (three scenes; the rest is rounding at a limit). The numbers above are from a port of this
// filter to arrays; the recorded images have 8 bits of depth, so planes fitted to them stand in for it there. At 1920x1088
// the two passes together take 0.24 ms with one recorded radius map and 0.43 ms with another (wide radii), the
// translation's 0.15 and 0.22. At most, with the map at 48 pixels everywhere, 0.74 ms against 0.31.
//
// Written by hand from the console code (its disassembly; offsets are the console program's), the translation the
// cross-check. The interface is the translation's without its promoted views, as a program with a replacement gets it
// (README "The one rule"): user data b0 space0, 8 dwords (4: table 0, 5: table 1); t252 and t253 space1; sampler s0 (table 1
// +0x20's); views from the heap at the slots it reads, typed as the translation's handles, with its clamps. Lanes: lane t
// of the console's wave is SV_GroupIndex t; X shares nothing between lanes.

#define SUN_BLUR_AXIS 0
#include "sun_blur.hlsli"

[WaveSize(32)]
[numthreads(64, 1, 1)]
void main(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    sun_blur(group.xy * 8u + uint2(lane & 7u, lane >> 3u));
}
