<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/neat-banner-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/neat-banner-light.svg">
  <img alt="NEAT: a console title as a native Windows program, with path traced light" src="docs/neat-banner-dark.svg" width="100%">
</picture>

<p align="center">
  <strong>Windows x64 · NVIDIA RTX · Direct3D 12 · GPL-3.0-or-later</strong><br>
  The best picture an RTX card can make of it, at an even pace.
</p>

> **Bring your own legally obtained game files.** This independent project includes no game files, saves, shader dumps or proprietary runtimes, and has no
> affiliation with the publisher or the platform holder.

## What NEAT is

NEAT turns your own copy of an Xbox Series title into a Windows program. The title's x64 code runs as it is. The 84 functions of its engine that wrote
packets for the console's graphics chip are replaced by ours, which make ordinary Direct3D 12 calls. No console is imitated, and no shader is translated
while you play: all of them are rebuilt once, before the first start.

This native program is based on Hustler and lives in [`native/`](native/README.md). The older compatibility layer is still here and described in
[docs/LAYER.md](docs/LAYER.md). The launcher uses the native program wherever it is installed.

## The picture

- **Path tracing.** Bounced light, reflections, lamps, sun shadows, glass, water and the light in the haze all come from real rays, with light reservoirs
  over frames and neighbours (ReSTIR) and a cache of light by place. Off, light, normal, high or max, changed while you play.
- **DLSS Ray Reconstruction on raw rays.** The shadows go to it without the console's blur passes in front, with or without path tracing.
- **Leaves and fences with their real holes** in shadows and reflections. RTX cards from the 40 series on test them in
  hardware (opacity micromaps).
- **Reflections of the real scene.** Mirrors and windows show real trees twice as far as the title does, and textures as sharp as the finished picture.
- **Weather that works.** Rain falls, wets the ground and leaves puddles.
- **An even pace.** Pipelines are compiled before play and kept, so new places do not stutter.

DLSS, XeSS and FSR upscaling, NVIDIA Reflex, HDR, mouse and keyboard, and pads are there as well. Frame generation is optional, and none of the numbers below
use it.

## Measured

RTX 5080 Laptop 16 GB, no frame generation, version `8ac9081` (26 December 2026). Medians and 99th percentiles are frame times.

| Scene | Path tracing | fps | Median | p99 |
| --- | --- | ---: | ---: | ---: |
| Busy street at noon, 4K output, DLSS Performance | off | 35.3 | 28.3 ms | 33.2 ms |
| | light | 30.2 | 33.1 ms | 36.0 ms |
| | normal | 29.1 | 34.4 ms | 37.2 ms |
| | high | 27.2 | 36.7 ms | 39.9 ms |
| Route through the city, 2560 x 1440 output | off | 53.4 | 18.6 ms | 23.3 ms |

On the route, 4 of 9,101 frames took more than one and a half times the median.

## What you need

- Windows 10 or 11, 64-bit
- A graphics card with Shader Model 6.6, mesh shaders, DXR 1.1, enhanced barriers, tiled resources tier 2 and Resizable BAR switched on. NEAT is made and tested
  on NVIDIA RTX only
- For path tracing: an RTX card, DLSS and Ray Reconstruction. It takes 435 MiB of the card's memory, or 966 MiB when the title draws more than 2.1 million
  pixels itself
- Your own copy of the title

## Get it

**There is no download of the native program yet.** [Release v0.2.0](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases) contains the older
compatibility layer only. Until the next release, build it yourself:

1. Install [Rust](https://rustup.rs) (the version in `rust-toolchain.toml` is chosen by itself), Visual Studio Build Tools with C++ x64, a Windows SDK with
   `dxc.exe`, Git and Node.js with pnpm.
2. Clone this repository into a short path and run, from a clean checkout:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
   ```

3. Unpack `dist\neat-win64.zip` outside of the game's folder and start `neat-launcher.exe`.
4. Choose the game's folder, let the launcher install the runtimes it lists, and press **Play**. The first start rebuilds the shaders and compiles the pipelines,
   which took about 15 minutes on the PC above. Later starts reuse them.

In the game, **F10** opens the settings (path tracing among them), **F9** shows how it runs and **F7** changes to the first person.

## Known issues

- At night, rooms behind glass doors are darker with path tracing than without. A fix is on `hustler-next` and is being tested.
- By day, rain makes the picture darker than it should.
- HDR has not been checked on an HDR screen.

## Branches

| Branch | |
| --- | --- |
| `hustler` | the native program, every version of it tested in the game. This is the default |
| `hustler-next` | what the next version will be, still being tested |
| `multithread` | the older compatibility layer, no longer developed |

How it works inside: [the renderer](native/docs/PC_RENDER.md), [the system side](native/docs/PC_SYSTEM.md), [building the native program by hand](native/README.md).

## License and credits

[GPL-3.0-or-later](LICENSE). The notices in the source files are kept.

- **Hustler**, by CoinTosser, is what the native program is based on, from the cleaned copy by skodar as continued by SavageCore. It began as a fork of
  **VODKA** 0.7.0 by skuza and contributors, itself a fork of **larp**.
- **[VIPT](https://github.com/noasden/VIPT)** 0.3.4, by noasden, is where the path traced light comes from. Only that part of it is used, read through and compiled from
  its sources.
- **[Tequila](https://github.com/recompdev/tequila)**: several of the renderer's rules for barriers, textures and the end of a frame.
- **Whiskey**, by [@frizzynero](https://x.com/frizzynero): the launcher's foundation.
- Everybody whose work is in the older layer is named in [docs/LAYER.md](docs/LAYER.md#license-and-credits), which a packaged build has as `licenses\LAYER.md`.
