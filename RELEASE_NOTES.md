# NEAT v0.2.0 · Pacing, streaming, shader & launcher overhaul

**NEAT v0.2.0** builds on v0.1.6's RTX hardware ray-tracing reimplementation and raw-shadow DLSS Ray Reconstruction pipeline with a major pass across frame pacing, CPU/memory streaming, visual correctness, shader optimization, offline preparation speed, and launcher controls—independently audited end-to-end across all subsystems.

## Highlights

- **Frame pacing, Reflex, DLSS FG & DualSense 250 Hz:**
  - Fixed DLSS Frame Generation output cap handling under frame-rate caps, split Reflex origin/submit markers, added 500 µs adaptive spin & flip-queue rebasing, and upgraded the **F9** HUD with gameplay-only 1%/0.1% lows (`StallFilter`) and a live frame-gen multiplier row.
  - Eliminated 16–32 ms DualSense/DS4 AutoHid input latency with a dedicated 250 Hz waitable timer, exact center-stick neutrality, and clean lone-pad handling.
- **Visual & shader stability:**
  - Fixed black planar/interior mirrors under 3/4-way split lighting (`#22`, `#125`), alias-pool & bindless-slot flicker (exact-page tiling, compute-safe Enhanced Barriers, two-phase slot retirement, `BUFFER_SEQ` isolation), and direct `Dispatch` 65,535 TDR clamping.
  - Added 6 verified `larp-shader` compiler passes (`LARP_VS_ROOT_PACK`, `LARP_PS_UNIFORM_SKIP`, `LARP_DEAD_CHAN_NARROW`, `LARP_F16_EXPAND`, `LARP_GFX10_IDIOMS`, `LARP_DEDUP_QUAD_LANES`), submerged volume column partitioning, exact D16/normalized buffer loads, rounded sun-shadow point sampling, Wave32 entry-barrier reconvergence, and derivative-safe foliage/terrain HLSL updates.
  - Default `mip_bias` upgraded to `Stable` (crisp at native, non-stacking `log2(ratio)` while upscaling).
- **10× faster shader preparation, driver-keyed blobs & lower RAM/VRAM churn:**
  - Multi-threaded ordered `prepare-shaders` with streaming cache keys (`CacheKey::for_version_parts`) while keeping NEAT's cache-cap pruning and standalone **Compile Pipelines**.
  - Windows pipeline blobs are now keyed by GPU + user-mode driver version (`blobs-<vendor>-<device>-<umd>`) with automatic background pruning of superseded driver folders.
  - Lock-free `ViewSlots`, parallel `watch`/`shadow` scans, background `pager` decommit, 64 MiB `wcdemand` LRU, off-lock `xmem` remaps, paced 48 MiB `mips` + idle trims, pooled parallel RT BLAS scratch, pressure-gated + post-startup DXCache trimming, and `passes`/`dlssfg`/`texevents` lifetime leak fixes—while keeping NEAT's 64 MiB octahedral RT normal pool, GPU detile default, and `UPLOAD_LIMIT = 8`.
- **Launcher upgrades:**
  - New Advanced controls for **Shader Preparation Mode** (`Fast` / `Balanced` / `Full`), **Texture Mip Bias** (`Stable` / `Auto` / `Auto · Soft` / `Off` + custom numeric preservation), **Texture Memory Policy**, and **Quad Mask Prewarming**, plus experimental DLSS 5 Neural Rendering runtime support with symlink/junction safety guards and recursive `shader-replace/nvidia-od/` cleanup during updates.

## Install or upgrade

> **Bring your own legally obtained game files.** This release contains no game data, saves, shader cache, or proprietary runtime downloads.

1. Download **`neat-win64.zip`** below and extract the entire archive into a writable folder **outside** your game installation. Keep `neat.exe`, `neat-launcher.exe`, `shader-replace\`, and `shader-replace\raw\` together in the same folder.
2. Run **`neat-launcher.exe`**. Existing profiles and shader caches from NEAT `v0.1.6` or recent VODKA (`v0.7.2+`) / Whiskey builds are reused automatically.
3. Click **Install Missing** on **Home** if you need Direct3D 12 Agility, SDL3, DLSS, DLSS Ray Reconstruction, or XeSS 3.0.2.
4. Click **Prepare Shaders** before your first launch, then **Play**. After your first session, use **Compile Pipelines** while the game is closed to pre-compile recorded pipelines offline.

## Downloads & verification

- **[neat-win64.zip](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.2.0/neat-win64.zip)** — Portable Windows x64 package (`neat.exe`, `neat-launcher.exe`, replacement shaders including `raw/` and `nvidia-od/`, scripts, docs, and third-party notices)
- **[SHA256SUMS.txt](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.2.0/SHA256SUMS.txt)** — SHA-256 digest checked by the launcher updater
- **Complete corresponding source** — Attached automatically by GitHub (`Source code (zip)` / `Source code (tar.gz)`) for tag `v0.2.0` under **GPL-3.0-or-later**.

*Windows executables are not Authenticode signed; verify `neat-win64.zip` against `SHA256SUMS.txt` if desired.*
