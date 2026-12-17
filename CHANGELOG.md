# NEAT changelog

## 0.1.6

First public release of **NEAT** (`neat.exe` + `neat-launcher.exe`), built on [VODKA v0.7.6](https://github.com/skuza-oss/vodka/releases/tag/v0.7.6) and [Whiskey](https://github.com/nerofrizzy/Whiskey).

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
