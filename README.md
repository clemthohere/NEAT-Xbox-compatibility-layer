# Get27

Get27 (this repository, Whiskey-multithread) is a fork of [Whiskey 0.1.2](https://github.com/nerofrizzy/Whiskey) by [@frizzynero](https://x.com/frizzynero), updated with the [VODKA v0.7.3](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3) engine foundation (engine-only merge onto Get27's `multithread` branch). It improves **where and when the layer's own CPU work runs** (so the game's threads keep their cores and are not held up by translation or submission work), **how the ray tracing pipeline uses RTX hardware and VRAM** (two-query opaque `facing_walk` sorting across 18 trace programs, a 9× smaller packed-normal triangle pool in `rt.rs` + `RaytraceVBuffer`, and configurable Ultra GI reflection roughness coverage), and **how ray-traced shadows are traced and fed to DLSS Ray Reconstruction**. Outside the ray-traced shadow improvements (bright-square lamp overflow fix, 4-spp moving-edge anti-grain, raw shadow traces into DLSS Ray Reconstruction with real alpha-tested leaf sun shadows) and opt-in Ultra GI reflection range widening (`LARP_GI_ULTRA_RANGE`), rendering is otherwise visually identical and every draw waits for its pipeline as before.

Source: branch [`multithread`](https://github.com/clemthohere/Whiskey-multithread/tree/multithread). Its first commit is the Whiskey 0.1.1 release source, unmodified; every change is a commit after it. The Whiskey 0.1.2 release source (VODKA v0.7.1) was merged in the same way, followed by an engine-only merge of [VODKA v0.7.3](https://github.com/skuza-oss/vodka/releases/tag/v0.7.3) (bringing in VODKA v0.7.3's RTX 40 dark 16×16 sun-tile guard and promoted-binding cache/write-order fixes, `rt.rs` RT resource lifetime and TLAS fence safety, `CardConstPool` −600 MiB Bind VRAM reduction, 16 MiB GPU detile scratch pool and livelock fix, 2× AVX2 `fast-bcpack`, `PriorityMode::Demand` scheduling, VRAM level-4 pressure and async heap teardown, SMT audio stability, compute barrier layout fixes, and the three v0.7.2 `larp-shader` fixes: buffer-load coalescing, validator release, and flag guard) while preserving every Get27 change.

## What Get27 adds over VODKA v0.7.3

1. **Native DLSS Ray Reconstruction + Raw Ray-Traced Shadows:** Raw sun and lamp traces feed straight into DLSS Ray Reconstruction with zero game denoiser or spatial blur, skipping **12 redundant post-passes per frame** (5 sun + 7 unpacked lamp dispatches). Compact hand-written raw traces (~23 KB raw sun and ~27 KB raw lamp compiled DXILs) replace the 260–350 KB translated traces, add **real alpha-tested leaf sun shadows** via the Main Near TLAS (`0xD5` + per-triangle vertex-UV alpha test, replacing coarse origami bush hulls), and apply 4-spp unbiased moving-edge anti-grain.
2. **Multithreading, CPU & PCIe optimizations:** Topology-aware dedicated layer-core split (`LARP_CORES=split`), async `larp-submit-ahead` submission and translation-wait worker, direct GPU-upload graphics heap (`LARP_HEAP_DIRECT`, bypassing the copy queue on Windows 11 24H2+ with Resizable BAR), RAM-aware in-world pipeline compilation, and offline `whiskey.exe prepare-pipelines`.
3. **RTX hardware RT optimizations (18 `facing_walk` shaders + 9× smaller packed-normal RT pool) & non-RR shadow fixes:** Two-query opaque hardware ray sorting across 18 V-buffer, gather, and screen-probe shaders with exact fallback; precomputed signed 16-bit octahedral geometric normals (`4 B/tri` instead of `36 B/tri` raw vertices) in `rt.rs` and the 6 `RaytraceVBuffer` shaders—cutting default `u254` pool VRAM **512 MiB → 64 MiB** (9× less copy/read bandwidth, net **−3,288 HLSL lines**, `< 0.003°` normal error, visually identical); plus 4-spp moving-shadow anti-grain, full-pixel plane-aware sun blur, and linear lamp-atlas overflow fixes when running without Ray Reconstruction (DLSS SR, FSR, XeSS).
4. **Configurable Ultra GI reflection roughness coverage (`LARP_GI_ULTRA_RANGE`):** Extends Ultra GI's repaired reflection fade cutoff beyond the console Medium fallback (`0.75–1.0`) to **Wide (`0.90–1.0`)** or **Max (`0.95–1.0`)** (or validated custom `<min>,<max>`), keeping RT reflections active on rougher surfaces when `global_illumination_quality = ultra`, selectable directly from the launcher's **Settings → Graphics** tab.
5. **Get27 launcher (`whiskey-launcher.exe`):** Forest-green-on-black theme, fork GitHub Releases update feed, offline **Prepare Shaders** pipeline pre-compilation, Ultra GI reflection range control, and opt-in district logos.

## The gap against 0.1.1

Measured before the 0.1.2 merge, against 0.1.1; not yet measured again on 0.1.2.

One PC: Ryzen 9 8940HX (2 × 8 cores), RTX 5080 Laptop 16 GB, 16 GB RAM, Series X preset, 4K output, DLSS frame generation 2×. The same high-speed drive between the same two points of the map, back to back: first on this fork (4.8 min in the world), then on 0.1.1 (4.0 min). 0.1.1 drove second, on the shader cache the first drive had just warmed, which favours it.

| | Whiskey 0.1.1 | Whiskey-multithread | Change |
| --- | --- | --- | --- |
| Hitches (frames over 65 ms) per minute | 20.1 | 10.2 | **−49%** |
| Time lost to those hitches per minute (beyond 33 ms a frame) | 1.16 s | 0.51 s | **−56%** |
| Frame time, 95th / 99th percentile | 50.5 / 62.5 ms | 48.8 / 59.4 ms | −3% / −5% |
| Frame rate, median / 10th percentile | 26.5 / 22.8 fps | 26.3 / 22.7 fps | Same |
| Freezes over 1 s | 1: 5.1 s | 1: 4.9 s | Same |
| Processors 16–31 while playing | 0–17% each, nearly idle | Whiskey's frame threads, compiles and the driver's background threads | |

These drives ran the core split, compile workers and driver-thread changes; **submit ahead came after them and is not in these numbers yet.** The first two rows leave out the one freeze each build had. Frame time percentiles are the median of the 5-second windows Whiskey logs. These are one drive per build; more drives will tighten the figures.

What submit ahead targets, measured in the same drives: the game's submitting thread spent **14.6 ms of a median 37.7 ms frame** preparing submissions, and frame time followed it (frame ms = 22.7 + 0.81 × preparing ms, R² 0.69, over 150 five-second windows). If that preparing is what holds frames back, the GPU (already about 86% busy) caps the gain at about **+15% frame rate (26.5 → about 30 fps)**; if the game's main thread sets the pace, the gain is nil. Both are estimates until a drive measures them; on the start screen submit ahead starts, renders and quits cleanly.

The wait for the game's lists to be translated moved off the game's thread too (`50a7f84`). Same spot, standing still for 2 minutes after loading, back to back, 4 minutes each:

| | Wait on the game's thread (`LARP_SUBMIT_AHEAD_WAIT=title`) | Wait on `larp-submit-ahead` (default) | Change |
| --- | --- | --- | --- |
| Frame rate, median (range of its log lines) | 32.7 fps (32.1–33.3) | 34.5 fps (33.6–35.9) | **+5.5%** |
| Frame time, mean | 30.6 ms | 28.9 ms | −1.65 ms |
| Draws a frame | 4,398 | 4,251 | −3.3% |
| Game's thread, taking the lists / waiting at present | 1.02 / 1.08 ms | 0.07 / 1.95 ms | |

The second run drew 3.5% more; if frame time followed draws one for one, the gain would be +2%, so it lies between +2% and +5.5%. The game's present now waits longer for the submit thread (1.95 ms), which is where the next gain is.

The game's graphics heap is now written straight into video memory where the PC supports it, instead of being copied there on the copy queue before each submission (`adf6069`). Same exe, the switch alone changed, back to back, 4 minutes each over the same quiet then busy street:

| | Copy queue (`LARP_HEAP_DIRECT=0`) | Written in place (default) | Change |
| --- | --- | --- | --- |
| Submit thread's work a frame, quiet street (about 5,300 draws) | 13.3 ms | 10.3 ms | **−22%** |
| Submit thread's work a frame, busy street (about 8,600 draws) | 17.3 ms | 10.8 ms | **−38%** |
| Of it, small sends (quiet / busy) | 3.1 / 4.9 ms | 1.5 / 1.6 ms | |
| Frame rate, mean (quiet / busy) | 32.4 / 28.8 fps | 32.2 / 29.2 fps | Same |

The frame rate stays because the card is now the limit. Its timestamps show it busy 89 to 92% of the frame, counting a 2.6 ms stretch at every present that the layer's timers do not cover (most likely frame generation). Of the rest, up to 1 ms is the game's thread not having submitted yet, about 1 ms is Whiskey preparing a submission the game has made, and well under 1 ms is waiting for the copy queue. The lighter submit thread leaves more of Whiskey's cores free, which matters most where the CPU, not the card, sets the pace.

Without submit ahead the frame rate did not move: it was set by the game's own main thread (100% of one core running game code) and the GPU. What changed was how often a frame comes late.

## What changes

| | Whiskey 0.1.1 | Whiskey-multithread |
| --- | --- | --- |
| Game threads | The CPU's best core complex (largest L3), e.g. processors 0–15 | Same |
| Whiskey's frame threads: the 8 list translators, relay, pacer, texture workers | Same cores as the game | The other complex(es) of the same core type, e.g. 16–31 |
| Preparing each submission for the card (title memory copies, refreshes, its lists) | On the game's thread that submits, about 15 ms of its frame in the world | On a Whiskey thread (`larp-submit-ahead`) while the game goes on, including the wait for its lists' translation: same order, same work |
| In-world pipeline compiles and storage decompression | Any core, or E-cores on hybrid CPUs | Whiskey's cores |
| Driver's background shader threads ("D3D Background Thread") | Any idle processor, including the other half of a core the game is using | Whiskey's cores; Windows still picks the idlest one |
| Pipelines compiled at once in game | Up to 3, at below-normal priority | Every steady worker, at normal priority, when Whiskey has its own cores |
| Compile workers by installed RAM (≤16 / 24 / 32 / 64 GB) | 4 / 6 / 8 / 16 | 6 / 8 / 12 / 20, capped by free RAM at launch and throttled live when Windows runs low (now also in game) |
| Where the frame's time goes | Only with a profiler build | A log line every 5 s: ms a frame in each stage of the submit path, the game's present and its frame wait |
| F9 overlay | Busiest thread's load | Also its name |
| The game's graphics heap | Copied into video memory on the copy queue ahead of each submission, which waits for the copy | Written straight into video memory where the PC has GPU upload heaps (Windows 11 24H2 or later with Resizable BAR); the copy queue elsewhere |
| Ray tracing programs that sort a ray's front and back faces (18: the V-buffer rays, the gathers, the screen probes) | Every surface the ray crosses goes back to the shader, which keeps the nearest front face and commits the back faces | Two opaque ray queries the RTX hardware runs whole; the original walk only for the rays they cannot settle exactly |
| Lamps' ray traced soft shadows at medium and high (`rt_local_shadows`) | A pixel without shadow history (anything that moved) took the sum of nine filtered values, which overflows the stored value: bright 8×8-pixel squares on people and walls | The mean of the nine |
| Ray traced shadows of anything that moves, from the lamps (`rt_local_shadows`) and the sun (`rt_directional_shadows`) | One ray a traced pixel where the shadow's history was just dropped: noise on people, walls and clothes. The sun's blur takes every second or third pixel (stripes) and hardly blurs far flat ground down the image | Four rays there. A blur that takes every pixel, and works on far flat ground too |
| RT triangle geometric normal pool (`u254`, read by the 6 `RaytraceVBuffer` shaders) | Copies all 3 raw vertices (**36 B/tri**, 512 MiB default pool) on every BLAS build/update, then loads 9 dwords and computes 2 edge normalizations + cross product + normal normalization per hit | Precomputes signed 16-bit octahedral unit normals (**4 B/tri**, 64 MiB default pool holding ~16M tris) in `TRIANGLES` and unpacks via 1 dword load (`rt_normal.hlsli`): **9× less VRAM and copy/read bandwidth**, visually identical |
| Ultra GI reflection roughness range (`global_illumination_quality = ultra`) | Hardcoded to Medium's `0.75–1.0` fade range (RT reflections fade to probes above roughness `0.75`) | Default `0.75–1.0` (`medium`), or opt-in `wide` (`0.90–1.0`) / `max` (`0.95–1.0`) via `LARP_GI_ULTRA_RANGE` and launcher **Settings → Graphics** |

The changes, one commit each:

1. **Core split** (`79bd991`, `58690b9`, `62c1a15`): the game keeps the best core complex and Whiskey's frame threads get the rest of the cores of the same type. One rule for every CPU, read from its topology, with a unit test per layout.
2. **Compile workers** (`ace01bc`): more pipeline workers per RAM tier, all of them in game at normal priority when Whiskey has its own cores, and a live guard that drops to 2 workers under 2 GiB free RAM and 1 under 1 GiB.
3. **Driver background threads** (`d97f18a`): the D3D12 runtime's shader-compile threads are bound to Whiskey's cores instead of landing next to the game's threads.
4. **Submit ahead** (`d04f696`): the game's `ExecuteCommandLists` returns as soon as its lists are handed over, and a Whiskey thread prepares and submits them in the same order. Fences still signal only after the work has run, and the game's present waits until everything queued before it has been sent. Upstream has this switch (`LARP_SUBMIT_AHEAD`), off; here it is on.
5. **Submit-path timer** (`1dac2d0`): the stage times above, in every build, for about 20 clock reads per submission.
6. **Translation wait on the submit thread** (`50a7f84`): when every list of a submission was recorded for deferred translation, the game's thread only closes them and hands them over; `larp-submit-ahead` waits for their translation, then submits them, in the same order. Mixed submissions keep the old path.
7. **Ray tracing facing walks** (`1805346`, `9a8858e`, `1d3b8cb`; `shaders/replace/facing_walk.hlsli`): 18 of the game's ray tracing programs walked their structure with every triangle non-opaque, so each surface a ray crossed went back to the shader to be sorted into front and back faces. They now ask the hardware two opaque questions: the nearest back face (front faces culled), then the nearest front face before it (back faces culled). The rays those two cannot settle exactly still run the original walk: rays that meet two-sided objects (culling is off for them) and rays with a front face at or just past the back face. Every ray therefore gets the walk's own result. A comparing build ran both on every ray, at the highest settings and at the base ones, and found no difference in hit, distance or front-face result; it stays in the history (`c0ec8d9`, `55eed13`). In the places measured these programs were about 1 ms of a 33–35 ms frame, and their time did not change measurably. The saving is per surface crossed, so it shows where those rays cross many surfaces.
8. **Graphics heap written in place** (`adf6069`): upstream's `LARP_HEAP_DIRECT` is on by default. Each submission sees exactly the bytes the queued copy would have given it: a 64 KiB stripe that a submission in flight may read, or that a pending copy will still write, is copied as before. PCs without GPU upload heaps keep the copy queue.
9. **Card timers that tell who held the card** (`db80068`, `436199f`): with `LARP_CARD_TIMES=1`, the time the card had nothing to run is split by whether the game had made its call yet, and the copy queue's line by kind of copy is logged in release builds.
10. **Lamp shadow squares** (`362c3c9`, `315b3c2`, `c73b889`; seven programs in `shaders/replace`): at `rt_local_shadows` medium and high, the denoiser of the lamps' shadows gives a pixel that has no history yet, where the penumbra is wide, the sum of its own filtered value and eight neighbours' at ±2 pixels instead of their mean. That sum runs up to 9 and overflows the 6-bit value it is stored in (on the console, into the bits that count history frames), so whole 8×8 tiles near anything that moved came out as bright squares among shadowed ones. In a recorded cutscene, 81% of those pixels stored fully lit, from traced values averaging 0.42. Both forms of the denoiser (`b1eb5db361c10621`, `c07823591d4c66c0`) now store the mean, a departure from the console's code. The shadow atlas also keeps linear visibility in its 6 value bits, with its 2 history bits low, so history reaches fully dark and fully lit. The low setting uses another path and never had the squares.
11. **Less noise in moving shadows** (`781f1a7`, `e5d26c4`; nine programs in `shaders/replace`, each header says what departs from the console's code): where something moves, the game drops the history of the shadow tiles it touches and starts again from one ray a traced pixel. In those tiles the four lamp and three sun trace programs now take the mean of four rays, each to another point of the lamp or the sun (the sun's only where the first rays disagree); everything else runs the game's code unchanged. The sun's two blur passes (`c256ba4a5ae07ebe`, `58eaf4a171102e0a`) skipped pixels, so neighbours took their means from different rays and soft shadows showed stripes two or three pixels wide. They now take every pixel, and also follow the surface's own plane, so level ground far away is blurred along both axes of the image. In a simulation with drawn rays on recorded walls, the stripes fall to about a tenth; wider blotches stay. Cost on an RTX 5080 Laptop: the blur takes 0.1 to 0.2 ms more a frame with two recorded scenes' blur widths. In one outdoor scene with few people, all shadow passes together took 1.94 ms a frame against 1.87, measured before two of the three sun trace programs had their extra rays. A busy street has not been measured.
12. **Packed RT normal pool (`u254`)** (`9e5ee1a`; `crates/larp-gpu/src/rt.rs`, `shaders/replace/rt_normal.hlsli`, and the six `RaytraceVBuffer_*` shaders): previously, `TRIANGLES` copied 36 bytes of raw vertex positions per triangle into a 512 MiB pool (`layer: position copies for the builds`, measured at 0.18–0.21 ms/frame on RTX 5080 Laptop), even though the six `RaytraceVBuffer` programs only read them to compute a unit geometric normal for the screen-space radiance reuse check (`dot(N_world, N_gbuffer) >= 0.1`). `TRIANGLES` now precomputes and stores a 4-byte signed 16-bit octahedral unit normal (`0x80008000` for degenerate triangles, `< 0.003°` max error) into a 64 MiB default pool (~16M triangles vs ~14.9M before), and all 18 sites across the six `RaytraceVBuffer` shaders read 1 dword and unpack via `rt_unpack_normal()` (net −3,288 HLSL lines, verified on GPU by `decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu`). In-game GPU timing delta vs the old 36 B/tri pass has not yet been measured.
13. **Configurable Ultra GI reflection range** (`3935eb7`; `apps/larp/src/gi_ultra.rs`, `apps/larp/src/run.rs`, launcher **Settings → Graphics**): Ultra GI (`global_illumination_quality = ultra`, which increases screen-probe density 32→8, enables full-res reflections, and doubles probe/irradiance budgets) shipped with `[1.0, 1.0]` zero-denominator roughness ranges at `0x80`/`0x90`/`0xa0`. Instead of hardcoding Medium's `0.75–1.0` cutoff, `LARP_GI_ULTRA_RANGE` (and the launcher **Ultra GI Reflection Range** dropdown) lets you pick `medium` (`0.75–1.0`, default), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or a validated custom `<min>,<max>` (span ≥ `0.05`) to keep RT reflections active on rougher surfaces. Visual/GPU delta at `wide` and `max` has not yet been measured in-game.

## Shadows through Ray Reconstruction

While DLSS Ray Reconstruction upscales, the sun's and the lamps' ray traced shadows go to it raw: compact traces with no temporal history and no spatial blur, writing directly to the final shadow targets while Ray Reconstruction cleans them with the rest of the picture. Ray Reconstruction expects independent per-pixel samples: a spatial filter in front of it makes neighbouring pixels alike, and what is left of its noise then looks like part of the scene. Whenever Ray Reconstruction does not upscale (`ray_reconstruction = off`, the frames where the layer upscales with DLSS Super Resolution in its place, FSR, XeSS), the shadows run exactly as before, as items 10 and 11 above have them. This is on by default. `LARP_RAW_SHADOWS=0` (or `off`) turns it off; `LARP_RAW_SHADOWS=sun` keeps it for the sun's shadows alone, the lamps' as before.

- **When it changes:** while the game runs, with no restart: with `ray_reconstruction` turned on or off in the settings, and where the layer falls back to DLSS Super Resolution for some frames because the game drew no G-buffer (loading, cuts, fades). Nothing goes raw before Ray Reconstruction has upscaled a frame; disabling it or falling back to DLSS SR clears that state immediately so the next frame returns to normal shadows (a change to FSR or XeSS can take up to two frames because they do not notify the layer). The log says at the start which of the two goes raw (`raw shadows: ...`), then `sun shadows: raw, Ray Reconstruction cleans them` or `sun shadows: as before` at each change (the first ten, then every hundredth), and the same for `lamp shadows`.
- **How:** `shaders/replace/raw` holds the raw version of each program (5 sun, 6 lamp), compiled into `shader-replace/raw`. Both versions of each raw-compiled program are made into pipelines under one root signature, and `crates/larp-gpu/src/raw_shadows.rs` selects raw pipelines and skips redundant blur/dilate post-passes before binding and indirect-argument clamping when raw mode is active (5 sun dispatches and 7 unpacked lamp dispatches eliminated per frame; when packed lamp mode `07c93bfb77fecebb` runs, post-pass skipping is disabled for that chain and `c07823591d4c66c0` uses its raw passthrough pipeline). The first trace of the sun's shadows in a list decides for its post-passes, the first trace of the lamps' for theirs. If `raw` lacks a file, or a raw version cannot be made, those shadows run as before for the whole run, and the log says why.
- **The sun's:** three compact hand-written traces (`raw/sun_trace.hlsli`, `raw/sun_surface.hlsli`) in place of the game's three 260 to 350 KB translated traces: wave-uniform hoisted bindings/constants, adaptive checkerboard with depth continuity, direct final lighting-word output, and 4-spp unbiased anti-grain on moving shadow edges. When the Main Near TLAS is active, raw sun traces automatically substitute it for the coarse near shadow TLAS and run per-triangle vertex-UV alpha testing (mask `0xD5`) so nearby trees and bushes cast real leaf shadows instead of coarse proxy blobs (`LARP_SUN_LEAF_SHADOWS=0` reverts to the original `0xE5` near shadow scene). In raw mode the 3× blur radius dilate (`7f2808ba4a8ce8ad`) and both blur passes (`c256ba4a5ae07ebe`, `58eaf4a171102e0a`) are skipped outright (5 dispatches saved per frame). An earlier prototype (before moving-edge 4-spp and post-pass skipping) measured 0.26 ms a frame on an RTX 5080 Laptop on the motel street against 0.58 to 0.63 ms for the game's traces; current GPU timings will be measured after build and in-game testing.
- **The lamps':** four compact hand-written traces (`raw/lamp_trace.hlsli`) for the four rate-specific lamp trace programs (`96ccb14ef981fd85`, `0e64f14fae060d04`, `002e93a6cc2aa355`, `dbdbf36298727135`), leaving the four parent trace replacements in `shaders/replace/` untouched. They hoist uniform descriptors and light records into SGPRs, short-circuit non-casting lights, use a 2-pass adaptive checkerboard (halving rays on uniform tiles), apply a 5-tap moving-tile flag read with 4-spp unbiased anti-grain on moving shadow edges, and write directly to the final shadow atlas so the 7 unpacked blur/dilate helpers (`2818f3c910f74e70`, 3× `03546d9c50d82518`, `2f0101814913d7df`, `b1eb5db361c10621`, `16a299aaa23d8bfb`) are skipped outright in raw mode (`b1eb5db361c10621` and `c07823591d4c66c0` retain `LAMP_RAW` passthrough fallbacks in `raw/`). Current GPU timings for the compact hand-written lamp traces and post-pass skipping will be measured after build and in-game testing (the earlier full-shader `LAMP_RAW` prototype measured 0.65 ms against 0.50 ms at the motel walkway by day).
- **Not tried yet:** in-game build/timing after the compact lamp rewrite, sun moving-edge updates, and post-pass skipping; night scenes where lamps dominate; crowds; fast driving; and live switching between raw and normal modes while playing.

## Who benefits

The split is decided from the CPU's own topology, on any PC: the game keeps the best complex, and Whiskey gets the rest of the cores of the same type when there are at least eight processors left. Whiskey's threads never move to slower E-cores, because the game waits on the list translators. Submit ahead helps every PC whose game thread waits on its own submissions, which is any CPU-bound PC.

| CPU layout | Examples | Game | Whiskey | Effect |
| --- | --- | --- | --- | --- |
| Two 8-core complexes | Ryzen 9 7950X, 9950X, 7945HX, 8940HX | One complex | The other | **Largest**: in 0.1.1 one complex sat nearly idle |
| Two 8-core complexes, one with 3D V-Cache | Ryzen 9 7950X3D, 9950X3D | The V-Cache complex | The other | Large |
| 6 + 6 cores, one with 3D V-Cache | Ryzen 9 7900X3D, 9900X3D | The V-Cache complex | The other | Large: 0.1.1 put both on the same 12 processors |
| Four complexes, up to 64 processors | Threadripper 7970X | One complex | The other three | Large |
| 6 + 6 cores alike | Ryzen 9 7900X, 9900X, 5900X | Not bound, as in 0.1.1 | Not bound | Compile workers and submit ahead |
| One complex | Ryzen 7 7800X3D, 9700X, 5800X3D | Not bound, as in 0.1.1 | Not bound | Compile workers and submit ahead |
| Intel hybrid | Core i9-12900K, 13900K, 14700K | P-cores | P-cores; compiles and streaming on E-cores, as in 0.1.1 | Compile workers and submit ahead |

On 6 + 6 alike, no single complex holds the 14 processors the console gives the game, so neither 0.1.1 nor this fork binds anything there.

## Where the gap stops

- **Frame rate ceiling.** The game caps itself at 60 fps (its highest setting), so 120 shown frames need a steady 60 real ones doubled by frame generation. In these drives the GPU was already about 86% busy, and the game's own main thread ran its code at 100% of one core. Neither can be shortened by Whiskey without changing the image.
- **One freeze per session.** The first pipeline that is new to Whiskey's own store takes the NVIDIA driver 4.5 to 5 s, in the same minute the driver first maps its 4 GiB shader cache file. The draw must wait for it to keep the image identical. Making one pipeline without its stored copy at startup did not move it: it took 5 ms and the driver mapped nothing. The freeze stays until a way to trigger that first mapping early is found.

## Settings

| Variable | Values | Default |
| --- | --- | --- |
| `LARP_CORES` | `split`, `fast` (the 0.1.1 placement), `title`, `free` | `split` |
| `LARP_PIPELINE_WORKERS` | Number of compile workers | From installed and free RAM |
| `LARP_IN_WORLD_PIPELINE_WORKERS` | Compiles at once in game | All steady workers when split |
| `LARP_SUBMIT_AHEAD` | `0` prepares submissions on the game's thread, as in 0.1.1 | On |
| `LARP_SUBMIT_AHEAD_WAIT` | `title` waits for the lists' translation on the game's thread, as before `50a7f84` | On `larp-submit-ahead` |
| `LARP_HEAP_DIRECT` | `0` copies the game's graphics heap on the copy queue, as in 0.1.1 | Written in place where the PC has GPU upload heaps |
| `LARP_RAW_SHADOWS` | `0` or `off` keeps the shadows as before with Ray Reconstruction too; `sun` sends only the sun's raw | The sun's and the lamps' raw while Ray Reconstruction upscales |
| `LARP_SUN_LEAF_SHADOWS` | `0` or `off` traces the game's coarse near shadow scene (`0xE5`) instead of the Main Near TLAS (`0xD5` + vertex-UV alpha test) | On (active when raw sun shadows run and the Main Near TLAS is live) |
| `LARP_GI_ULTRA_RANGE` | `medium` (`0.75–1.0`), `wide` (`0.90–1.0`), `max` (`0.95–1.0`), or `<min>,<max>` (span ≥ `0.05`); also in launcher **Settings → Graphics** | `medium` (`0.75–1.0`, applies when `global_illumination_quality = ultra`) |

For comparison, `LARP_CORES=fast` puts the threads where 0.1.1 does, and `LARP_SUBMIT_AHEAD=0` prepares submissions where 0.1.1 does.

## Pipelines compiled with the game closed

`whiskey.exe prepare-pipelines <game folder>` makes the pipelines the game created in earlier runs, as its start would, but with the game closed: the same workers and memory guard, with the RAM the game would hold free for them. Each pipeline is written to the pipeline cache and released, so the game's next start loads it instead of compiling it. After an update that keys the translations anew, that start otherwise compiles some 100,000 pipelines, on a 16 GB PC with the 1 or 2 workers the game's RAM leaves. In this fork's launcher, **Prepare Shaders** runs it after the shaders, with Play's environment. A blob is named by its pipeline's whole description, so the game can only load one made for exactly its own pipeline. Measured on the test PC: all 99,920 graphics pipelines the game had made were found under the same names, so none was compiled again. The check took 0.9 min, then 6 s once the warm manifest was saved.

## Install

This fork publishes no release yet. Build `whiskey.exe` from the `multithread` branch as described under *Build from source* below, then copy it over the one in an existing Whiskey 0.1.2 folder after keeping the original. The first start translates the shaders once more: 0.1.2 keys its translations anew. Its launcher, Get27 (`whiskey-launcher.exe` built from this branch), keeps the original's settings and caches. Copy the 18 ray tracing programs too: from the build's `shader-replace` folder, the `.dxil` files whose sources include `facing_walk.hlsli`, over the folder's own (keep those as well)—note that the six `RaytraceVBuffer_*` programs (`08e50a381bf0a55d`, `0fa0a1fcb90a8d21`, `381ef16494cc782d`, `41d9434155880e8a`, `6d7fe7745ab9c6d8`, `8e5d070d8d4793ea`) share the 4 B/tri packed-normal `u254` layout and must always be updated together with `whiskey.exe`. The same goes for the seven lamp-shadow programs: `002e93a6cc2aa355`, `07c93bfb77fecebb`, `0e64f14fae060d04`, `96ccb14ef981fd85`, `b1eb5db361c10621`, `c07823591d4c66c0` and `dbdbf36298727135`, and for the five sun-shadow programs: `58eaf4a171102e0a`, `693d1d787d4a22eb`, `7ec122fc9eedf367`, `c256ba4a5ae07ebe` and `ffd9788ba9fec033`. Copy the folder `raw` of the build's `shader-replace` too, whole, into the folder's own `shader-replace`: the raw versions of the shadow programs (*Shadows through Ray Reconstruction* above). Without it the shadows run as before, and the log says so. Turn off **Automatic updates** in the official launcher: an official update would replace the file. A `whiskey-launcher.exe` built from this branch checks this fork's releases instead and links here.

Licensed under GPL-3.0-or-later, like Whiskey. All credit for Whiskey goes to its authors; the original README follows.

---

# Whiskey 0.1.2

**Windows x64 · NVIDIA RTX · Direct3D 12**  
Created by [@frizzynero on X](https://x.com/frizzynero)  
Credit goes to Skuza and Vodka for the foundation.

Whiskey is a Windows compatibility layer for the Xbox Series platform. The Bourbon launcher lets you choose a game folder, install runtimes, prepare shaders, edit controls and manage graphics settings. Whiskey 0.1.2 uses the [VODKA v0.7.1 engine](https://github.com/skuza-oss/vodka/releases/tag/v0.7.1).

**Bring your own legally obtained game files.** This independent project includes no game installation, saves, shader cache or proprietary runtime downloads. It has no affiliation with the publisher or platform holder.

**[Download for Windows x64](https://github.com/nerofrizzy/Whiskey/releases/latest/download/whiskey-win64.zip)** · [Releases](https://github.com/nerofrizzy/Whiskey/releases) · [Report an issue](https://github.com/nerofrizzy/Whiskey/issues)

## What’s new in 0.1.2

- Updated the engine foundation to [VODKA v0.7.1](https://github.com/skuza-oss/vodka/releases/tag/v0.7.1) while preserving Whiskey's Bourbon launcher, isolated settings, and signed GitHub Releases updater. Credit goes to Skuza and VODKA for the foundation.
- Fixed flickering and color-stippling on store doors, metal panels, and reflective surfaces (`AliasPolicy` `R11G11B10_FLOAT` isolation on both placed and tiled alias pools, `ACCESS_COMMON` barrier preservation, DLSS bias mask, and full-res reflection temporal resolve updates).
- Fixed colorful neon-green and orange-red edge artifacts at night along shorelines, docks, water, and islands (`CS_TemporalResolve2_Water` guards + zero-clearing discarded pooled `R11G11B10_FLOAT` RT/UAV targets).
- Smoother open-world traversal, shoreline/street transitions, driving, and close-up hair/shadow rendering via default first-visit pipeline prewarming, reusable VRAM slab ranges for small buffer copies, Wave32 wave-local shadow-mask bodies, and 128 KiB fed graphics/window heap alignment padding.
- Retains **PC Setup** link to optional [Spotify Radio v2.0.1](https://github.com/alexguale0508/LARP-SpotifyRadio/releases/tag/v2.0.1) (requires separate installation; compatibility unverified).

## Engine highlights

- Built on the [VODKA v0.7.1](https://github.com/skuza-oss/vodka/releases/tag/v0.7.1) engine with full hardware ray tracing and Direct3D 12 support for NVIDIA RTX GPUs.
- Direct GPU resource bindings (`.cbvs`, `.srvs`, `.tsrvs`, `.tuavs`) and NVIDIA-tuned shader translation with verified replacement shaders.
- Overlapping graphics and compute execution with VRAM alias pooling and residency management.

## Start playing

1. Download **whiskey-win64.zip** and **SHA256SUMS.txt** from the same release. Compare the ZIP's SHA-256 with the matching entry before extraction.
2. Extract everything into a writable folder outside your game installation. Keep both executables, the shader folder and the support files together.
3. Open **whiskey-launcher.exe**. Select your game folder in **Settings → Game & Paths**. Check the data and cache locations before playing. Back up an existing profile before switching builds.
4. Install Direct3D 12 Agility and SDL3 through the runtime manager. Leave free space for the shader and pipeline caches. Initial preparation can take several minutes. If the cache drive fills up, exit and free space before trying again.
5. Choose a console preset and resolution, then select **Play**. Use **F9** for performance and **F10** for the in-game menu.

Use Windows 10 or 11 x64, a CPU with x86-64-v3 support, Microsoft Edge WebView2 and an NVIDIA RTX GPU with a compatible driver. The renderer needs Direct3D 12, Shader Model 6.6, Resource Binding Tier 3, 32-lane waves and DXR for hardware ray tracing.

## Known issues

- Frame rate can dip during firefights.
- The first transition into the open world can still hitch. Keep space free for shader preparation.

## Updates

Whiskey checks [GitHub Releases](https://github.com/nerofrizzy/Whiskey/releases) at startup. Choose **Update & Restart** when prompted or enable **Automatic updates** under **Settings → Game & Paths** to install while idle. The launcher verifies the publisher signature on the versioned manifest and the SHA-256 of the downloaded ZIP. Windows executables are not Authenticode signed. Keep both executables together.

If reporting a problem, include the scene, camera movement, GPU, driver, settings and whether the shader cache was warm. Remove local paths and personal information from logs.

## Downloads and development

- **whiskey-win64.zip** contains the launcher, engine and replacement shaders.
- **whiskey-source.zip** contains the corresponding buildable source and dependency locks.

```powershell
Get-FileHash -Algorithm SHA256 .\whiskey-win64.zip
```

## Build from source

Use a short checkout path. Install Rust via rustup, Visual Studio Build Tools with the C++ x64 workload, a Windows SDK with x64 DXC, Git, Node.js, pnpm and WebView2. See `rust-toolchain.toml` for the pinned Rust toolchain. The reference build used DXC from Windows SDK 10.0.26100.0. Set the DXC environment variable to select that compiler explicitly.

The packaging script uses a clean Git commit for the build ID. If starting from an extracted ZIP, initialize a repository first.

```powershell
git init -b main
git add --all
git -c user.name=Builder -c user.email=builder@localhost commit -m "Import Whiskey 0.1.2"
```

From a clean checkout run the following command.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
```

Find the Windows package in `dist`. Builds use a fresh identifier each time. Official updates use the pinned public key in the launcher and the nerofrizzy/Whiskey repository. The publisher signs the ZIP digests using scripts/sign-release.ps1. Forks must use their own repository, key pair and signing manifest.

## Project history

The native UHD lighting dispatch correction and the stable renderer carry over from the playtest build. Historical version labels in third-party notices and research records refer to the projects or experiments that used them.

## License and credits

Whiskey is licensed under **GPL-3.0-or-later**. Third-party source retains its upstream notices. Publish each binary release alongside equivalent access to the complete corresponding source for that exact build at no additional charge, including its build scripts, shader sources, and launcher sources when applicable. See [LICENSE](LICENSE) and [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior. The resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally by way of VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`. Darner also provided the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the source base for VODKA. [CNF-larp-GTA-6](https://github.com/roystonfernz21/CNF-larp-GTA-6).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided several ported correctness, stability, performance, and screen-effect toggles (save recovery, indirect-record validation, BC7 dictionary decoding, GPU buffer sync/readback, `Wait32BitValueX` mask, Chapter 1 hang fix, upload deduplication, VRAM/RT/query optimizations, and PR #591 screen-effect wiring). [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **VI-Ultrawide**, by outcome, provides ultrawide and any-resolution support with a scaled HUD (v0.1.9, built in as `crates/larp-ultrawide`). [outcome/VI-Ultrawide](https://github.com/outcome/VI-Ultrawide).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification by the launcher and `scripts/get-runtimes.ps1`, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async depth-tested geometry / depth-only / shadow / quad-mask PSO compilation, slow PSO stall diagnostics, Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
- **Upstream `larpcity/larp`** contributors (GPL-3.0-or-later) provided dozens of ported CPU/GPU/DXR/shader/correctness improvements integrated across `v0.3.0`–`v0.4.0` (including `#930`, `#1017`, `#1092`, `#1127`, `#1140`, `#1400`, `#1403`, `#1418`, `#1432`, `#1436`, `#1437`, `#1444`, `#1447`, `#1459`, `#1465`, `#1477`, `#1526`, `#1549`, `#1585`, `#1640`, `#1679`, `#1684`, `#1700`, `#1712`, `#1713`, `#1716`, `#1717`, `#1719`, `#1735`, `#1755`, `#1769`, `#1774`, `#1818`, `#1820`, `#1837`, `#1860`, `#1864`, `#1874`, `#1965`, `#2458`, `#3096`, `#3121`, `#3145`, `#3251`, `#3531`). [larpcity/larp](https://github.com/larpcity/larp).
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) provided the audio crackling fix suite (MMCSS `"Pro Audio"` + `THREAD_PRIORITY_TIME_CRITICAL`, x86_64 MXCSR FTZ+DAZ denormal flushing, 60 ms XMA decoded-ahead lead buffer, pooled XMA/Opus buffers, non-blocking refill, 50 ms dry-hold), RAM/VRAM leak & settle-hitch cures (`drivercache` NVIDIA DXCache working-set trimmer, `sweepfree`, `cardwait`, placed-view shape ring & descriptor normalization), GPU overlap/RT improvements (`sendprep`, `placeline`, `cullfirst`, `LARP_RT_FAST_TRACE`), and `larp-shader` passes (`meshexact`, `interphigh`, `f16native`).
- **DropItLikeItsHot** (`RicerBoy/DropItLikeItsHot`, GPL-3.0-or-later), **MiniXS** (`Androtim/MiniXS`, GPL-3.0-or-later), and **Boxon** (`CaullenOmdahl/Boxon`, GPL-3.0-or-later) provided `LARP_FILLED_LEVELS` (`#764`), the `descriptor::remake` / `with_host_or_pending` fixes (`#469`/`#471`), 64-way address-striped `watch.rs` + 4 KiB dirty tracking + 2 MiB `cold_skip` + hybrid `frame.rs` spin-sleep + dynamic MMCSS `"Games"` worker boost (`MiniXS #482`).
