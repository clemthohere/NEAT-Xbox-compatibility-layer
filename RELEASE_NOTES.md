# NEAT v0.1.6 · First public release

**NEAT v0.1.6** is the first public portable Windows x64 release of **NEAT** (`neat.exe` + `neat-launcher.exe`), built on [VODKA v0.7.6](https://github.com/skuza-oss/vodka/releases/tag/v0.7.6) and [Whiskey](https://github.com/nerofrizzy/Whiskey).

NEAT sends compact, hardware-traced rays **straight into NVIDIA DLSS Ray Reconstruction**—removing 12 redundant blur and dilate passes per frame—alongside VODKA v0.7.6's CPU/streaming/HDR overhaul, RTX memory optimizations, and a streamlined desktop launcher.

## Highlights

- **RTX ray tracing reimplementation, raw shadows & visual fixes:**
  - **Reimplemented ray tracing for NVIDIA RTX hardware:** Replaced non-opaque per-triangle shader callback walks across 18 RT shaders (V-buffer, gather, screen-probe) with two opaque hardware `RayQuery` traversals on RTX RT cores (`facing_walk.hlsli`, with exact fallback for two-sided surfaces and boundary ties), and reimplemented the RT geometric normal pool (`u254`) with packed 16-bit octahedral normals (`4 B/tri`, cutting the default pool **9× from `512 MiB` to `64 MiB`**, `-3,288` HLSL lines).
  - Compact, hand-written RTX Wave32 raw sun (`~23 KB`) and lamp (`~27 KB`) `RayQuery` traces replace the 260–350 KB console-translated traces and feed DLSS Ray Reconstruction directly (`-12` post-passes/frame) with live zero-restart fallback when toggling RR or switching to FSR/XeSS.
  - Real per-triangle vertex-UV alpha-tested leaf shadows on Near (`0xE5`) and Far (`0xA0`) shadow TLASes, Sobol16 16-spp skin penumbrae + skin/SSS-only bilateral sun pre-filter, 8-spp moving/glossy sun edges, and 4-spp lamp penumbrae.
  - Fixes RR/SR shadow flashing on cross-list G-buffer transitions, 8×8 reflection squares on indirect clamp dispatches, non-discard `UNDEFINED->UAV` barrier zeroing, DXC `#9221` wave-ballot miscompilations, and `NaN` firefly bounds.
  - Configurable Ultra GI reflection range (`Medium` / `Wide` / `Max` / custom).
- **Smoother driving & lower CPU stalls:**
  - Full [VODKA v0.7.6](https://github.com/skuza-oss/vodka/releases/tag/v0.7.6) PIX-driven CPU prep overhaul, driving texture streaming fix (`#1896`), subrender fixes (`#2784`), startup NVIDIA DXCache warm-mapping, and SMT/hybrid audio placement (`#416`).
  - Topology-aware dual-CCD core split (`LARP_CORES=split`), ordered async submit-ahead (`larp-submit-ahead`), and direct ReBAR VRAM upload heap enabled by default.
- **Live HDR calibration & upgraded launcher:**
  - 4-tab **F10** in-game menu (`Picture`, `HDR & FX`, `Untested`, `Controls`) with live HDR peak brightness, black level, brightness, and HUD paper white, plus **F9** FPS/limiter readout and **F11** Auto Perf Alerts.
  - 1-click Series X **Medium / High / Ultra** presets, 81-setting **Quality** tab with real `Console default (<value>)` readouts, separate offline **Prepare Shaders** & RAM-scaled **Compile Pipelines**, **12 GiB** default cache cap & auto-pruning, **Close Launcher on Play**, exact DXGI device-removal HRESULT diagnostics, and verified GitHub HTTPS `SHA256SUMS.txt` updates.

## Install or upgrade

> **Bring your own legally obtained game files.** This release contains no game data, saves, shader cache, or proprietary runtimes.

1. Download **`neat-win64.zip`** below and extract the entire archive into a writable folder **outside** your game installation. Keep `neat.exe`, `neat-launcher.exe`, `shader-replace\`, and `shader-replace\raw\` together in the same folder.
2. Run **`neat-launcher.exe`**. Existing `%APPDATA%\app.whiskey.launcher` profiles are migrated automatically (keeping the original folder intact as a backup), and existing shader caches from recent VODKA (`v0.7.2+`) or Whiskey builds are reused with **no full shader rebuild**.
3. Click **Install Missing** on **Home** to install Direct3D 12 Agility, SDL3, DLSS, DLSS Ray Reconstruction, and XeSS 3.0.2.
4. Click **Prepare Shaders** before your first launch, then **Play**. After your first session, use **Compile Pipelines** while the game is closed to pre-compile recorded pipelines offline.

## Downloads & verification

- **[neat-win64.zip](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.1.6/neat-win64.zip)** — Portable Windows x64 package (`neat.exe`, `neat-launcher.exe`, replacement shaders including `raw/` and `nvidia-od/`, scripts, docs, and third-party notices)
- **[SHA256SUMS.txt](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/download/v0.1.6/SHA256SUMS.txt)** — SHA-256 digest checked by the launcher updater
- **Complete corresponding source** — Attached automatically by GitHub (`Source code (zip)` / `Source code (tar.gz)`) for tag `v0.1.6` under **GPL-3.0-or-later**.

*Windows executables are not Authenticode signed; verify `neat-win64.zip` against `SHA256SUMS.txt` if desired.*
