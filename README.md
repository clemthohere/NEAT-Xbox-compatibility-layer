<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/neat-banner-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/neat-banner-light.svg">
  <img alt="NEAT — Raw, unfiltered rays straight into DLSS Ray Reconstruction" src="docs/neat-banner-dark.svg" width="100%">
</picture>

<p align="center">
  <strong>Windows x64 · NVIDIA RTX · Direct3D 12 · GPL-3.0-or-later</strong><br>
  Cleaner ray tracing, smoother driving, and a no-nonsense launcher for Xbox Series compatibility — built on <a href="https://github.com/skuza-oss/vodka/releases/tag/v0.7.6">VODKA v0.7.6</a> and <a href="https://github.com/nerofrizzy/Whiskey">Whiskey</a>.
</p>

> **Bring your own legally obtained game files.** This independent project includes no game installation, saves, shader cache, or proprietary runtime downloads. It has no affiliation with the publisher or platform holder.

---

## What is NEAT? (The short version)

Console games are designed around heavy temporal history buffers and multi-pass blur filters to clean up noisy ray tracing. When you turn on **NVIDIA DLSS Ray Reconstruction** on PC, that old blur stack gets in the way: the neural denoiser ends up denoising an already-blurred image, costing extra GPU time and making residual filter noise look like detail.

**NEAT** takes a simpler approach: send clean, hardware-traced rays **straight into DLSS Ray Reconstruction**—*neat*, uncut, with 12 redundant blur and dilate passes removed from every frame. On top of that, NEAT brings together the latest **VODKA v0.7.6** CPU/streaming/HDR improvements, our own shadow, GI, and RTX memory optimizations, and a desktop launcher built to respect your time, RAM, and disk space.

```text
Legacy console path:
  Heavy Trace (260–350 KB) ─▶ History ─▶ Dilate ─▶ Blur (×5–7) ─▶ DLSS RR (double-filtered)

NEAT native RR path (automatic while RR is active):
  Compact Raw Trace (~23–27 KB) + Real Leaf Alpha ─▶ DLSS RR directly  (−12 passes/frame)
```

### What you'll actually notice in-game

- **Cleaner shadows, foliage, and lighting:** Tree canopies cast real individual leaf shadows instead of solid triangles, character skin and moving shadows stay smooth without 8×8 checkerboard artifacts or dark motion ghosting, and Ultra GI reflections can reach further without losing detail. Turn Ray Reconstruction off (or switch to FSR/XeSS) and NEAT smoothly switches to its cleaned-up fallback shadows on the very next frame—no restart needed.
- **Smoother driving and fewer stutters:** Fast-driving texture streaming stalls, mid-game NVIDIA driver-cache freezes, and CPU submission bottlenecks are heavily cut down. On dual-CCD Ryzen CPUs, NEAT automatically puts the game on your fastest core complex (like 3D V-Cache) and moves background translation and shader work to the other complex.
- **Live HDR calibration & cleaner in-game menus:** Press **F10** to tune HDR peak brightness, black level, overall brightness, and HUD brightness live—without washing out the scene—inside a cleaner 4-tab menu (**Picture**, **HDR & FX**, **Untested**, **Controls**). Press **F9** for live FPS/limiter stats and **F11** to dismiss performance alerts.
- **A launcher that stays out of your way:** Pick a 1-click **Medium**, **High**, or **Ultra** Series X preset—or tweak all 81 engine settings while seeing their *actual* console default values instead of opaque `"Auto"` labels. Pre-compile shaders and pipelines offline with the game closed, let NEAT auto-prune old caches under a 12 GiB default cap, and close the launcher automatically on Play to free up RAM. If a GPU driver crash ever happens, NEAT tells you the real DXGI error code instead of guessing "out of VRAM."
- **Easy upgrade:** Launcher profiles from earlier NEAT, recent VODKA (`v0.7.2+`) or Whiskey builds carry over automatically. When a release changes the shader translator (as v0.2.0 does), run **Prepare Shaders** once after upgrading.

---

## Quick start

### What you need
- **OS:** Windows 10 or 11 64-bit (Windows 11 24H2+ with Resizable BAR recommended for direct VRAM heap uploads)
- **CPU:** Modern x64 processor with `x86-64-v3` (AVX2) support
- **GPU:** NVIDIA GeForce RTX GPU with up-to-date drivers (Direct3D 12, Shader Model 6.6, Wave32, DXR ray tracing)
- **Runtime:** Microsoft Edge WebView2 (already installed on most Windows 10/11 PCs, used by the launcher)

### Getting running in 6 steps
1. Download **`neat-win64.zip`** from [GitHub Releases](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases/latest) (or build a portable package yourself with `scripts\build-release.ps1` — see [Build from source](#build-from-source) below).
2. Extract `neat-win64.zip` into a writable folder **outside** your game installation. Keep `neat.exe`, `neat-launcher.exe`, `shader-replace\`, and `shader-replace\raw\` together in the same folder.
3. Launch `neat-launcher.exe`, point it to your game folder, and verify your data/cache folders in **Settings → Game & Paths**. *(Existing `%APPDATA%\app.whiskey.launcher` profiles are copied over automatically while keeping your old folder intact as a backup.)*
4. Click **Install Missing** on **Home** (or open **Runtimes**) to fetch **Direct3D 12 Agility**, **SDL3**, **DLSS**, **DLSS Ray Reconstruction**, and **Intel XeSS 3.0.2** (used for default 2× Frame Generation).
5. Click **Prepare Shaders** on **Home** before your first launch, then hit **Play**. After your first session—or after any update—use **Compile Pipelines** right below **Play** while the game is closed to pre-compile recorded pipelines quickly using your free RAM.
6. **In-game hotkeys:**
   - **F9** — Toggle performance overlay & live CPU/GPU Limiter readout
   - **F10** — Open the 4-tab in-game menu (`Picture`, `HDR & FX`, `Untested`, `Controls`)
   - **F11** — Dismiss active Auto Perf Alerts

---

## Under the hood: detailed technical presentation

For enthusiasts, benchmarkers, and contributors—here is everything NEAT changes on top of upstream **VODKA v0.7.6** and **Whiskey**, what has been measured, and how to tune every switch.

### At a glance: NEAT vs. upstream Whiskey / VODKA v0.7.6

| Subsystem | Upstream Whiskey / VODKA v0.7.6 | NEAT |
| --- | --- | --- |
| **DLSS Ray Reconstruction shadows** | 260–350 KB translated traces + temporal history + spatial blur/dilate | **~23–27 KB raw traces straight into RR (`−12 passes/frame`)**, **Cranley-Patterson Sobol16 single-slice STBN & 16-spp skin penumbrae**, **8-spp moving/glossy edges**, **4-spp lamp penumbrae**, live zero-restart fallback |
| **Near foliage & moving shadows** | Solid class-3 leaf triangles (`0xE5`), 8×8 disagree cliffs, dappled foliage cubes, lamp dark-tile ramp ghosting | **Real vertex-UV alpha-tested leaf shadows** on Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`), unified per-frame STBN shift, silhouette-halo & moving-caster fixes, dark-tile ramp ghosting removed |
| **GI, reflections & shader compiler** | Uninitialized UAV-only HDR ScreenProbes, bent-normal SH/A-Res bugs, Ultra→High water aliasing, partial `CS_RayPrePass` guards | **All 6 `CS_RayPrePass` variants guarded (WaveWide + idle-LDS)**, UAV-only HDR zero-clear + 4K alias isolation + FinalGather `log2` NaN guard, bent-normal SH `coneCos` & A-Res reservoir fixes, live Ultra→High water fix, cross-block wave-rewrite & `legacy_mul` finiteness fixes |
| **RT geometric normal pool (`u254`)** | 36 B/tri raw vertices (**512 MiB** default pool, 9-dword hit math) | **4 B/tri oct16x2 unit normals (64 MiB — 9× smaller**, 1-dword unpack, **−3,288 HLSL lines**) |
| **RT front/back sorting (18 shaders)** | Non-opaque per-triangle shader callback walks | **Two opaque RTX hardware queries** + exact fallback (`facing_walk.hlsli`) |
| **Ultra GI reflection roughness** | Fixed to Medium cutoff (`0.75–1.0`) | **Configurable `Medium` / `Wide (0.90–1.0)` / `Max (0.95–1.0)` / custom** |
| **CPU core split, prep & streaming** | `LARP_CORES=fast`/`primary`, VODKA v0.7.6 PIX prep + `#1896` streaming + `#2784` subrender | **Full VODKA v0.7.6 PIX CPU prep & `#1896`/`#2784` fixes** + **topology-aware CCD split (`LARP_CORES=split`, `−49%` hitches/min, `−56%` hitch time)** + **narrow per-resource tile fences inside coalesced `CopyBatch`** + **`LARP_QUAD_PREWARM`** (default `masked`) & opt-in **`LARP_TEXTURE_POLICY`** (overrun-safe) |
| **GPU submission & graphics heap** | Copy queue by default (`LARP_HEAP_DIRECT=1` opt-in), inline submit | **Ordered async `larp-submit-ahead`** (+2% to +5.5% draw-adj. fps) + **direct ReBAR VRAM upload on by default** (`−22%` to `−38%` submit CPU) |
| **Launcher, HDR, diagnostics & prep** | Single prep flow, opaque defaults, unbounded cache, `0xC0000409` misdiagnosed as VRAM | **Separate Prepare Shaders & RAM-scaled Compile Pipelines** (512 MiB/worker, up to 24 workers) + **12 GiB default cap & auto-pruning**, **Medium/High/Ultra Series X presets**, **81-setting Quality tab with real Console defaults**, **4-tab F10 overlay + live HDR calibration + F11 Perf Alerts**, **DXGI device-removal HRESULT preservation**, **verified SHA256SUMS + optional RSA updater**, **Close on Play** |

---

### Deep dive: the four engineering pillars

#### 1. Native DLSS Ray Reconstruction, Raw Shadows & GI Correctness
- **12 redundant post-passes skipped per frame:** Eliminates 5 sun and 7 unpacked lamp blur/dilate dispatches outright in `crates/larp-gpu/src/raw_shadows.rs` while RR is upscaling.
- **Compact hand-written raw traces with Sobol16 skin penumbrae:** ~23 KB raw sun (`raw/sun_trace.hlsli`, `raw/sun_surface.hlsli`) and ~27 KB raw lamp (`raw/lamp_trace.hlsli`) compiled DXILs replace the 260–350 KB translated traces—hoisting wave-uniform bindings/constants into SGPRs, running **Cranley-Patterson Sobol16 single-slice STBN with 16-spp skin penumbrae**, **8-spp moving/glossy sun edges**, **4-spp lamp penumbrae**, unified per-frame STBN shift (preventing 8-frame freeze and eighth-rate character cubes), moving-foliage/far-caster detection to eliminate 8×8 disagree cliffs and silhouette halos, dark-tile ramp ghosting removal, and non-short-circuiting `WaveActiveAnyTrue` predicates to avoid DXC HLSL 2021 `-O3` wave-vote miscompilation ([`microsoft/DirectXShaderCompiler#9221`](https://github.com/microsoft/DirectXShaderCompiler/issues/9221)).
- **Real alpha-tested leaf sun shadows:** Raw sun traces run per-triangle vertex-UV alpha testing on non-opaque near shadow foliage in the game's Near Shadow TLAS (mask `0xE5`) alongside the Far TLAS (mask `0xA0`), turning solid leaf triangles into real leaf shadows (`LARP_SUN_LEAF_SHADOWS=0` reverts to legacy solid class-3 triangles).
- **GI, reflections & `larp-shader` correctness:** Covers all six `CS_RayPrePass` variants with WaveWide and idle-LDS guards (`039aec7`), fixes bent-normal SH `coneCos` and A-Res probe reservoirs (`5e63ece`), zero-clears UAV-only HDR ScreenProbes/Reflections with 4K cross-format HDR alias isolation and FinalGather `log2` NaN guards (`c2e2353`), fixes live Ultra→High water tile-list aliasing and ScreenProbes min-latch (`749e0e3`), and hardens cross-block wave rewrites and `legacy_mul` finiteness (`16d6565`).
- **Zero-restart runtime switching:** Transitions cleanly on the next frame when toggling `ray_reconstruction` or during DLSS SR fallbacks (up to 2 frames for FSR/XeSS). Falls back safely to standard shadows if `shader-replace/raw` is absent.

#### 2. RTX Hardware RT, VRAM & Texture Streaming Engineering
- **9× smaller RT geometric normal pool (`u254`):** Precomputes signed 16-bit octahedral unit normals (`4 B/tri` instead of `36 B/tri` raw vertices, `< 0.003°` max error) in `crates/larp-gpu/src/rt.rs` and all 6 `RaytraceVBuffer_*` shaders—cutting the default pool **512 MiB → 64 MiB** (~16M tris, net **−3,288 HLSL lines**, GPU-verified, visually identical).
- **18 two-query opaque `facing_walk` shaders:** Replaces non-opaque per-triangle shader callbacks across V-buffer, gather, and screen-probe programs with two opaque RTX hardware queries (nearest back face, then nearest front face before it) and exact fallback for two-sided surfaces or boundary ties.
- **Configurable Ultra GI reflection range (`LARP_GI_ULTRA_RANGE`):** Extends Ultra GI's reflection fade cutoff beyond Medium's `0.75–1.0` to **Wide (`0.90–1.0`)**, **Max (`0.95–1.0`)**, or a validated custom `<min>,<max>` range directly from the launcher.
- **VRAM headroom & opt-in texture policy (`LARP_TEXTURE_POLICY`):** Includes VODKA v0.7.6's idle DLSS SR release under Ray Reconstruction on `<= 10 GiB` GPUs, `peak_card_mb` budget telemetry, and opt-in `LARP_TEXTURE_POLICY=vram|full` (runtime-only, zero cache rebuild) to scale the kept-mip cache up to `3/16` of VRAM (max 4 GiB, leaving explicit driver/RT/swapchain headroom and evicting cleanly during any active VRAM overrun).
- **Cleaned non-RR shadows:** Fixes the 6-bit lamp denoiser overflow (bright 8×8 squares on moving geometry at medium/high `rt_local_shadows`), adds 4-spp moving-edge anti-grain, and upgrades sun blur to full-pixel plane-aware filtering.

#### 3. Multithreaded CPU, PIX Frame-Pacing & Direct PCIe Delivery
- **VODKA v0.7.6 PIX-driven CPU prep & frame-pacing overhaul (zero shader cache rebuild):** Non-blocking bounded async logger (`LARP_SYNC_LOG=1` to revert) + lock-free SEH crash draining, 256 KiB cached-RAM heap upload staging, pooled D3D12 query chunks, batched GPU detiling (`VODKA_BATCH_DETILE=0` kill-switch), coalesced copy-queue batches preserving NEAT's narrow per-resource tile dependency fences (`tile_fence_for`), expanded `HELD_LATELY`/`USED_LATELY` tracking caches, deferred command-list close (`LARP_DEFER_CLOSE=0` for eager close), promoted-stage placeholder cache poisoning fixes + 64-set 2-way MRU `PromotedStageCache`, and startup NVIDIA DXCache warm-mapping + bounded in-world non-cull PSO waits.
- **Driving texture streaming (`#1896`), subrender (`#2784`), audio (`#416`) & ultrawide (`#2830`):** Dekker-epoch priority inheritance in `pipeline::make`, writer/translator queue fairness + urgent DirectStorage reader boost + error `1450` retry + `inflate_cache` pressure reclaim, `Past46` split-lighting sync & Phase 11 RT-active flag cleanup with 3-way producer ordering, SMT/hybrid fast-core audio placement (`LARP_AUDIO_CORES`, opt-in `LARP_AUDIO_MMCSS`), high-ASLR ultrawide stub search below image, and **`LARP_QUAD_PREWARM`** (non-blocking background quad-mask variant prewarming ahead of the first screen-door LOD fade; `masked` by default since v0.2.0).
- **Topology-aware core split (`LARP_CORES=split`):** Keeps the game on the CPU's best core complex (largest L3 / 3D V-Cache) and moves NEAT's frame threads, in-world pipeline compiles, storage decompression, and D3D12 `"D3D Background Thread"` workers onto the remaining same-type cores (**−49% hitches/min**, **−56% hitch time/min** vs Whiskey 0.1.1).
- **Async submit-ahead + Direct GPU-upload heap (`larp-submit-ahead`, `LARP_HEAP_DIRECT`):** Hands off command lists and deferred-list translation waits off the game's submitting thread in strict order (**+2% to +5.5%** draw-adjusted fps) and writes the graphics heap straight into VRAM via ReBAR (**−22% to −38%** submit CPU).
- **Offline shader/pipeline prep & bounded cache storage (`prepare-shaders`, `prepare-pipelines`):** Pre-compiles cached pipelines offline at **512 MiB/worker with a 2 GiB RAM reserve** (up to 24 workers), automatically prunes obsolete shader formats (`VSH5`), stale translator generations, legacy `warm-manifest-v1` files, and orphaned pipeline blobs, enforces **`LARP_CACHE_MAX_GB`** (**12 GiB** default, `0` = unlimited) alongside a 4 GiB free-disk floor with fail-fast errors, and supports opt-in **`LARP_D3D_IMPLICIT_CACHE=0`** (`ID3D12Device9::ShaderCacheControl`) to stop duplicating NEAT pipeline blobs into `%LOCALAPPDATA%\D3DSCache`.

#### 4. Launcher, HDR Calibration, Overlays & Verified Updates
- **Live HDR calibration & 4-tab F10 overlay (`#1287`, `#1538`):** Adds **HDR peak brightness** (`400–4000 nits`), **black level** (`0–100`), **brightness** (`0–100`), and live **HUD paper white** (`80–500 nits`, isolated from DLSS 5 scene exposure) across `settings.ini`, the launcher, and the 4-tab F10 overlay (**Picture**, **HDR & FX**, **Untested**, **Controls**), plus a one-frame startup HDR black-level refresh (`LARP_HDR_REFRESH=0` to disable) and **Auto Perf Alerts (`F11` dismiss) + live Limiter advisor** in F9/F10 with 180 s VRAM alert cooldowns.
- **Exact DXGI crash diagnostics & verified updater:** Logs exact `dxgi_removal_reason=0x…` HRESULTs (`0x887A0001`, `0x887A0005`–`0x887A0007`, `0x887A0020`) in `host.rs` and surfaces them verbatim in the launcher (never misdiagnosing `0xC0000409` fail-fast aborts as VRAM/pagefile exhaustion); updater verifies GitHub HTTPS `SHA256SUMS.txt` with optional RSA publisher signature verification (`3f67dac`).
- **Separate offline shader & pipeline preparation with Cache Storage controls:** Dedicated **Prepare Shaders** and **Compile Pipelines** actions directly under **Play** on Home with live worker/throttle telemetry, **Settings → Game & Paths → Cache Storage** live breakdown (`Shaders`, `Pipeline Blobs`, `DirectStorage`, `Drive Free`, `D3DSCache`, `DXCache`) + scoped Clear actions, and **Close Launcher on Play** enabled by default to free WebView2 RAM.
- **Top-level `Quality` tab, Series X presets & real console defaults:** 1-click **Medium**, **High**, and **Ultra** Series X presets, all 81 engine settings with real `Console default (<value>)` readouts (`settings.xml` + auto-captured `console-defaults.ini`), Series S default **Quality** (`2/3` scale) upscaler, opt-in **Rain Fix** (`LARP_RAIN_FIX`), optional **Reflex 2 Frame Warp** (`1.0°–4.0°`, lazy NGX init + pad-span smoothing) with manual 1-click `nvngx_latewarp.dll` download, `Ctrl+K` search, clean PC Setup without overlay nags, atomic antivirus-safe saves, and VI-Ultrawide.

---

### Measured results & current status

All NEAT A/B figures below were measured on one test PC: **Ryzen 9 8940HX (2 × 8 cores), RTX 5080 Laptop 16 GB, 16 GB RAM, Series X preset, 4K output, DLSS Frame Generation 2×**.

> **Measurement status:** The CPU/PCIe A/B tables below were captured prior to the VODKA v0.7.3–v0.7.6 merges. Upstream VODKA v0.7.6's PIX prep & frame-pacing overhaul independently measured `−10.8%` median `prep_ms`, `−49%` max `prep_ms`, `−44%` hitches `>= 50 ms`, `−100%` hitches `>= 100 ms`, `−12.7%` fast-drive p99, and `−95 MB` peak VRAM on an RTX 3070 / 6C-12T route. Fresh full-scene in-game A/B timings on NEAT's RTX 5080 Laptop test PC are still pending for the combined VODKA v0.7.6 stack, Sobol16 16-spp raw shadows, the 4 B/tri packed RT normal pool (`u254`), and Ultra GI `wide` / `max` reflection ranges. An earlier raw-sun prototype (before moving-edge multi-spp and post-pass skipping) measured **0.26 ms** vs **0.58–0.63 ms** on the same RTX 5080 Laptop.

| Benchmark | Baseline | NEAT (`multithread`) | Delta |
| --- | --- | --- | --- |
| High-speed drive: hitches (> 65 ms) / min *(vs Whiskey 0.1.1, pre-submit-ahead)* | 20.1 / min | 10.2 / min | **−49%** |
| High-speed drive: hitch time lost (> 33 ms) / min *(vs Whiskey 0.1.1)* | 1.16 s / min | 0.51 s / min | **−56%** |
| High-speed drive: 95th / 99th frame time *(5 s window median)* | 50.5 / 62.5 ms | 48.8 / 59.4 ms | **−3% / −5%** |
| Static scene: `larp-submit-ahead` deferred-list wait (`50a7f84`) | 32.7 fps (30.6 ms) | 34.5 fps (28.9 ms) | **+5.5%** *(+2% to +5.5% draw-adj.)* |
| Direct GPU-upload heap (`LARP_HEAP_DIRECT`, quiet / busy street) | 13.3 / 17.3 ms submit | 10.3 / 10.8 ms submit | **−22% / −38%** submit CPU |
| RT geometric normal pool (`u254`, `9e5ee1a`) | 512 MiB (`36 B/tri`) | 64 MiB (`4 B/tri`) | **9× smaller** *(GPU-verified)* |
| Offline pipeline verification (`prepare-pipelines`, 99,920 pipelines) | Recompile on boot | 99,920 / 99,920 matched | **0.9 min** initial / **6 s** warm |

#### Where the gap stops
- **60 fps engine ceiling & GPU/main-thread limits:** The game caps itself at 60 fps (so 120 displayed fps requires a steady 60 real fps with 2× frame generation). On the test PC, the GPU was 86–92% busy and the game's main thread saturated one core; neither can be shortened without altering rendering or game code.
- **First-session driver cache mapping:** Startup NVIDIA DXCache warm-mapping (`a40d8cf8`, ported from VODKA v0.7.6) pre-maps the driver shader cache at startup and bounds in-world non-cull PSO waits, eliminating the old 4–12 s mid-gameplay lazy DXCache map freeze while keeping startup and culling waits unbounded.

---

### Reference & advanced configuration

<details>
<summary><strong>Environment variables (<code>LARP_*</code>)</strong></summary>

| Variable | Values | Default |
| --- | --- | --- |
| `LARP_RAW_SHADOWS` | `0` / `off` disables raw RR shadows; `sun` sends raw sun only | Both sun & lamps raw while RR upscales |
| `LARP_SUN_LEAF_SHADOWS` | `0` / `off` reverts near shadow foliage to legacy solid class-3 triangles instead of vertex-UV alpha testing on Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`) | On (when raw sun shadows are active) |
| `LARP_GI_ULTRA_RANGE` | `medium` (`0.75–1.0`), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or `<min>,<max>` (span ≥ `0.05`); also in launcher **Settings → Graphics** | `medium` (`0.75–1.0`, applies when `global_illumination_quality = ultra`) |
| `LARP_CORES` | `split`, `fast`, `primary` (one logical thread per physical fast core), `title`, `free` | `split` |
| `LARP_AUDIO_CORES` | `fast`, `primary`, `all` — core affinity for APU/DSP/XMA audio pools (`#416`) | `fast` |
| `LARP_AUDIO_MMCSS` | `1` opts in to MMCSS `"Pro Audio"` registration for audio threads | Off (avoids hybrid/6C priority inversion) |
| `LARP_QUAD_PREWARM` | `masked` queues quad-mask PSO variants in the background on full-mask draws; `mesh` also prewarms on mesh-shader draws; `0` / `off` disables (never stalls when `LARP_PIPELINE_WORKERS=0`). The launcher sets it from **Advanced → Quad Mask Prewarming** | `masked` |
| `LARP_TEXTURE_POLICY` | `off` (fixed 128–512 MiB cap), `vram` (budget-aware up to `3/16` VRAM / 4 GiB with explicit headroom & overrun eviction), `full` (`vram` + adaptive title mip upgrade allowance) | `off` |
| `LARP_THIN_STREAM_YIELD` | `1` opts in to topology-gated streaming-pressure shedding in deferred list translators | Off |
| `LARP_SYNC_LOG` | `1` reverts the non-blocking bounded async logger to synchronous logging | Off (async logger on) |
| `LARP_DEFER_CLOSE` | `0` closes command lists eagerly instead of deferring `Close()` off the submit path | On |
| `VODKA_BATCH_DETILE` | `0` disables batched GPU detile dispatches | On |
| `LARP_HDR_REFRESH` | `0` disables the one-frame startup HDR black-level refresh | On |
| `LARP_PIPELINE_WORKERS` | Number of pipeline compile workers | Scaled by installed & free RAM (offline `prepare-pipelines` uses 512 MiB/worker with 2 GiB reserve, up to 24 workers) |
| `LARP_CACHE_MAX_GB` | Maximum combined GiB for translated shaders + compiled pipeline blobs (`0` = unlimited; also in launcher **Settings → Advanced**) | `12` (with 4 GiB drive-free floor) |
| `LARP_D3D_IMPLICIT_CACHE` | `0` / `off` disables Windows' implicit D3D12 OS shader cache (`%LOCALAPPDATA%\D3DSCache`) via `ID3D12Device9::ShaderCacheControl` (also in launcher **Settings → Advanced**) | On (Windows default) |
| `LARP_IN_WORLD_PIPELINE_WORKERS` | Concurrent compiles while in-world | All steady workers when split |
| `LARP_SUBMIT_AHEAD` | `0` prepares submissions inline on the game's thread | On |
| `LARP_SUBMIT_AHEAD_WAIT` | `title` waits for deferred-list translation on the game's thread | On `larp-submit-ahead` |
| `LARP_SUBMIT_AHEAD_PASS` | A submission that could only wait lets the other queues' submissions go first; `0` keeps strict order | On |
| `LARP_REFLEX_PACE` | With Reflex on: `title` times the wait before each game tick from the game's own threads, `driver` uses NVIDIA's sleep | `title` (NVIDIA's sleep with DLSS or FSR frame generation) |
| `LARP_REFLEX_LEAD` | `0` times that wait from the game's threads alone, without waiting longer while the graphics card has work queued | On |
| `LARP_DEFER_LISTS` | `1` lets the game's recording threads only write commands down, and NEAT's threads translate them; `0` translates on the game's threads; `auto` tries both while playing | On where `LARP_CORES=split` gives NEAT cores of its own, else off |
| `LARP_UNLOCK_COPY_BEHIND` | Where NEAT's threads have cores of their own, they copy the big buffers the game has just written; `0` copies them on the game's threads | On |
| `LARP_HEAP_PAGES_BEHIND` | Where NEAT's threads have cores of their own, they copy the per-frame constants pages the game has finished; `0` copies them on the game's render thread | On |
| `LARP_DEFER_RT` | With deferred lists, NEAT's threads also record the ray tracing builds and copies; `0` records them on the game's threads | On |
| `LARP_THIN_THREADS` | Threads that translate those commands | NEAT's own processors less two, else by CPU size (2 to 8) |
| `LARP_HEAP_DIRECT` | `0` forces copy-queue graphics heap uploads | On where GPU upload heaps are supported |
| `LARP_DISTRICT_LOGOS` | `1` shows district entry banners on every district change (also in launcher **Settings → Game & Paths**) | Off (CLI) / On (launcher default) |
| `LARP_RAIN_FIX` | `1` remaps stuck wet-weather presets to working rain in free roam (also live in F10 & launcher) | Off |
| `LARP_FRAME_WARP_MAX_DEG` | `1.0`–`4.0` max Reflex 2 Frame Warp rotation reach per frame (also live in F10 & launcher) | `1.9` |
| `LARP_TEXEVENT_THREADS` | `1`–`8` FIFO address-sharded texture reader workers (replaces older `LARP_TEXTURE_AHEAD`) | Scaled by CPU cores |
| `LARP_PROMOTED_STAGE_CACHE` | `0` disables promoted-stage binding cache in `draw.rs` | On |
| `LARP_SUBRENDER_LPT` | `0` disables Dynamic LPT render-phase scheduler (`LARP_LIGHTING_SPLIT_4WAY`, `LARP_P11_SPLIT` tune phase splits) | On |
| `LARP_DISABLE_ECOQOS` | `0` leaves execution-speed throttling to Windows while preserving the 1 ms mixer timer opt-out | On |
| `LARP_CARD_TIMES` | `1` logs GPU idle breakdown (waiting on title vs layer) and per-class copy-queue timings | Off |

To compare against upstream behavior on the same binary, set `LARP_CORES=fast`, `LARP_SUBMIT_AHEAD=0`, `LARP_HEAP_DIRECT=0`, and `LARP_RAW_SHADOWS=0`.

</details>

<details>
<summary><strong>CPU topology benefit matrix (<code>LARP_CORES=split</code>)</strong></summary>

`LARP_CORES=split` reads your CPU topology automatically: the game keeps the best core complex, and NEAT takes the remaining cores of the same type whenever at least 8 logical processors remain. Frame threads never move to slower E-cores because the game waits on list translators. Async submit-ahead helps any CPU-bound PC regardless of topology.

| CPU layout | Examples | Game | Layer | Effect |
| --- | --- | --- | --- | --- |
| Two 8-core complexes | Ryzen 9 7950X, 9950X, 7945HX, 8940HX | One complex | The other | **Largest** (upstream left the second complex nearly idle) |
| Two 8-core complexes, one 3D V-Cache | Ryzen 9 7950X3D, 9950X3D | V-Cache complex | The other | Large |
| 6 + 6 cores, one 3D V-Cache | Ryzen 9 7900X3D, 9900X3D | V-Cache complex | The other | Large (upstream placed both on the same 12 processors) |
| Four complexes (up to 64 threads) | Threadripper 7970X | One complex | The other three | Large |
| 6 + 6 symmetric cores | Ryzen 9 7900X, 9900X, 5900X | Unbound | Unbound | Compile workers & submit ahead |
| Single complex | Ryzen 7 7800X3D, 9700X, 5800X3D | Unbound | Unbound | Compile workers & submit ahead |
| Intel hybrid | Core i9-12900K, 13900K, 14700K | P-cores | P-cores (compiles/streaming on E-cores) | Compile workers & submit ahead |

On symmetric 6 + 6 CPUs, no single complex holds the 14 processors the console allocates to the game, so neither upstream nor NEAT binds cores there.

</details>

<details>
<summary><strong>Architecture & commit breakdown (VODKA v0.7.6 + NEAT)</strong></summary>

#### Engine foundation (VODKA v0.7.3 → v0.7.6)
The `multithread` branch started from unmodified Whiskey 0.1.1, merged Whiskey 0.1.2, integrated [VODKA v0.7.3](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3) and [VODKA v0.7.4](https://github.com/skuza-oss/vodka/releases/tag/v0.7.4) (+ v0.7.5 Frame Warp runtime), and ported [VODKA v0.7.6](https://github.com/skuza-oss/vodka/releases/tag/v0.7.6) (`5023351`–`a34b5e1`) with **zero shader cache rebuild**:
- **PIX-driven CPU prep & frame-pacing overhaul (v0.7.6, `6671d4f`):** Bounded async non-blocking logger (`crates/larp-core/src/logging.rs`) + lock-free file-first SEH crash draining (`crates/larp-loader/src/crash.rs`), 256 KiB cached-RAM heap staging (`heapfeed.rs`), pooled D3D12 query chunks (`query.rs`), batched GPU detiling (`detile_gpu.rs`), coalesced `CopyBatch` preserving NEAT's per-resource narrow tile fences (`tile_fence_for` in `host.rs`), expanded `HELD_LATELY` (2-way 128-slot) / `USED_LATELY` (32-slot) caches, diagnostic-gated `sendprep`, deferred list `Close()`, and 64-set 2-way MRU `PromotedStageCache` with inline `SmallVec` bundle keys.
- **Driving texture streaming (`#1896`), subrender (`#2784`), DXCache & descriptor hardening (v0.7.6, `5023351`, `487ca1f`, `2a5aed3`):** Dekker-epoch priority inheritance in `pipeline::make`, writer/translator queue fairness + urgent DirectStorage reader boost + error `1450` retry + `inflate_cache` reclaim + opt-in `LARP_THIN_STREAM_YIELD`, promoted-stage placeholder cache poisoning fix & descriptor accounting hardening (`#2453`, `#2454`, `#2414`), `Past46` split-lighting sync & Phase 11 RT-active flag cleanup with 3-way producer ordering (`#2784`), high-ASLR ultrawide stub search below image (`#2830`), startup NVIDIA DXCache warm-mapping & bounded non-cull in-world PSO waits, SMT/hybrid audio placement (`#416`, preserving `LARP_CORES=split`), lazy NGX Frame Warp init & pad-span smoothing (`#2629`/`#2633`), all-vendor sun-tile guard (`#2571`), and deterministic rain/barrier regression tests.
- **HDR calibration, 4-tab F10 overlay, Auto Perf Alerts & VRAM guards (v0.7.6, `ea37529`, `5e7e601`):** Live HDR peak brightness (`400–4000 nits`), black level (`0–100`), brightness (`0–100`), and HUD paper white (`80–500 nits`, separate `scene_paper_white()` for DLSS 5) + startup HDR refresh (`#1287`/`#1538`), 4-tab F10 menu (`Picture`, `HDR & FX`, `Untested`, `Controls`), Auto Perf Alerts (`F11` dismiss) & Limiter advisor with 180 s VRAM alert cooldowns, idle DLSS SR release under RR on `<= 10 GiB` GPUs, and Series S default `Quality` (`2/3` scale) upscaler.
- **v0.7.4 / v0.7.5 base:** Lock-free `List::state` + direct `thin::translate()`, Dynamic LPT subrender scheduler, 16-shard DirectStorage + FIFO N-shard `texevents`, AVX2 XMA FFT/overlap-add, scoped Enhanced Buffer Barriers for falling rain + opt-in `LARP_RAIN_FIX`, Reflex 2 Frame Warp predictor + DLSS FG pairing + 1-click `nvngx_latewarp.dll` runtime, `#1380` safe-drilling/weightlifting input fixes, workstation RTX DLSS 5, and all v0.7.3 direct bindings / alias pooling / `fast-bcpack` / `larp-shader` fixes (`c37bdc1`).

#### NEAT changes by commit
- **Native RR raw shadows, Sobol16 skin penumbrae & leaf alpha** (`3693847`, `2591f3f`, `56d9a1d`, `e65bf53`, `5dd5392`, `c1acf03`, `7467eb0`, `524c4a2`, `b844331`, `3f79a94`, `7da9001`, `603d376`, `08fe472`, `e26ce97`): 11 raw shadow shaders in `shaders/replace/raw` (5 sun, 6 lamp) compiled into `shader-replace/raw` under shared root signatures; `raw_shadows.rs` binds raw pipelines and skips 5 sun + 7 unpacked lamp post-passes per frame. Adds Cranley-Patterson Sobol16 single-slice STBN & 16-spp skin penumbrae (`e26ce97`), 8-spp moving/glossy sun edges & 4-spp lamp penumbrae (`3f79a94`), moving foliage/far-caster detection + unified per-frame STBN shift (`603d376`, `08fe472`), dappled foliage cube & silhouette halo fixes (`7da9001`), lamp dark-tile ramp ghosting removal (`b844331`), Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`) vertex-UV leaf alpha testing (`7467eb0`), and non-short-circuiting `WaveActiveAnyTrue` votes (`524c4a2`, ref [`microsoft/DirectXShaderCompiler#9221`](https://github.com/microsoft/DirectXShaderCompiler/issues/9221)).
- **GI, reflections, barriers & `larp-shader` correctness** (`5e63ece`, `16d6565`, `749e0e3`, `c2e2353`, `039aec7`, `c460325`–`326e4a7`, `c551434`, `7fb9fc1`, `001cc92`, `f4a371c`): Covers all six `CS_RayPrePass` variants with WaveWide and idle-LDS guards (`039aec7`), zero-clears UAV-only HDR ScreenProbes/Reflections with 4K cross-format HDR alias isolation and FinalGather `log2` NaN guards (`c2e2353`), fixes live Ultra→High water tile-list aliasing & ScreenProbes min-latch (`749e0e3`), fixes cross-block wave rewrites, `legacy_mul` finiteness, `NaN -> 9.22e18` firefly bounds, and Wave32 hair/tiling/volumetric/Ultra LDS caches (`16d6565`, `0a8b11c`, `326e4a7`), fixes bent-normal SH `coneCos` and A-Res probe reservoir math (`5e63ece`), fixes RR/SR shadow flashing from stale cross-list `layout_of_now` rejections (`c551434`), adds skin/SSS-only bilateral sun pre-filtering before pre-RR SSSS (`001cc92`), stops zeroing non-discard `UNDEFINED->UAV` transitions while syncing `around_copy` (`7fb9fc1`), and flushes queued barriers before indirect clamp dispatches to eliminate 8×8 reflection squares (`f4a371c`).
- **Hardened Tequila-inspired stability & pop-in ports** (`c84a04a`, `fc33ff6`, `3e06696`, `0d3855f`): Opt-in `LARP_QUAD_PREWARM` (race-free under `QUEUE` lock and guarded against sync draw-thread stalls when `LARP_PIPELINE_WORKERS=0`), exact DXGI device-removal HRESULT preservation (`0x887A0001`, `0x887A0005`–`0x887A0007`, `0x887A0020`) without false `0xC0000409` VRAM notices, opt-in `LARP_TEXTURE_POLICY` (`off` / `vram` / `full`, overrun-safe eviction + `manifest.rs` `RUNTIME_ONLY` + `peak_card_mb`), and explicit `d3d12ma` source tracking in `crates/larp-gpu/build.rs`.
- **Packed RT normal pool (`u254`)** (`9e5ee1a`; `crates/larp-gpu/src/rt.rs`, `shaders/replace/rt_normal.hlsli`, six `RaytraceVBuffer_*` shaders): 4 B/tri signed 16-bit octahedral normals (`0x80008000` for degenerate triangles, `< 0.003°` error) in a 64 MiB default pool (~16M tris), unpacked in 1 dword load across 18 shader sites (`−3,288` HLSL lines, GPU-verified by `decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu`).
- **RTX two-query `facing_walk` sorting** (`1805346`, `9a8858e`, `1d3b8cb`, `c0ec8d9`, `55eed13`; `shaders/replace/facing_walk.hlsli`): Replaces non-opaque walks across 18 RT shaders with two opaque hardware queries plus exact fallback for two-sided surfaces and boundary ties (zero-diff verified by dual-run build).
- **Configurable Ultra GI reflection range** (`3935eb7`; `apps/larp/src/gi_ultra.rs`, `apps/larp/src/run.rs`): Replaces hardcoded `[1.0, 1.0]` / Medium `0.75–1.0` roughness cutoffs with `medium` (`0.75–1.0`), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or custom `<min>,<max>`.
- **Non-RR lamp bright-square & moving-shadow fixes** (`362c3c9`, `315b3c2`, `c73b889`, `781f1a7`, `e5d26c4`): Averages instead of summing 9 filtered values in 6-bit linear visibility (`b1eb5db361c10621`, `c07823591d4c66c0`), traces 4 rays on motion history drops, and upgrades sun blur (`c256ba4a5ae07ebe`, `58eaf4a171102e0a`) to full-pixel plane-aware filtering.
- **CPU placement, submit-ahead & direct heap** (`79bd991`, `58690b9`, `62c1a15`, `ace01bc`, `d97f18a`, `d04f696`, `50a7f84`, `1dac2d0`, `adf6069`, `db80068`, `436199f`): Topology-driven core split, RAM-throttled compile workers (`<2 GiB → 2`, `<1 GiB → 1`), D3D12 background-thread affinity, ordered async submit-ahead with deferred-list translation wait, ReBAR direct upload heap, and 5 s / `LARP_CARD_TIMES=1` diagnostics.
- **Offline pipeline prep, bounded cache storage, console defaults snapshot & district logos** (`41228bb`, `e3681c3`, `a7aa346`, `21e530b`, `c3ea2ff`, `e6afd81`, `8631cac`, `5cb7634`, `6bfd70d`, `8c35598`): `neat.exe prepare-pipelines "<game-folder>"` pre-compiles cached pipelines offline with aggressive RAM-scaled workers (512 MiB/worker, 2 GiB reserve, up to 24 workers); both `prepare-shaders` and `prepare-pipelines` enforce `LARP_CACHE_MAX_GB` (12 GiB default) + fail-fast on low disk and automatically prune obsolete shader formats (`VSH5`), stale translator generations, legacy v1 manifests, and orphaned pipeline blobs (`KEEP_MANIFESTS = 3`); opt-in `LARP_D3D_IMPLICIT_CACHE=0` calls `ID3D12Device9::ShaderCacheControl` to prevent `D3DSCache` duplication; `larp-hle::settings` snapshots all observed console defaults to `7952987A/console-defaults.ini` on first apply; `LARP_DISTRICT_LOGOS=1` replays district banners on border crossings without touching discovery or saves.
- **Launcher, NEAT rebrand & verified updater** (`a78c9e1`, `e7be1f0`, `ac5c222`, `f314779`, `7e762fa`, `c847b03`, `bb57581`, `6599f21`, `9977a49`, `93ec906`, `9be4f39`, `6f02c3f`, `1e9d85a`, `c1986c2`, `6d18334`, `89cf71c`, `f76d474`, `a933546`, `320d460`, `3cd0d73`, `dfb9b82`, `3f67dac`, `2a7b9f4`): Top-level 81-setting **Quality** tab with **Medium / High / Ultra** Series X graphics presets, concrete values, and real `Console default (<value>)` readouts, **Close Launcher on Play**, prominent Home **Prepare Shaders** & RAM-scaled **Compile Pipelines** with live worker & memory-throttle telemetry, **Cache Storage** panel + Advanced cache cap / D3DSCache controls, welcome-screen pipeline compilation hint, GitHub HTTPS `SHA256SUMS.txt` + optional RSA signature updater verification, HDR & Perf Alerts controls, DXGI removal diagnostics, and 1-click verified runtime installs (with Reflex 2 Frame Warp kept strictly opt-in).

</details>

---

## Build from source

### Prerequisites
Use a short checkout path (e.g. `C:\src\whiskey-mt`). Install:
- **Rust** via `rustup` (pinned toolchain in `rust-toolchain.toml`, currently `1.98.1` for `x86_64-pc-windows-msvc`)
- **Visual Studio Build Tools** with the **C++ x64** workload
- **Windows SDK** with x64 `dxc.exe` (reference builds use Windows SDK `10.0.26100.0`; set `DXC` to choose a specific `dxc.exe`)
- **Git**, **Node.js**, **pnpm**, and **WebView2**

### Packaging a full portable build (recommended)
From a clean Git checkout on the `multithread` branch:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

This builds `neat.exe`, `neat-launcher.exe`, and all replacement shaders (including `shader-replace\raw`), verifies that both executables share the same build ID, and writes `dist\neat-win64.zip` and `dist\SHA256SUMS.txt`.

If starting from an extracted source archive rather than a Git clone, initialize a clean commit first:

```powershell
git init -b multithread
git add --all
git -c user.name=Builder -c user.email=builder@localhost commit -m "Import NEAT source"
```

Release digests can be signed for your own fork via `scripts\sign-release.ps1`.

<details>
<summary><strong>Manual drop-in over an existing install</strong></summary>

1. Back up the existing `neat.exe` (or legacy `whiskey.exe`) and `shader-replace\` folder, and disable **Automatic updates** in any upstream launcher so updates do not overwrite your files.
2. Copy the entire built `shader-replace\` folder (including `shader-replace\raw\`) alongside `neat.exe`. In particular, the six `RaytraceVBuffer_*` shaders (`08e50a381bf0a55d`, `0fa0a1fcb90a8d21`, `381ef16494cc782d`, `41d9434155880e8a`, `6d7fe7745ab9c6d8`, `8e5d070d8d4793ea`) share the 4 B/tri packed-normal `u254` layout and **must** stay matched with `neat.exe`, alongside the 12 remaining `facing_walk` shaders, the 7 lamp-shadow shaders, the 5 sun-shadow shaders, and `shader-replace\raw\`.
3. Optionally replace `whiskey-launcher.exe` with `neat-launcher.exe` (it migrates existing settings and preserves caches automatically).

</details>

---

## Known issues & updates

- Frame rate can dip during heavy firefights.
- The first transition into the open world can hitch while uncached pipelines compile (startup NVIDIA DXCache warm-mapping mitigates the old mid-gameplay driver-cache map freeze); keep free disk space for shader and pipeline caches.
- Compact raw sun/lamp shadow traces with post-pass skipping, the packed RT normal pool (`u254`), and Ultra GI `wide`/`max` reflection ranges still await fresh full-scene in-game A/B timing (especially night lamp scenes, dense crowds, fast driving, and live RR toggling).
- **Updates:** The launcher checks [`clemthohere/NEAT-Xbox-compatibility-layer`](https://github.com/clemthohere/NEAT-Xbox-compatibility-layer/releases) at startup (**Automatic updates** is configurable in **Settings → Game & Paths**). Signed releases verify both manifest signature and ZIP SHA-256. Windows executables are not Authenticode signed.
- **Reporting issues:** Include the scene, camera movement, GPU, driver version, settings/env vars, and whether the shader cache was warm. Strip local paths and personal information from logs.

---

## License and credits

NEAT and Whiskey are licensed under **GPL-3.0-or-later**. Third-party source retains its upstream notices. Publish each binary release alongside equivalent access to the complete corresponding source for that exact build at no additional charge, including its build scripts, shader sources, and launcher sources when applicable. See [LICENSE](LICENSE) and [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

- **Whiskey**, by [@frizzynero](https://x.com/frizzynero), provides the direct upstream project and launcher foundation. [Whiskey](https://github.com/nerofrizzy/Whiskey).
- **VODKA**, by Skuza and contributors, provides the `v0.7.6` engine foundation, incorporating the PIX-driven CPU prep & frame-pacing overhaul, driving texture streaming fix (`#1896`, `@Elijah-J`), subrender lighting/P11 split fixes (`#2784`, `@lixonik`), ultrawide high-ASLR `alloc_near` (`#2830`, `@60un`), live HDR calibration (`#1287`/`#1538`, `@somacoder`, `@hodenbaer`), all-vendor sun-tile guard (`#2571`, `@ripsnortntear`), Reflex 2 Frame Warp predictor work from [`tomk134/vodka-fw`](https://github.com/tomk134/vodka-fw) (GPL-3.0-or-later), Dynamic LPT & phase-split scheduling from `larp-more-better` / `cuddlyblanket/larp-frontier` (GPL-3.0-or-later), hardening improvements from [`readmet3xt-lab/Beer-by-Foxhound`](https://github.com/readmet3xt-lab/Beer-by-Foxhound) (GPL-3.0-or-later), Rain Fix (`@kGierek` / Enlil / KetcappDev), and safe-drill/weightlifting input handling (`@Strykus`). [VODKA](https://github.com/skuza-oss/vodka).
- **Tequila** (`recompdev/tequila`, GPL-3.0) inspired the `LARP_QUAD_PREWARM` background prewarm, `LARP_TEXTURE_POLICY` VRAM-aware kept-mip policy, and DXGI device-removal HRESULT preservation (each adapted and hardened for NEAT), and its v0.3.0 is the source of most v0.2.0 ports (see `CHANGELOG.md`). [Tequila](https://github.com/recompdev/tequila).
- **larp-more-better** (GPL-3.0-or-later) is where many of those v0.2.0 ports originate, including the F9 `StallFilter`, the `wcdemand` LRU, rounded sun-shadow point sampling, Wave32 whole-wave rules, submerged volume partitioning, residency priorities, and DirectStorage IO priority.
- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior; the resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally via VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`, as well as the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the source base for VODKA. [CNF-larp-GTA-6](https://github.com/roystonfernz21/CNF-larp-GTA-6).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided ported correctness, stability, performance, and screen-effect toggles (save recovery, indirect-record validation, BC7 dictionary decoding, GPU buffer sync/readback, `Wait32BitValueX` mask, Chapter 1 hang fix, upload deduplication, VRAM/RT/query optimizations, and PR #591 screen-effect wiring). [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **VI-Ultrawide**, by outcome, provides ultrawide and any-resolution support with a scaled HUD (v0.1.9, built in as `crates/larp-ultrawide`). [outcome/VI-Ultrawide](https://github.com/outcome/VI-Ultrawide).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification by the launcher and `scripts/get-runtimes.ps1`, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async depth-tested geometry / depth-only / shadow / quad-mask PSO compilation, slow PSO stall diagnostics, Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
- **Upstream `larpcity/larp`** contributors (GPL-3.0-or-later) provided dozens of ported CPU/GPU/DXR/shader/correctness improvements integrated across `v0.3.0`–`v0.4.0` (including `#930`, `#1017`, `#1092`, `#1127`, `#1140`, `#1400`, `#1403`, `#1418`, `#1432`, `#1436`, `#1437`, `#1444`, `#1447`, `#1459`, `#1465`, `#1477`, `#1526`, `#1549`, `#1585`, `#1640`, `#1679`, `#1684`, `#1700`, `#1712`, `#1713`, `#1716`, `#1717`, `#1719`, `#1735`, `#1755`, `#1769`, `#1774`, `#1818`, `#1820`, `#1837`, `#1860`, `#1864`, `#1874`, `#1965`, `#2458`, `#3096`, `#3121`, `#3145`, `#3251`, `#3531`). [larpcity/larp](https://github.com/larpcity/larp).
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) provided the audio crackling fix suite (MMCSS `"Pro Audio"` + raised XMA decoder priority, originally `THREAD_PRIORITY_TIME_CRITICAL` and `HIGHEST` by default since v0.2.0 via `LARP_XMA_PRIORITY`, x86_64 MXCSR FTZ+DAZ denormal flushing, 60 ms XMA decoded-ahead lead buffer, pooled XMA/Opus buffers, non-blocking refill, 50 ms dry-hold), RAM/VRAM leak & settle-hitch cures (`drivercache` NVIDIA DXCache working-set trimmer, `sweepfree`, `cardwait`, placed-view shape ring & descriptor normalization), GPU overlap/RT improvements (`sendprep`, `placeline`, `cullfirst`, `LARP_RT_FAST_TRACE`), and `larp-shader` passes (`meshexact`, `interphigh`, `f16native`).
- **DropItLikeItsHot** (`RicerBoy/DropItLikeItsHot`, GPL-3.0-or-later), **MiniXS** (`Androtim/MiniXS`, GPL-3.0-or-later), and **Boxon** (`CaullenOmdahl/Boxon`, GPL-3.0-or-later) provided `LARP_FILLED_LEVELS` (`#764`), the `descriptor::remake` / `with_host_or_pending` fixes (`#469`/`#471`), 64-way address-striped `watch.rs` + 4 KiB dirty tracking + 2 MiB `cold_skip` + hybrid `frame.rs` spin-sleep + dynamic MMCSS `"Games"` worker boost (`MiniXS #482`).
- **Ultra GI reflection range patch** adapted from **aqu1nex** (VODKA `#533`), **Nerr** (`larp-nerr` `f73e22b`), and **sov87** (`larp-rt-ultra`).
