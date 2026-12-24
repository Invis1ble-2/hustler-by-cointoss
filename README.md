# Hustler by CoinToss

A modified build of **Hustler d137** (made by **CoinTosser**), repackaged and extended by **CoinToss**.

This repository contains source code and build tools. The **Releases** page has a complete, ready-to-run package for each CPU type (Zen 5, Zen 4 and AVX2), with every runtime file needed to play. You still need your own copy of the Xbox Series build 1.0.2.1 game files.

## What is added in this build

- **DLSS** support with F10 / `settings.ini` options for Upscaler, Upscaler mode (Native / DLAA, Ultra Quality, Quality, Balanced, Performance, Ultra Performance), and DLSS preset (A–O, default E).
- **Skodar FrameGen** backend (`Frame generator = dlss` or `skodar`) using Streamline's proxy swap chain and device queue for DLSS frame generation.
- **Frame generation** 2x / 3x / 4x (RTX 30 cards need the MFG Unlocker `winmm.dll`).
- **NVIDIA Reflex** Off / On / Boost.
- **HDR** option (requires Windows HDR to be enabled for the display).
- **Resolution** selector in F10 (requires a restart).
- F10 Picture settings for all of the above. Settings that say they take effect at the next start need the game restarted.
- `COMPILE-ALL.cmd` helper to precompile known pipelines into the user cache.

Pipeline/shader caches, logs and saves stay outside the game folder.

## Which download should I pick?

Each release is a **complete package** — download the ZIP that matches your CPU, extract it to a folder, run `MAKE.cmd` once to point it at your game folder, then run `START.cmd`. No separate DLL download or renaming is needed.

| Release package | CPU | Notes |
| --- | --- | --- |
| `hustler-by-cointoss-zen5.zip` | AMD Zen 5 — Ryzen 9000 series desktop, Ryzen AI 300 series mobile, EPYC Turin | `hustler_game.dll` compiled with `-C target-cpu=znver5`. Fastest choice for Zen 5 only. |
| `hustler-by-cointoss-zen4.zip` | AMD Zen 4 — Ryzen 7000 series desktop and mobile, EPYC Genoa | `hustler_game.dll` compiled with `-C target-cpu=znver4`. Best choice for Ryzen 7000 (e.g. 7600, 7700X, 7800X3D, 7900X, 7950X3D). |
| `hustler-by-cointoss-avx2.zip` | Intel Haswell (4th gen Core) and newer, AMD Zen 1–3 (Ryzen 1000–5000), or any CPU with AVX2 | `hustler_game.dll` compiled for `x86-64-v3` (AVX2, FMA, BMI1/2). **Pick this one if you are unsure.** |

**Do not use the Zen 5 or Zen 4 package on an older CPU** — its `hustler_game.dll` uses instructions older CPUs do not have and will crash. CPUs without AVX2 are not supported by these builds.

The Zen 5 / Zen 4 / AVX2 choice only changes CPU code generation in `hustler_game.dll`; gameplay features are identical.

Each ZIP contains everything needed to run: `bin\hustler.exe`, `bin\hustler_builder.exe`, the matching `bin\hustler_game.dll`, `bin\render.pack`, `bin\render.pipelines`, `bin\D3D12\D3D12Core.dll`, `bin\streamline\` and `bin\dlss\` (Streamline/DLSS DLLs), `bin\winmm.dll` (MFG Unlocker), `START.cmd`, `MAKE.cmd`, `COMPILE-ALL.cmd`, `README.md` and `LICENSE`.

## Setup

1. Download and extract the ZIP for your CPU.
2. Run `MAKE.cmd` and enter the folder containing your own `game_scarlett_master.exe` (the Xbox Series build 1.0.2.1 game dump). This writes `game-dir.txt` and rebuilds `bin\hustler.exe` from your game copy if needed.
3. Run `START.cmd`. On first start Hustler prepares shader pipelines; you can also run `COMPILE-ALL.cmd` first to precompile them into the cache.

### F10 settings

Open F10 in game → Picture page. Options include HDR, Upscaler, Upscaler mode, DLSS preset, Frame generation, Frame generator, NVIDIA Reflex, and Resolution. Resolution and the NVIDIA feature options take effect at the **next start**.

Settings are stored in `%LOCALAPPDATA%\Hustler\data\7952987A\settings.ini`.

## Build from source

Requirements: Rust 1.98.1 (pinned by `rust-toolchain.toml`) and Visual Studio C++ build tools.

The release profile already uses `opt-level = 3`, Fat LTO and `codegen-units = 1`. Build with:

```bat
cargo build --release --locked -p hustler-game
```

This produces `target\release\hustler_game.dll` and `target\release\hustler.exe` (renamed to `hustler_builder.exe` for the `bin\` folder).

CPU-specific builds:

```bat
set RUSTFLAGS=-C target-cpu=znver5
cargo build --release --locked -p hustler-game

set RUSTFLAGS=-C target-cpu=znver4
cargo build --release --locked -p hustler-game

set RUSTFLAGS=-C target-cpu=x86-64-v3
cargo build --release --locked -p hustler-game
```

## Repository layout

| Path | What it is |
| --- | --- |
| `apps/game` | `hustler_game.dll` and the `hustler_builder` tool (`hustler.exe` in Cargo) |
| `crates/hustler-*` | PC renderer, input, sound and settings code |
| `crates/larp-*` | Lower-level libraries used by Hustler |
| `docs/` | Technical notes (`PC_RENDER.md`, `PC_SYSTEM.md`) |
| `bin/` | `hustler_builder.exe` and the default AVX2 `hustler_game.dll` (full runtime files are in the release ZIPs) |
| `MAKE.cmd` | Builds `bin\hustler.exe` from your own game copy |
| `START.cmd` | Starts the game |
| `COMPILE-ALL.cmd` | Precompiles all known shader pipelines |

## Credits and licence

- **Hustler** — made by **CoinTosser**; this is a modified copy of version d137. All credit for Hustler goes to CoinTosser.
- Additional DLSS / HDR / Reflex / frame generation / F10 / Skodar work and this repackaging — **CoinToss**.
- Hustler builds on the work of upstream compatibility-layer projects and their contributors; source-file notices are kept for their authors.
- Licence: **GPL-3.0-or-later**, see `LICENSE`.
