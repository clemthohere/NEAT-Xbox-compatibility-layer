# NEAT v0.2.0 · Pacing, streaming, shader & launcher overhaul

**NEAT v0.2.0** builds on v0.1.6's RTX hardware ray-tracing reimplementation and raw-shadow DLSS Ray Reconstruction pipeline with a major pass across frame pacing, CPU/memory streaming, visual correctness, shader optimization, offline preparation speed, and launcher controls—independently audited end-to-end across all subsystems. Most of the ported improvements come from [`recompdev/tequila`](https://github.com/recompdev/tequila) v0.3.0, many of them originating in `larp-more-better` (GPL-3.0-or-later).

> **Upgrading from v0.1.6:** the shader translator changed, so the shader cache is rebuilt. Run **Prepare Shaders** once after upgrading. **Prepare Shaders** now defaults to **Fast** (shaders only); choose **Full** under Advanced → Shader Preparation Mode for v0.1.6's behaviour of also compiling every pipeline.

## Highlights

- **Frame pacing, Reflex, DLSS FG & DualSense 250 Hz:**
  - Fixed DLSS Frame Generation output cap handling under frame-rate caps, split Reflex origin/submit markers, added an adaptive frame-limiter spin tail (1.5 ms start, 0.5–2 ms from measured sleep overshoot) & frame-limiter phase rebasing after a missed tick, and upgraded the **F9** HUD with gameplay-only 1%/0.1% lows (`StallFilter`) and a live frame-gen multiplier row.
  - Eliminated 16–32 ms DualSense/DS4 AutoHid input latency with a dedicated 250 Hz waitable timer, exact center-stick neutrality, and clean lone-pad handling.
- **Visual & shader stability:**
  - Fixed black planar/interior mirrors under 3/4-way split lighting (`#22`, `#125`), alias-pool & bindless-slot flicker (exact-page tiling, compute-safe Enhanced Barriers, two-phase slot retirement, `BUFFER_SEQ` isolation), and direct `Dispatch` 65,535 TDR clamping.
  - Added 6 verified `larp-shader` compiler passes (`LARP_VS_ROOT_PACK`, `LARP_PS_UNIFORM_SKIP`, `LARP_DEAD_CHAN_NARROW`, `LARP_F16_EXPAND`, `LARP_GFX10_IDIOMS`, `LARP_DEDUP_QUAD_LANES`), submerged volume column partitioning, exact D16/normalized buffer loads, rounded sun-shadow point sampling, Wave32 entry-barrier reconvergence, and derivative-safe foliage/terrain HLSL updates.
  - Default `mip_bias` upgraded to `Stable` (crisp at native, non-stacking `log2(ratio)` while upscaling).
  - The engine's default upscaler scale (DLSS/FSR/XeSS) is now Quality (2/3) on Series X too when `upscaler_mode` is unset or `default`; new launcher profiles and the Medium/High presets still choose Performance (Ultra uses Quality).
- **Faster shader preparation, driver-keyed blobs & lower RAM/VRAM churn:**
  - Multi-threaded ordered `prepare-shaders` with streaming cache keys (`CacheKey::for_version_parts`) while keeping NEAT's cache-cap pruning and standalone **Compile Pipelines**. **Prepare Shaders** now defaults to **Fast** (shaders only, no pipelines).
  - Windows pipeline blobs are now keyed by GPU + user-mode driver version (`blobs-<vendor>-<device>-<umd>`) with automatic background pruning of superseded driver folders.
  - Lock-free `ViewSlots`, parallel `watch`/`shadow` scans, background `pager` decommit, 64 MiB `wcdemand` LRU, off-lock `xmem` remaps, paced 48 MiB `mips` + idle trims, pooled parallel RT BLAS scratch, pressure-gated + post-startup DXCache trimming, and `passes`/`dlssfg`/`texevents` lifetime leak fixes—while keeping NEAT's 64 MiB octahedral RT normal pool, GPU detile default, and `UPLOAD_LIMIT = 8`.
  - New defaults: XMA audio decoder threads run at `HIGHEST` instead of `TIME_CRITICAL` priority (`LARP_XMA_PRIORITY=time_critical` restores it), and parallel RT acceleration-structure builds (`LARP_RT_PARALLEL`) and D3D12 residency priorities (`LARP_RESIDENCY_PRIORITY`) are on (`=0` turns either off).
- **Launcher upgrades:**
  - New Advanced controls for **Shader Preparation Mode** (`Fast` / `Balanced` / `Full`), **Texture Mip Bias** (`Stable` / `Auto` / `Auto · Soft` / `Off`; an existing numeric bias is kept and shown as Custom, new numeric values can no longer be typed in), **Texture Memory Policy**, and **Quad Mask Prewarming**, plus experimental DLSS 5 Neural Rendering runtime support with symlink/junction safety guards and recursive `shader-replace/nvidia-od/` cleanup during updates.

## Install or upgrade

> **Bring your own legally obtained game files.** This release contains no game data, saves, shader cache, or proprietary runtime downloads.

1. Download **`neat-win64.zip`** below and extract the entire archive into a writable folder **outside** your game installation. Keep `neat.exe`, `neat-launcher.exe`, `shader-replace\`, and `shader-replace\raw\` together in the same folder.
2. Run **`neat-launcher.exe`**. Existing launcher profiles from NEAT `v0.1.6` or recent VODKA (`v0.7.2+`) / Whiskey builds are migrated automatically. Shader caches from those builds are **not** reused: this release changes the shader translator.
3. Click **Install Missing** on **Home** if you need Direct3D 12 Agility, SDL3, DLSS, DLSS Ray Reconstruction, or XeSS 3.0.2.
4. Click **Prepare Shaders** before your first launch (also after upgrading), then **Play**. After your first session, use **Compile Pipelines** while the game is closed to pre-compile recorded pipelines offline.

## Downloads & verification

- **[neat-win64.zip](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.2.0/neat-win64.zip)** — Portable Windows x64 package (`neat.exe`, `neat-launcher.exe`, replacement shaders including `raw/` and `nvidia-od/`, scripts, docs, and third-party notices)
- **[SHA256SUMS.txt](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.2.0/SHA256SUMS.txt)** — SHA-256 digest checked by the launcher updater
- **Complete corresponding source** — Attached automatically by GitHub (`Source code (zip)` / `Source code (tar.gz)`) for tag `v0.2.0` under **GPL-3.0-or-later**.

*Windows executables are not Authenticode signed; verify `neat-win64.zip` against `SHA256SUMS.txt` if desired.*
