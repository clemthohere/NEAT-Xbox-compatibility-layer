# NEAT changelog

## Unreleased

NEAT is now based on Hustler: a native Windows program (`native/`) in the place of the compatibility layer. The launcher uses it wherever it is installed, and
the older layer stays available beside it.

- **Path tracing** (off, light, normal, high, max): bounced light, reflections, lamps, sun shadows, glass, water and haze from real rays.
- **Reflections** meet real trees twice as far away and show textures as sharp as the finished picture. Leaves and fences keep their holes in them.
- **Rain** falls, wets the ground and leaves puddles, and the ground stays wet when graphics settings change.
- **Pace:** pipelines are compiled before play and kept, and the engine's threads are spread over the processor's cores by their work.
- **The front page** describes the native program. The older layer's page is now `docs/LAYER.md`.

## 0.2.0

Major smoothness, correctness, shader, and launcher update for **NEAT** (`neat.exe` + `neat-launcher.exe`), integrating vetted improvements from `recompdev/tequila` v0.3.0 (many of them originating in `larp-more-better`, GPL-3.0-or-later) with independent multi-pass bug auditing and NEAT's RTX ray-tracing stack preserved intact.

**Upgrade note:** launcher profiles from v0.1.6 carry over, but the shader translator changed, so the shader cache is rebuilt: run **Prepare Shaders** once after upgrading, and **Compile Pipelines** after your first session.

### Frame pacing, Reflex, DLSS FG & input

- **DLSS Frame Generation cap & Reflex fixes:** Fixed DLSS FG output cap clamping when a frame-rate cap is active (including single-snapshot TOCTOU safety and FSR FG guarding), split Reflex origin/submit markers, added an adaptive frame-limiter spin tail (starts at 1.5 ms, then 0.5–2 ms from measured sleep overshoot; `LARP_ADAPTIVE_SPIN`) and frame-limiter phase rebasing after a missed tick (`LARP_FLIP_REBASE`), and cleared stale frame limits when uncapped.
- **DualSense / PlayStation 250 Hz HID fix:** Eliminated 16–32 ms AutoHid button/trigger lag with a dedicated 250 Hz `Ticker`, exact centered `stick_axis(128) = 0.0`, lone-pad deadzone bypass in `Mode::Auto`, and disconnect state reset.
- **F9 Performance HUD improvements:** Added `StallFilter` (skipping `>= 500 ms` stalls, `< 20`-draw loading/menu frames, and 2 s post-stall warm-up from 1% / 0.1% lows) and a dedicated frame-gen multiplier & presented-FPS row while keeping NEAT's `NtQuerySystemInformation` busiest-thread readout.

### Visual correctness, mirrors, flicker & shaders

- **Split-lighting planar/interior mirrors (`#22`, `#125`):** Rebound deferred mirror UAV and flags/blend CBVs (with null & `MAX_GLOBAL_CBV_SLOTS` bounds guards) and snapshotted 4-way A2 `dil` on the Render thread before fan-out.
- **Alias-pool & bindless-slot flicker core:** Added exact-page `poolheap` tile isolation, compute-aware W5A alias-copy Enhanced Barriers, two-phase `slotfree`/`Lingering` retirement, rotating `LackingWatch`, `BUFFER_SEQ` buffer/texture invalidation isolation, and direct `Dispatch` 65,535 TDR clamping.
- **Verified `larp-shader` & HLSL fixes:** Ported 6 verified W2E compiler passes (`LARP_VS_ROOT_PACK`, `LARP_PS_UNIFORM_SKIP` with derivative `83..=86` fences, `LARP_DEAD_CHAN_NARROW`, `LARP_F16_EXPAND`, `LARP_GFX10_IDIOMS`, `LARP_DEDUP_QUAD_LANES`), plus W5D fixes for submerged volume column partitioning (`926c46bab3b86bd6.compute.hlsl` + DXIL), D16 typed buffer load packing, exact normalized channel rounding, rounded point sampling for sun shadow atlas, Wave32 entry-barrier reconvergence (`Reg::Scc` safe) + EXECZ/vote fallback retries, 14 Wave32 whole-wave rules (preserving NEAT `WaveWide` entries), and foliage/terrain derivative-preserving HLSL updates (`prop_foliage_gbuffer.hlsli`, `43fc2af1f70920f1.pixel.hlsl`).
- **Mip bias & defaults:** Set `mip_bias` default to `Mode::Stable` (crisp at native, clean `log2(ratio)` scaling under upscaling), the engine's host-upscaler (DLSS/FSR/XeSS) default scale to Quality (2/3) on Series X as well as Series S when `upscaler_mode` is unset or `default` (new launcher profiles and the Medium/High presets keep Performance; the launcher now shows an unset/`default` Upscaler Mode as Quality to match), `tree_tessellation_enabled` to `When::Start`, and opt-in `LARP_INDIRECT_HEADROOM` (`0` default).

### CPU, memory, streaming & cache speed

- **Lock-free descriptors, parallel watch/shadow & BG pager:** Added Boehm-sound lock-free `ViewSlots` seqlock, parallel `watch`/`shadow` scanning (keeping NEAT's `ownedslab` `stale` flag), bounded background `pager` decommit with RAII drain guard, 64 MiB `wcdemand` LRU, W2D off-lock `xmem` remap + 32 MiB scatter coalescing, and safe `dstorage` prefetch/IO-priority/off-lock inflate cache.
- **Paced mips, RT parallel builds & lower RAM/VRAM footprint:** Added 48 MiB per-drain `mips` upload pacing (`LARP_MIPS_FRAME_BUDGET_MB`) + idle read-pool trimming, a `detile_gpu` scratch pool that grows from 4 to up to 8 arenas while ≥ 4 GiB of VRAM headroom remains (`LARP_GPU_DETILE_SCRATCH_AMPLE`, keeping GPU detile default), RT `prebuild_info` cache + pooled parallel BLAS scratch + `completeness` reporting (keeping NEAT's 64 MiB packed octahedral normal pool), W1D lazy command-allocator reset, `passes.rs` bounded weak table, `dlssfg`/`texevents` lifetime leak fixes, driver-keyed Windows pipeline blobs (`blobs-<vendor>-<device>-<umd>` with automatic old-driver pruning + `cache_space` accounting), pressure-gated DXCache trimming + post-startup trim, `LARP_QUAD_PREWARM=masked` default, `LARP_IN_WORLD_WORKERS_WIDE`, 3 GiB VRAM floor on extra PSO retention, and `heaps.rs` card-heap prefill + idle reaper (preserving `UPLOAD_LIMIT = 8`).
- **Faster `prepare-shaders`:** Parallel ordered file discovery (`read_ordered`), streaming `CacheKey::for_version_parts`, and per-bucket cache-dir creation while keeping NEAT's `cache_space` budget pruning and standalone `prepare-pipelines`.
- **Audio & scheduling defaults:** XMA decoder threads now run at `THREAD_PRIORITY_HIGHEST` instead of `TIME_CRITICAL` by default (`LARP_XMA_PRIORITY=time_critical|highest|above_normal|normal`; `LARP_AUDIO_PRIORITY=0` still disables the boost), and parallel RT acceleration-structure builds (`LARP_RT_PARALLEL`) and D3D12 residency priorities (`LARP_RESIDENCY_PRIORITY`) are on by default (`=0` turns either off).

### Launcher parity

- **Prepare Shaders now defaults to Fast (shaders only):** v0.1.6 always compiled a pipeline for every shader as well; profiles carried over from v0.1.6 also get Fast. Pick `Full` under Advanced → Shader Preparation Mode (or run `neat.exe prepare-shaders "<game-folder>" --pipelines`) for the old behaviour.
- **Controls & runtimes:** Added `Shader Preparation Mode` (`Fast` / `Balanced` / `Full`), a named `Texture Mip Bias` list (`Stable` / `Auto` / `Auto · Soft` / `Off`; an existing numeric bias is kept and shown as Custom, but new numeric values can no longer be typed in), `Texture Memory Policy` (`Default` / `VRAM Headroom` / `Full`), `Quad Mask Prewarming` (`Masked` / `Mesh + Masked` / `Off`), experimental DLSS 5 Neural Rendering (`dlss-nr` / `dlss-nr-compat`) with reparse-point & directory-isolation guards, and recursive symlink-safe `shader-replace/nvidia-od/` pruning in the updater.

## 0.1.6

First public release of **NEAT** (`neat.exe` + `neat-launcher.exe`), built on VODKA v0.7.6 and Whiskey.

### RTX ray tracing reimplementation, raw shadows & visual fixes

- **Reimplemented ray tracing for NVIDIA RTX hardware:** Replaced console-style non-opaque per-triangle shader callback walks across 18 RT shaders (V-buffer, gather, and screen-probe programs) with two opaque hardware `RayQuery` traversals on RTX RT cores (`facing_walk.hlsli`, with exact fallback for two-sided surfaces and boundary ties), and reimplemented the RT geometric normal pool (`u254`) across `rt.rs` and all 6 `RaytraceVBuffer_*` shaders using packed 16-bit octahedral unit normals (`4 B/tri` vs `36 B/tri` raw vertices, cutting the default pool **9× from `512 MiB` to `64 MiB`**, 1-dword unpack, `-3,288` HLSL lines).
- **Raw shadows straight into DLSS Ray Reconstruction (`-12` passes/frame):** Compact, hand-written RTX Wave32 raw sun (`~23 KB`) and lamp (`~27 KB`) `RayQuery` traces replace the 260–350 KB console-translated traces and skip 5 sun + 7 unpacked lamp blur/dilate passes while RR is active, with zero-restart live fallback when toggling RR or switching to FSR/XeSS.
- **Foliage, skin & moving-shadow fidelity:** Per-triangle vertex-UV alpha-tested leaf sun shadows on Near Shadow TLAS (`0xE5`) and Far TLAS (`0xA0`), Cranley-Patterson Sobol16 single-slice STBN with 16-spp skin penumbrae and skin/SSS-only bilateral sun pre-filter before pre-RR SSSS (`001cc92`), 8-spp moving/glossy sun edges, 4-spp lamp penumbrae, and removal of dark-tile ramp ghosting and silhouette halos.
- **Reflection, RR & barrier stability fixes:** Fixed RR/SR shadow flashing caused by stale cross-list `layout_of_now` G-buffer rejections (`c551434`), fixed 8×8 reflection squares by flushing queued barriers before indirect clamp dispatches (`f4a371c`), stopped zeroing non-discard `UNDEFINED->UAV` transitions while syncing `around_copy` (`7fb9fc1`), hardened RR material specular/layout guides and poolheap live-switch isolation (`0b50429`), and fixed DXC `#9221` wave ballots, Wave32 hair/tiling/volumetric siblings, Ultra `TemporalResolve1` LDS caches, and `NaN -> 9.22e18` firefly finiteness bounds (`c460325`–`326e4a7`).
- **Configurable Ultra GI reflection range:** Choose `Medium` (`0.75–1.0`), `Wide` (`0.90–1.0`), `Max` (`0.95–1.0`), or a custom range directly from the launcher (`LARP_GI_ULTRA_RANGE`).

### CPU, frame pacing & streaming

- **Full VODKA v0.7.6 foundation (zero shader cache rebuild from VODKA v0.7.2+ / Whiskey):** PIX-driven CPU prep & frame-pacing overhaul (bounded async logger, 256 KiB staging, pooled queries, batched GPU detile, coalesced `CopyBatch` with narrow per-resource tile fences, deferred command-list close, 64-set MRU `PromotedStageCache`, startup NVIDIA DXCache warm-mapping), driving texture streaming fix (`#1896`), subrender lighting/P11 split fixes (`#2784`), SMT/hybrid audio placement (`#416`), high-ASLR ultrawide (`#2830`), and idle DLSS SR release on `<= 10 GiB` GPUs.
- **Multithreaded topology & PCIe delivery:** Topology-aware CCD split (`LARP_CORES=split`), ordered async submit-ahead (`larp-submit-ahead`), direct ReBAR VRAM upload heap (`LARP_HEAP_DIRECT`), and opt-in `LARP_QUAD_PREWARM` and `LARP_TEXTURE_POLICY`.

### Launcher, HDR & diagnostics

- **Live HDR calibration & overlays:** Live HDR peak brightness (`400–4000 nits`), black level, brightness, and HUD paper white (`80–500 nits`) inside the 4-tab **F10** menu (`Picture`, `HDR & FX`, `Untested`, `Controls`), **F9** FPS/limiter overlay, and **F11** Auto Perf Alerts.
- **NEAT launcher (`neat-launcher.exe`):** 1-click Series X `Medium` / `High` / `Ultra` presets, 81-setting **Quality** tab with real `Console default (<value>)` readouts, separate offline **Prepare Shaders** & RAM-scaled **Compile Pipelines** (`512 MiB/worker`), **12 GiB** default cache cap & auto-pruning, **Close Launcher on Play**, exact DXGI device-removal HRESULT reporting, verified GitHub HTTPS `SHA256SUMS.txt` updater, and 1-click runtime installer.

---

*Earlier entries below are inherited from upstream Whiskey.*

## 0.1.2

- Fixed flickering and color-stippling artifacts on glossy store doors, metal frames, and reflective surfaces under DLSS/tiled aliasing (`AliasPolicy` `R11G11B10_FLOAT` isolation on both placed and tiled alias pools, `ACCESS_COMMON` barrier preservation, DLSS bias mask, and full-res reflection temporal resolve updates from VODKA v0.7.1).
- Fixed neon green and orange-red colorful edge fringes at night along shorelines, islands, docks, and water (`CS_TemporalResolve2_Water` guards + zero-clearing discarded pooled `R11G11B10_FLOAT` RT/UAV targets, PR #1596).
- Improved open-world, shoreline, close-up, and driving smoothness by prewarming 23 verified first-visit G-buffer and shoreline/street/evening pipelines by default, reusing freed VRAM slab ranges for small buffer copies (PR #1441), running `CS_GenerateShadowMasks*` bodies wave-local on NVIDIA Wave32 (PR #1850), and padding fed graphics/window alias heaps by 128 KiB for low `element=12` typed SRVs (PR #302).
- Updated the engine foundation to VODKA v0.7.1 while preserving Whiskey's native promoted shader ABI, Ada compiler optimizations, Bourbon launcher, isolated settings, and signed GitHub Releases updater.

## 0.1.1

- Fixed flickering black squares on sunlit railings, docks and foliage by preserving the shadow flags for each tile.
- Updated the engine to the VODKA v0.7.0 foundation while retaining Whiskey’s launcher and signed updates.
- Kept translated shaders available on disk write failures, corrected masked pipeline fallback and expanded pipeline preloading.
- Added a link to [Spotify Radio v2.0.1](https://github.com/alexguale0508/LARP-SpotifyRadio/releases/tag/v2.0.1) in PC Setup. This optional add-on is distributed separately.

## 0.1.0

- Verify new releases against the publisher key and archive checksum before installation.
- First Whiskey preview for Windows x64 with the Bourbon launcher and @frizzynero creator credit.
- Includes the native UHD lighting dispatch correction, shader replacement set and hardware ray tracing support from the playtested renderer.
- The release ships source and a separate archive of performance research. Frame drops in gunfights and texture flicker near trees remain open.

Earlier version numbers belong to the upstream project. See the historical changelog in the research archive.
