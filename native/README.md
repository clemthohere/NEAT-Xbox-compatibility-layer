# NEAT native

The title as a Windows program with a renderer of its own. The title's x64 code runs as it is; the 84 functions of its engine that wrote packets
for the console's graphics chip are replaced by ours, which make ordinary Direct3D 12 calls. No console is imitated, and nothing is translated
while it runs: every shader is rebuilt once, before play, into `render.pack`.

It is a second way to run the title, beside the compatibility layer in `../crates`. The two share no code at run time and can be compared on the
same save, route and settings.

| | |
|---|---|
| `apps/game` | `hustler_game.dll`, in which the PC program begins, and `hustler.exe`, which makes that program from your own copy |
| `crates/hustler-pc` | the renderer (`docs/PC_RENDER.md`) and the system side (`docs/PC_SYSTEM.md`) |
| `crates/hustler-input`, `crates/hustler-sound` | pads, keys and mouse; waves, streams and reverb |
| `crates/larp-*` | parts below these; `larp-shader`, `larp-gpu` and `larp-pipeline` are here for `tools/pack-builder` only |
| `tools/pack-builder` | makes `render.pack` from your own copy |

This is a workspace of its own: its `larp-*` crates have the names of NEAT's and another history. The vendored C libraries are the ones in
`../third-party`.

## Build and run

```bat
cd native
cargo build --release --locked -p hustler-game -p pack-builder
```

1. Put `hustler.exe`, `hustler_game.dll` and `pack-builder.exe` into a folder `bin`, with `D3D12\D3D12Core.dll` (1.620.2) and, for DLSS and frame
   generation, `dlss\`, `streamline\` and `xess\` as the launcher installs them.
2. `pack-builder "<your copy's folder>" --out bin --pipelines <list>` translates every shader. `<list>` is the `created-pipelines.bin` of NEAT's cache:
   the two write the same format. Without one the pipelines are compiled as they are first met.
3. `hustler pc-program "<your copy's executable>" bin\larp.exe`
4. Start `bin\larp.exe` with `LARP_GAME_DIR`, `LARP_DATA_DIR` and `LARP_CACHE_DIR` set.

NEAT's launcher does 1 to 4 by itself when a folder `native` with the three programs and `shader-replace` lies beside `neat.exe`
(`launcher/src-tauri/src/native.rs`); `scripts/build-release.ps1` packages it. `pack-builder --compile-replacements` makes `shader-replace`, so that
no player needs a shader compiler. Without the folder the launcher starts the compatibility layer.

## Where it comes from

Hustler, made by CoinTosser: version d137, from the cleaned copy by skodar as continued by SavageCore (`SavageCore/cointosser`, commit `a894214`,
GPL-3.0-or-later). Hustler began as a fork of VODKA 0.7.0, by skuza and its contributors, itself a fork of `larp`. The notices in the source files are
kept. Line endings were made uniform.

The path traced light (`crates/hustler-pc/shaders/paths`, `src/render/paths`) is from [VIPT](https://github.com/noasden/VIPT) 0.3.4 by noasden, GPL-3.0-or-later:
only that part of it, read through and compiled here from its sources.

Left out on purpose: the patches that report a paid membership and an account reward as owned, and the list of paid add-ons unlocked by default.
`LARP_OWNED` names the add-ons you bought, as in the rest of NEAT.
