<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/neat-banner-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/neat-banner-light.svg">
  <img alt="NEAT — Raw, unfiltered rays straight into DLSS Ray Reconstruction" src="docs/neat-banner-dark.svg" width="100%">
</picture>

<p align="center">
  <strong>Windows x64 · NVIDIA RTX · Direct3D 12 · GPL-3.0-or-later</strong><br>
  Native DLSS Ray Reconstruction, RTX hardware RT pipeline, and multithreaded core for Xbox Series compatibility — built on <a href="https://github.com/skuza-oss/vodka/releases/tag/v0.7.4">VODKA v0.7.4</a> (+ <a href="https://github.com/skuza-oss/vodka/releases/tag/v0.7.5">v0.7.5</a> Frame Warp runtime) and <a href="https://github.com/nerofrizzy/Whiskey">Whiskey</a>.
</p>

> **Bring your own legally obtained game files.** This independent project includes no game installation, saves, shader cache, or proprietary runtime downloads. It has no affiliation with the publisher or platform holder.

---

## The idea: rays straight into Ray Reconstruction

Console ray-traced pipelines are built around hand-tuned temporal history buffers and multi-pass spatial blurs. When you run **DLSS Ray Reconstruction** on top of that stack, the neural denoiser receives already-blurred, spatially correlated pixels—making residual filter noise look like scene detail while wasting GPU time on redundant post-passes.

**NEAT** feeds raw, unbiased, hardware-traced rays directly into DLSS Ray Reconstruction—*neat*, uncut, with zero legacy denoiser or blur in between:

```text
Legacy console path:
  Translated Trace (260–350 KB) ─▶ History ─▶ Dilate ─▶ Blur (×5–7) ─▶ DLSS RR (double-filtered)

NEAT native RR path (default while RR upscales):
  Compact Raw Trace (~23–27 KB) + Leaf Alpha (0xE5) ─▶ DLSS RR directly  (−12 passes/frame)
```

Whenever Ray Reconstruction is not actively upscaling (`ray_reconstruction = off`, G-buffer-less loading/cutscene frames falling back to DLSS SR, FSR, or XeSS), NEAT switches live without a restart to its cleaned non-RR shadow path (bright-square lamp overflow fix, 4-spp moving-edge anti-grain, full-pixel plane-aware sun blur). Outside the ray-traced shadow improvements and opt-in Ultra GI reflection range (`LARP_GI_ULTRA_RANGE`), rendering is visually identical to upstream and every draw waits for its pipeline as before.

---

## At a glance: NEAT vs. upstream Whiskey / VODKA v0.7.4

| Subsystem | Upstream Whiskey / VODKA v0.7.4 | NEAT |
| --- | --- | --- |
| **DLSS Ray Reconstruction shadows** | 260–350 KB translated traces + temporal history + spatial blur/dilate | **~23–27 KB raw traces straight into RR (`−12 passes/frame`)** + live zero-restart fallback |
| **Near foliage sun shadows** | Solid class-3 leaf triangles (`0xE5` near shadow TLAS) | **Real vertex-UV alpha-tested leaf shadows** on Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`) |
| **Non-RR moving shadows & lamps** | 1 spp on history drop, striped sun blur, 6-bit bright 8×8 lamp overflow squares | **4-spp moving-edge anti-grain**, full-pixel plane-aware sun blur, lamp overflow fixed |
| **RT geometric normal pool (`u254`)** | 36 B/tri raw vertices (**512 MiB** default pool, 9-dword hit math) | **4 B/tri oct16x2 unit normals (64 MiB — 9× smaller**, 1-dword unpack, **−3,288 HLSL lines**) |
| **RT front/back sorting (18 shaders)** | Non-opaque per-triangle shader callback walks | **Two opaque RTX hardware queries** + exact fallback (`facing_walk.hlsli`) |
| **Ultra GI reflection roughness** | Fixed to Medium cutoff (`0.75–1.0`) | **Configurable `Medium` / `Wide (0.90–1.0)` / `Max (0.95–1.0)` / custom** |
| **CPU core split & shader compiles** | Shared with game (`LARP_CORES=fast`); max 3 low-priority in-world compiles | **Topology-aware CCD split (`−49%` hitches/min, `−56%` hitch time)** + RAM-guarded workers |
| **GPU submission & deferred waits** | Inline on game thread (~15 ms/frame in world) | **Ordered async `larp-submit-ahead`** (+2% to +5.5% draw-adj. fps) |
| **Graphics heap uploads** | Copy queue by default (`LARP_HEAP_DIRECT=1` opt-in) | **Direct VRAM upload on by default via ReBAR** (`−22%` to `−38%` submit CPU) |
| **Launcher & offline prep** | Single prep flow, `Auto` / opaque `Console default` labels, unbounded cache growth, WebView stays open in RAM | **Separate Prepare Shaders & RAM-scaled Compile Pipelines** (512 MiB/worker, up to 24 workers) with **automatic stale-cache pruning & 12 GiB default cap**, **Medium/High/Ultra Series X presets**, **81-setting Quality tab showing real Console default values**, **Cache Storage** panel, **Close on Play**, 1-click verified runtimes |

---

## Four pillars over VODKA v0.7.4

### 1. Native DLSS Ray Reconstruction & Raw Shadows
- **12 redundant post-passes skipped per frame** (5 sun + 7 unpacked lamp blur/dilate dispatches eliminated outright in `crates/larp-gpu/src/raw_shadows.rs`).
- **Compact hand-written raw traces:** ~23 KB raw sun (`raw/sun_trace.hlsli`, `raw/sun_surface.hlsli`) and ~27 KB raw lamp (`raw/lamp_trace.hlsli`) compiled DXILs replace the 260–350 KB translated traces—hoisting wave-uniform bindings/constants into SGPRs, running adaptive checkerboard sampling, applying 4-spp unbiased anti-grain on moving shadow edges, and evaluating compound `WaveActiveAnyTrue` predicates without short-circuit branching to avoid DXC HLSL 2021 `-O3` wave-vote miscompilation and 8×8 indoor lamp-shadow tile corruption ([`microsoft/DirectXShaderCompiler#9221`](https://github.com/microsoft/DirectXShaderCompiler/issues/9221)).
- **Real alpha-tested leaf sun shadows:** Raw sun traces run per-triangle vertex-UV alpha testing on non-opaque near shadow foliage in the game's Near Shadow TLAS (mask `0xE5`) alongside the Far TLAS (mask `0xA0`), turning solid leaf triangles into real leaf shadows (`LARP_SUN_LEAF_SHADOWS=0` reverts to legacy solid class-3 triangles).
- **Zero-restart runtime switching:** Transitions cleanly on the next frame when toggling `ray_reconstruction` or during DLSS SR fallbacks (up to 2 frames for FSR/XeSS). Safe automatic fallback to standard shadows if `shader-replace/raw` is absent.

### 2. RTX Hardware RT & VRAM Engineering
- **9× smaller RT geometric normal pool (`u254`):** Precomputes signed 16-bit octahedral unit normals (`4 B/tri` instead of `36 B/tri` raw vertices, `< 0.003°` max error) in `crates/larp-gpu/src/rt.rs` and all 6 `RaytraceVBuffer_*` shaders—cutting the default pool **512 MiB → 64 MiB** (~16M tris, net **−3,288 HLSL lines**, GPU-verified, visually identical).
- **18 two-query opaque `facing_walk` shaders:** Replaces non-opaque per-triangle shader callbacks across V-buffer, gather, and screen-probe programs with two opaque RTX hardware queries (nearest back face, then nearest front face before it) and exact fallback for two-sided surfaces or boundary ties.
- **Configurable Ultra GI reflection range (`LARP_GI_ULTRA_RANGE`):** Extends Ultra GI's reflection fade cutoff beyond Medium's `0.75–1.0` to **Wide (`0.90–1.0`)**, **Max (`0.95–1.0`)**, or a validated custom `<min>,<max>` range directly from the launcher.
- **Cleaned non-RR shadows:** Fixes the 6-bit lamp denoiser overflow (bright 8×8 squares on moving geometry at medium/high `rt_local_shadows`), adds 4-spp moving-edge anti-grain, and upgrades sun blur to full-pixel plane-aware filtering.

### 3. Multithreaded CPU & Direct PCIe Delivery
- **Topology-aware core split (`LARP_CORES=split`):** Keeps the game on the CPU's best core complex (largest L3 / 3D V-Cache) and moves Whiskey's frame threads, in-world pipeline compiles, storage decompression, and D3D12 `"D3D Background Thread"` workers onto the remaining same-type cores (**−49% hitches/min**, **−56% hitch time/min** vs Whiskey 0.1.1).
- **Async submit-ahead + translation waits (`larp-submit-ahead`):** Hands off command lists and deferred-list translation waits off the game's submitting thread in strict order (**+2% to +5.5%** draw-adjusted frame rate in static CPU-bound testing).
- **Direct GPU-upload graphics heap (`LARP_HEAP_DIRECT`):** Writes the game's graphics heap straight into VRAM on Windows 11 24H2+ with Resizable BAR, cutting submit-thread CPU work **−22% (quiet)** to **−38% (busy street)** with copy-queue fallback for in-flight stripes or older OS/hardware.
- **Offline shader/pipeline prep & bounded cache storage (`prepare-shaders`, `prepare-pipelines`):** Pre-compiles cached pipelines with the game closed using an aggressive offline worker plan (**512 MiB/worker with a 2 GiB RAM reserve**, up to 24 workers—e.g. ~12 workers on a 16 GB PC instead of the conservative in-game cap, while respecting explicit `LARP_PIPELINE_WORKERS`) so cache-key updates don't stall first launch (all **99,920** pipelines matched on the test PC in 0.9 min initial scan / 6 s warm). Both offline commands now automatically prune obsolete shader formats (`VSH5`), stale translator generations, legacy `warm-manifest-v1` files, and orphaned pipeline blobs (keeping the active + 2 recent manifests + compute blobs), enforce a configurable **`LARP_CACHE_MAX_GB`** cap (**12 GiB** default, `0` = unlimited) alongside the 4 GiB free-disk reserve, fail fast with an actionable error instead of silently discarding outputs when disk limits trip, and support opt-in **`LARP_D3D_IMPLICIT_CACHE=0`** (`ID3D12Device9::ShaderCacheControl`) to stop duplicating Whiskey pipeline blobs into `%LOCALAPPDATA%\D3DSCache`.

### 4. Launcher Features & Offline Preparation
- **Separate offline shader & pipeline preparation with Cache Storage controls:** Dedicated **Prepare Shaders** and **Compile Pipelines** actions directly under **Play** on Home let you pre-compile recorded pipelines with the game closed (freeing game RAM for compile workers, scaling at 512 MiB/worker with a 2 GiB reserve up to 24 workers) without re-scanning shaders, showing live active worker counts and memory-headroom throttling on the progress bar while automatically reclaiming stale builds. **Settings → Game & Paths → Cache Storage** shows live sizes and file counts for Translated Shaders, Pipeline Blobs, DirectStorage/Images, Drive Free, and read-only OS/driver caches (`D3DSCache` / NVIDIA `DXCache`), with 1-click **Clear Shaders**, **Clear Pipeline Blobs** (preserving `created-*.bin` for instant recompile), and **Clear All Caches** actions; **Settings → Advanced** exposes **Shader & Pipeline Cache Cap** (`LARP_CACHE_MAX_GB`) and **Disable Windows D3DSCache Duplication** (`LARP_D3D_IMPLICIT_CACHE=0`).
- **Closes on Play to free RAM:** Enabled by default (**Settings → Game & Paths → Close Launcher on Play**); spawns `neat.exe` detached with logs routed to `logs/launcher.log` and exits WebView2. Turn off anytime to keep live stats and Console streaming open.
- **Top-level `Quality` tab with Series X presets & real console default values:** Includes 1-click **Medium**, **High**, and **Ultra** Series X graphics presets, plus all 81 engine graphics settings (`Shadows & RT`, `Lighting & GI`, `Water & Reflections`, `LOD & Streaming`, `World & Misc`) in a searchable **Quality** tab with explicit values (`Off / On`, concrete upscaler/frame-gen/cap/slider choices). Un-overridden settings display their actual value (e.g. `Console default (1)`, `Console default (0.25)`, `Console default (High)`) by reading `7952987A/storage/settings/settings.xml` immediately and overlaying `7952987A/console-defaults.ini` (auto-captured by `neat.exe` on first settings apply for the remaining engine-block fields), and binary switches highlight their real `Off`/`On` default.
- **Ready-to-play defaults, clean PC Setup & 1-click runtimes:** Seeds `settings.ini` when missing (never overwriting existing profiles) with Series X, DLSS Performance + Ray Reconstruction, Intel XeSS 2× Frame Generation + Reflex, 60 FPS cap, post-FX off, Ultra GI, high shadows/lighting/mirrors, Ultra textures, Dynamic Weather Fix, District Logos (`LARP_DISTRICT_LOGOS=1`), PC key prompts, and Vehicle Auto-Center off. Includes opt-in **Rain Fix** (`LARP_RAIN_FIX`), optional **Reflex 2 Frame Warp** + reach (`1.0°–4.0°`) with manual 1-click `nvngx_latewarp.dll` download in **Runtimes** (never auto-recommended), clean PC Setup checks without RivaTuner/Afterburner overlay nags, `Ctrl+K` settings search, `Modified` and Console error filters, atomic antivirus-safe `settings.ini`/`bindings.ini` saves, and VI-Ultrawide.

---

## Quick start

### Requirements
- **OS:** Windows 10 or 11 x64 (Windows 11 24H2+ with Resizable BAR recommended for `LARP_HEAP_DIRECT`)
- **CPU:** x86-64-v3 support
- **GPU:** NVIDIA GeForce RTX GPU with a compatible driver supporting Direct3D 12, Shader Model 6.6, Resource Binding Tier 3, Wave32, and DXR hardware ray tracing
- **Runtime:** Microsoft Edge WebView2 (for the launcher)

### First-time setup
1. Build a portable package via `scripts\build-release.ps1` (see [Build from source](#build-from-source) below; pre-built releases are not yet published from this branch).
2. Extract `dist\neat-win64.zip` into a writable folder **outside** your game installation. Always keep `neat.exe`, `neat-launcher.exe`, `shader-replace\`, and `shader-replace\raw\` together.
3. Open `neat-launcher.exe` (**NEAT**), point it at your game folder, and verify data/cache paths in **Settings → Game & Paths**. Existing `%APPDATA%\app.whiskey.launcher` profiles auto-migrate read-only to `%APPDATA%\app.neat.launcher` on first launch (keeping your old folder intact as a backup).
4. Click **Install Missing** on **Home** (or open **Runtimes**) to install **Direct3D 12 Agility**, **SDL3**, **DLSS**, **DLSS Ray Reconstruction**, and **Intel XeSS 3.0.2** (used by the default XeSS 2× Frame Generation).
5. Run **Prepare Shaders** on **Home** before your first launch, then click **Play**. After your first session—or after any update or settings change that re-keys pipeline blobs—use **Compile Pipelines** right under **Play** with the game closed to pre-compile recorded pipelines using RAM-scaled workers (512 MiB/worker, up to 24 workers) with live worker telemetry.
6. In-game hotkeys: **F9** toggles the performance overlay, **F10** opens the in-game menu.

---

## Measured results & current status

All A/B figures below were measured on one test PC: **Ryzen 9 8940HX (2 × 8 cores), RTX 5080 Laptop 16 GB, 16 GB RAM, Series X preset, 4K output, DLSS Frame Generation 2×**.

> **Measurement status:** The CPU/PCIe A/B tables below were captured prior to the VODKA v0.7.3 / v0.7.4 merges. Fresh full-scene in-game A/B timings are still pending for the VODKA v0.7.4 CPU/RT/streaming wave, compact raw sun/lamp shadow rewrite with 12-pass skipping (including night lamp scenes, crowds, fast driving, and live RR toggling), the 4 B/tri packed RT normal pool (`u254`), and Ultra GI `wide` / `max` reflection ranges. An earlier raw-sun prototype (before moving-edge 4-spp and post-pass skipping) measured **0.26 ms** vs **0.58–0.63 ms** on the same RTX 5080 Laptop.

| Benchmark | Baseline | NEAT (`multithread`) | Delta |
| --- | --- | --- | --- |
| High-speed drive: hitches (> 65 ms) / min *(vs Whiskey 0.1.1, pre-submit-ahead)* | 20.1 / min | 10.2 / min | **−49%** |
| High-speed drive: hitch time lost (> 33 ms) / min *(vs Whiskey 0.1.1)* | 1.16 s / min | 0.51 s / min | **−56%** |
| High-speed drive: 95th / 99th frame time *(5 s window median)* | 50.5 / 62.5 ms | 48.8 / 59.4 ms | **−3% / −5%** |
| Static scene: `larp-submit-ahead` deferred-list wait (`50a7f84`) | 32.7 fps (30.6 ms) | 34.5 fps (28.9 ms) | **+5.5%** *(+2% to +5.5% draw-adj.)* |
| Direct GPU-upload heap (`LARP_HEAP_DIRECT`, quiet / busy street) | 13.3 / 17.3 ms submit | 10.3 / 10.8 ms submit | **−22% / −38%** submit CPU |
| RT geometric normal pool (`u254`, `9e5ee1a`) | 512 MiB (`36 B/tri`) | 64 MiB (`4 B/tri`) | **9× smaller** *(GPU-verified)* |
| Offline pipeline verification (`prepare-pipelines`, 99,920 pipelines) | Recompile on boot | 99,920 / 99,920 matched | **0.9 min** initial / **6 s** warm |

### Where the gap stops
- **60 fps engine ceiling & GPU/main-thread limits:** The game caps itself at 60 fps (so 120 displayed fps requires a steady 60 real fps with 2× frame generation). On the test PC, the GPU was 86–92% busy and the game's main thread saturated one core; neither can be shortened without altering rendering or game code.
- **First-session driver cache mapping freeze:** The first pipeline new to Whiskey's cache can stall the NVIDIA driver for 4.5–5 s when it first maps its 4 GiB DXCache file. Because each draw waits for its pipeline to keep rendering identical, that one-time stall remains until an early trigger is found.

---

## Reference & advanced configuration

<details>
<summary><strong>Environment variables (<code>LARP_*</code>)</strong></summary>

| Variable | Values | Default |
| --- | --- | --- |
| `LARP_RAW_SHADOWS` | `0` / `off` disables raw RR shadows; `sun` sends raw sun only | Both sun & lamps raw while RR upscales |
| `LARP_SUN_LEAF_SHADOWS` | `0` / `off` reverts near shadow foliage to legacy solid class-3 triangles instead of vertex-UV alpha testing on Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`) | On (when raw sun shadows are active) |
| `LARP_GI_ULTRA_RANGE` | `medium` (`0.75–1.0`), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or `<min>,<max>` (span ≥ `0.05`); also in launcher **Settings → Graphics** | `medium` (`0.75–1.0`, applies when `global_illumination_quality = ultra`) |
| `LARP_CORES` | `split`, `fast` (upstream placement), `title`, `free` | `split` |
| `LARP_PIPELINE_WORKERS` | Number of pipeline compile workers | Scaled by installed & free RAM (offline `prepare-pipelines` uses 512 MiB/worker with 2 GiB reserve, up to 24 workers) |
| `LARP_CACHE_MAX_GB` | Maximum combined GiB for translated shaders + compiled pipeline blobs (`0` = unlimited; also in launcher **Settings → Advanced**) | `12` (with 4 GiB drive-free floor) |
| `LARP_D3D_IMPLICIT_CACHE` | `0` / `off` disables Windows' implicit D3D12 OS shader cache (`%LOCALAPPDATA%\D3DSCache`) via `ID3D12Device9::ShaderCacheControl` (also in launcher **Settings → Advanced**) | On (Windows default) |
| `LARP_IN_WORLD_PIPELINE_WORKERS` | Concurrent compiles while in-world | All steady workers when split |
| `LARP_SUBMIT_AHEAD` | `0` prepares submissions inline on the game's thread | On |
| `LARP_SUBMIT_AHEAD_WAIT` | `title` waits for deferred-list translation on the game's thread | On `larp-submit-ahead` |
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

`LARP_CORES=split` reads the host's CPU topology automatically: the game keeps the best core complex, and Whiskey takes the remaining cores of the same type whenever at least 8 logical processors remain. Frame threads never move to slower E-cores because the game waits on list translators. Async submit-ahead helps any CPU-bound PC regardless of topology.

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
<summary><strong>Architecture & commit breakdown (VODKA v0.7.4 + NEAT)</strong></summary>

#### Engine foundation (VODKA v0.7.3 → v0.7.4 + v0.7.5 runtime)
The `multithread` branch started from unmodified Whiskey 0.1.1, merged Whiskey 0.1.2, integrated [VODKA v0.7.3](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3), and ported [VODKA v0.7.4](https://github.com/skuza-oss/vodka/releases/tag/v0.7.4) (+ v0.7.5's 1-click Reflex 2 Frame Warp runtime) with **zero shader cache rebuild**:
- **CPU, RT/BVH, streaming & audio perf (v0.7.4):** Lock-free `List::state` + direct `thin::translate()`, 16-shard `LIST_COUNTERS`, stack `BARRIER_GROUPS`, `PromotedStageCache`, yielding `read_record` spin, lock-free `HostHeap` bitsets, Dynamic LPT subrender scheduler + 4-way Lighting & Phase 11 splits + 8C/16T audio stability, lock-free `titleviews` seqlock, collapsed `SubmitCopies`, RT `LiveCache` + single-pass `heap_structures` + batched `publish_builds` + scoped UAV barriers, 3-level `PageBits` radix table in `watch.rs`, 16-shard DirectStorage + FIFO N-shard `texevents`, Stream Pager refusal yield + bounded LIFO `WarmPool` + off-lock `VirtualFree`, 32-shard `xmem`, AVX2 XMA FFT/overlap-add, independent EcoQoS timer fallback, and release `codegen-units = 1`.
- **Falling rain fix & opt-in Rain Fix (v0.7.4):** Scoped Enhanced Buffer Barriers for 4-byte GPU-written weather particle counters in `card_srv_padded()`/`card_constants_at()`, shape-10 typed buffer raw-SRV reinterpretation, and opt-in `LARP_RAIN_FIX` (`apps/larp/src/rain.rs` with 16-slot `MappedCache`).
- **Reflex 2 Frame Warp upgrade (v0.7.4 + v0.7.5):** Adaptive `cam_rate` controller/mouse predictor, DLSS 2×/3×/4× FG pairing, live F10 toggle & `1.0°–4.0°` reach (`LARP_FRAME_WARP_MAX_DEG`), and 1-click `nvngx_latewarp.dll` 310.7 install via Runtimes / `scripts/get-runtimes.ps1 -Components DLSSLATEWARP`.
- **Controls, hardening & v0.7.3 base:** `#1380` safe-drilling vs weightlifting fix + NPC dialogue prompts, workstation RTX DLSS 5 (`#2255`) + 25% scale, Alt+Enter DXGI fullscreen recovery, native 5K2K indirect final-gather split (`SPLIT = 6`), controller View+Menu F10 chord, `cardmem` RAM/commit telemetry, `abort_lost_return` crash logging, atomic `settings.ini`/`bindings.ini` antivirus retry, deterministic `prepare-shaders` skip breakdown, plus all v0.7.3 direct bindings, alias pooling, 2× AVX2 `fast-bcpack`, and `larp-shader` fixes (`c37bdc1`).

#### NEAT changes by commit
- **Native RR raw shadows & leaf alpha** (`3693847`, `2591f3f`, `56d9a1d`, `e65bf53`, `5dd5392`, `c1acf03`, `7467eb0`, `524c4a2`): 11 raw shadow shaders in `shaders/replace/raw` (5 sun, 6 lamp) compiled into `shader-replace/raw` under shared root signatures; `raw_shadows.rs` binds raw pipelines and skips 5 sun + 7 unpacked lamp post-passes per frame (`07c93bfb77fecebb` packed lamp mode keeps its chain and uses `c07823591d4c66c0`'s raw passthrough). Raw sun traces keep the Near Shadow TLAS (`0xE5`) + Far TLAS (`0xA0`) with per-triangle vertex-UV alpha testing on non-opaque near shadow foliage (`7467eb0`), and both raw traces evaluate compound `WaveActiveAnyTrue` votes via non-short-circuiting bitwise ops to avoid DXC HLSL 2021 `-O3` sinking wave votes into divergent arms (`524c4a2`, preventing 8×8 indoor lamp-shadow tile corruption; ref [`microsoft/DirectXShaderCompiler#9221`](https://github.com/microsoft/DirectXShaderCompiler/issues/9221)).
- **Packed RT normal pool (`u254`)** (`9e5ee1a`; `crates/larp-gpu/src/rt.rs`, `shaders/replace/rt_normal.hlsli`, six `RaytraceVBuffer_*` shaders): 4 B/tri signed 16-bit octahedral normals (`0x80008000` for degenerate triangles, `< 0.003°` error) in a 64 MiB default pool (~16M tris), unpacked in 1 dword load across 18 shader sites (`−3,288` HLSL lines, GPU-verified by `decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu`).
- **RTX two-query `facing_walk` sorting** (`1805346`, `9a8858e`, `1d3b8cb`, `c0ec8d9`, `55eed13`; `shaders/replace/facing_walk.hlsli`): Replaces non-opaque walks across 18 RT shaders with two opaque hardware queries plus exact fallback for two-sided surfaces and boundary ties (zero-diff verified by dual-run build).
- **Configurable Ultra GI reflection range** (`3935eb7`; `apps/larp/src/gi_ultra.rs`, `apps/larp/src/run.rs`): Replaces hardcoded `[1.0, 1.0]` / Medium `0.75–1.0` roughness cutoffs with `medium` (`0.75–1.0`), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or custom `<min>,<max>`.
- **Non-RR lamp bright-square & moving-shadow fixes** (`362c3c9`, `315b3c2`, `c73b889`, `781f1a7`, `e5d26c4`): Averages instead of summing 9 filtered values in 6-bit linear visibility (`b1eb5db361c10621`, `c07823591d4c66c0`), traces 4 rays on motion history drops, and upgrades sun blur (`c256ba4a5ae07ebe`, `58eaf4a171102e0a`) to full-pixel plane-aware filtering.
- **CPU placement, submit-ahead & direct heap** (`79bd991`, `58690b9`, `62c1a15`, `ace01bc`, `d97f18a`, `d04f696`, `50a7f84`, `1dac2d0`, `adf6069`, `db80068`, `436199f`): Topology-driven core split, RAM-throttled compile workers (`<2 GiB → 2`, `<1 GiB → 1`), D3D12 background-thread affinity, ordered async submit-ahead with deferred-list translation wait, ReBAR direct upload heap, and 5 s / `LARP_CARD_TIMES=1` diagnostics.
- **Offline pipeline prep, bounded cache storage, console defaults snapshot & district logos** (`41228bb`, `e3681c3`, `a7aa346`, `21e530b`, `c3ea2ff`, `e6afd81`, `8631cac`, `5cb7634`, `982b2b7`, `a391200`): `neat.exe prepare-pipelines "<game-folder>"` pre-compiles cached pipelines offline with aggressive RAM-scaled workers (512 MiB/worker, 2 GiB reserve, up to 24 workers); both `prepare-shaders` and `prepare-pipelines` enforce `LARP_CACHE_MAX_GB` (12 GiB default) + fail-fast on low disk and automatically prune obsolete shader formats (`VSH5`), stale translator generations, legacy v1 manifests, and orphaned pipeline blobs (`KEEP_MANIFESTS = 3`); opt-in `LARP_D3D_IMPLICIT_CACHE=0` calls `ID3D12Device9::ShaderCacheControl` to prevent `D3DSCache` duplication; `larp-hle::settings` snapshots all observed console defaults to `7952987A/console-defaults.ini` on first apply; `LARP_DISTRICT_LOGOS=1` replays district banners on border crossings without touching discovery or saves.
- **Launcher features** (`a78c9e1`, `e7be1f0`, `ac5c222`, `f314779`, `7e762fa`, `c847b03`, `bb57581`, `6599f21`, `9977a49`, `93ec906`, `9be4f39`, `6f02c3f`, `1e9d85a`, `c1986c2`, `e6f1c08`, `e23785b`): Top-level 81-setting **Quality** tab with **Medium / High / Ultra** Series X graphics presets, concrete values, and real `Console default (<value>)` readouts from `settings.xml` + `console-defaults.ini`, fresh-install defaults (including Ultra GI), **Close Launcher on Play**, prominent Home **Prepare Shaders** & RAM-scaled **Compile Pipelines** with live worker & memory-throttle telemetry, **Cache Storage** panel (live Shaders / Pipeline Blobs / DirectStorage / Drive Free / `D3DSCache` / `DXCache` sizes + scoped Clear actions) and Advanced cache cap / D3DSCache controls, `Ctrl+K` global search + `Modified` filter, Console filtering, direct Explorer `Open` actions, clean PC Setup without overlay nags, managed `LARP_RAIN_FIX` toggle, and 1-click verified runtime installs (with Reflex 2 Frame Warp kept strictly opt-in).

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
- The first transition into the open world (and the first NVIDIA DXCache mapping in a session) can hitch; keep free disk space for shader and pipeline caches.
- Compact raw sun/lamp shadow traces with post-pass skipping, the packed RT normal pool (`u254`), and Ultra GI `wide`/`max` reflection ranges still await fresh full-scene in-game A/B timing (especially night lamp scenes, dense crowds, fast driving, and live RR toggling).
- **Updates:** The launcher checks [`clemthohere/Whiskey-multithread`](https://github.com/clemthohere/Whiskey-multithread/releases) at startup (**Automatic updates** is configurable in **Settings → Game & Paths**). Signed releases verify both manifest signature and ZIP SHA-256. Windows executables are not Authenticode signed.
- **Reporting issues:** Include the scene, camera movement, GPU, driver version, settings/env vars, and whether the shader cache was warm. Strip local paths and personal information from logs.

---

## License and credits

NEAT and Whiskey are licensed under **GPL-3.0-or-later**. Third-party source retains its upstream notices. Publish each binary release alongside equivalent access to the complete corresponding source for that exact build at no additional charge, including its build scripts, shader sources, and launcher sources when applicable. See [LICENSE](LICENSE) and [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

- **Whiskey**, by [@frizzynero](https://x.com/frizzynero), provides the direct upstream project and launcher foundation. [Whiskey](https://github.com/nerofrizzy/Whiskey).
- **VODKA**, by Skuza and contributors, provides the `v0.7.4` engine foundation (+ `v0.7.5` Frame Warp runtime), incorporating Reflex 2 Frame Warp predictor work from [`tomk134/vodka-fw`](https://github.com/tomk134/vodka-fw) (GPL-3.0-or-later), Dynamic LPT & phase-split scheduling from `larp-more-better` / `cuddlyblanket/larp-frontier` (GPL-3.0-or-later), hardening improvements from [`readmet3xt-lab/Beer-by-Foxhound`](https://github.com/readmet3xt-lab/Beer-by-Foxhound) (GPL-3.0-or-later), Rain Fix (`@kGierek` / Enlil / KetcappDev), and safe-drill/weightlifting input handling (`@Strykus`). [VODKA](https://github.com/skuza-oss/vodka).
- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior; the resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally via VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`, as well as the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the source base for VODKA. [CNF-larp-GTA-6](https://github.com/roystonfernz21/CNF-larp-GTA-6).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided ported correctness, stability, performance, and screen-effect toggles (save recovery, indirect-record validation, BC7 dictionary decoding, GPU buffer sync/readback, `Wait32BitValueX` mask, Chapter 1 hang fix, upload deduplication, VRAM/RT/query optimizations, and PR #591 screen-effect wiring). [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **VI-Ultrawide**, by outcome, provides ultrawide and any-resolution support with a scaled HUD (v0.1.9, built in as `crates/larp-ultrawide`). [outcome/VI-Ultrawide](https://github.com/outcome/VI-Ultrawide).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification by the launcher and `scripts/get-runtimes.ps1`, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async depth-tested geometry / depth-only / shadow / quad-mask PSO compilation, slow PSO stall diagnostics, Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
- **Upstream `larpcity/larp`** contributors (GPL-3.0-or-later) provided dozens of ported CPU/GPU/DXR/shader/correctness improvements integrated across `v0.3.0`–`v0.4.0` (including `#930`, `#1017`, `#1092`, `#1127`, `#1140`, `#1400`, `#1403`, `#1418`, `#1432`, `#1436`, `#1437`, `#1444`, `#1447`, `#1459`, `#1465`, `#1477`, `#1526`, `#1549`, `#1585`, `#1640`, `#1679`, `#1684`, `#1700`, `#1712`, `#1713`, `#1716`, `#1717`, `#1719`, `#1735`, `#1755`, `#1769`, `#1774`, `#1818`, `#1820`, `#1837`, `#1860`, `#1864`, `#1874`, `#1965`, `#2458`, `#3096`, `#3121`, `#3145`, `#3251`, `#3531`). [larpcity/larp](https://github.com/larpcity/larp).
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) provided the audio crackling fix suite (MMCSS `"Pro Audio"` + `THREAD_PRIORITY_TIME_CRITICAL`, x86_64 MXCSR FTZ+DAZ denormal flushing, 60 ms XMA decoded-ahead lead buffer, pooled XMA/Opus buffers, non-blocking refill, 50 ms dry-hold), RAM/VRAM leak & settle-hitch cures (`drivercache` NVIDIA DXCache working-set trimmer, `sweepfree`, `cardwait`, placed-view shape ring & descriptor normalization), GPU overlap/RT improvements (`sendprep`, `placeline`, `cullfirst`, `LARP_RT_FAST_TRACE`), and `larp-shader` passes (`meshexact`, `interphigh`, `f16native`).
- **DropItLikeItsHot** (`RicerBoy/DropItLikeItsHot`, GPL-3.0-or-later), **MiniXS** (`Androtim/MiniXS`, GPL-3.0-or-later), and **Boxon** (`CaullenOmdahl/Boxon`, GPL-3.0-or-later) provided `LARP_FILLED_LEVELS` (`#764`), the `descriptor::remake` / `with_host_or_pending` fixes (`#469`/`#471`), 64-way address-striped `watch.rs` + 4 KiB dirty tracking + 2 MiB `cold_skip` + hybrid `frame.rs` spin-sleep + dynamic MMCSS `"Games"` worker boost (`MiniXS #482`).
- **Ultra GI reflection range patch** adapted from **aqu1nex** (VODKA `#533`), **Nerr** (`larp-nerr` `f73e22b`), and **sov87** (`larp-rt-ultra`).
