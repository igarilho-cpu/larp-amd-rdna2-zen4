# larp — AMD RDNA 2 (8 GB VRAM) + Zen 4 Edition

> **Source-only, GPL-3.0-or-later.** This repository contains **NO game files, code, keys, saves, or proprietary DLLs**. You must supply your own legally owned Xbox Series title files and official AMD/Microsoft runtime DLLs.

An AMD Radeon **RDNA 2 (8 GB VRAM)** + **AMD Ryzen Zen 4 (AVX-512)** tuned build based on the official [`larpcity/larp`](https://github.com/larpcity/larp) **`release/amd-v1.3.1`** branch — preserving **100% of all 8 AMD Radeon workarounds** and **0% shader cache invalidation** (`larp-shader` is untouched).

---

## Key Optimizations (on top of `release/amd-v1.3.1`)

### 1. 8 GB VRAM & Zero-Spill Memory Management
- **5-Pool Size-Segregated D3D12MA Texture Allocator** (`crates/larp-gpu/d3d12ma/shim.cpp`, `texheap.rs`): separates tiny 4 KiB-aligned, medium, large, xlarge, and RT/DS textures with `LARP_TEX_BLOCK_MB=16` (4 / 8 / 8 / 16 / 16 MiB slabs on 8 GB GPUs).
- **32 MB Placed-Buffer Heaps (`LARP_HEAP_MB=32`)** (`crates/larp-gpu/src/heaps.rs`): reduces buffer slab size from 128 MiB → 32 MiB on `< 10 GiB` GPUs to eliminate stranded VRAM fragmentation holes.
- **Overbudget Empty-Heap Reclaim (`LARP_OVERBUDGET_RECLAIM=1`)** (`heaps.rs` + `host.rs`): immediately returns empty buffer-pool spare heaps every 5 s whenever VRAM nears/exceeds the DXGI budget.
- **Normal-Priority GPU Reaper (`LARP_REAPER_NORMAL_PRIORITY=1`, PR `#5007`)**: ensures retired VRAM resources are released without starving behind worker threads.

### 2. Sharp FSR Textures & Smooth Camera/Aiming (Vendor-Neutral Ports from VODKA 0.6.3)
- **FSR/Upscaler MIP LOD Bias (`LARP_MIP_BIAS=auto-soft`)** (`crates/larp-gpu/src/mip_bias.rs`): applies the official AMD FSR `log2(render / display)` sampler LOD bias for noticeably sharper textures at **0 MB extra VRAM**.
- **DirectStorage Zlib Inflate Cache** (`crates/larp-hle/src/modules/dstorage/inflate_cache.rs`): 16-shard RAM cache for recently decompressed zlib blocks — eliminates camera-zoom/aiming streaming hitches on 32 GB RAM PCs.
- **Cull-First Pipeline Protection (`LARP_CULL_FIRST=1`)** (`crates/larp-gpu/src/cullfirst.rs`): prevents depth-pyramid/meshlet culling pipelines from being skipped (no flickering/popping trees or objects).

### 3. Frame Pacing, Audio, and Optional Safe RDNA 2 `LARP_RT=off`
- **Non-Blocking Pipeline Wait (PR `#4154`)** (`crates/larp-gpu/src/pipeline/make.rs`): drawing thread waits on background worker instead of stalling inline to compile non-lasting graphics pipelines.
- **Windows MMCSS `"Pro Audio"` Sound Threads (`LARP_SOUND_THREADS=1`, PR `#2022`)** (`crates/larp-hle/src/modules/audio.rs`, `apu.rs`, `waits.rs`): eliminates audio crackling under heavy CPU load.
- **Safe RDNA 2 `LARP_RT=off`** (`crates/larp-gpu/src/rt.rs`): keeps **Hardware Ray Tracing ON by default** (`LARP_RT=hardware`), while adding the 1-unreachable-dummy-instance TLAS fix so optional `LARP_RT=off` never hangs RDNA 2 GPUs with `0x887A0006`.

### 4. Native Zen 4 CPU + AVX-512 Build
- **AVX-512 4×16 Texture Detiler/Tiler** (`crates/larp-formats/src/texture.rs`): +15% to +41% faster CPU texture detiling/tiling on AVX-512 CPUs (with automatic scalar fallback on non-AVX-512 CPUs).
- Compiled with `RUSTFLAGS="-C target-cpu=znver4"`, **Fat LTO**, `codegen-units = 1`, and MSVC `/O2 /arch:AVX512`.

---

## Measured Results (RX 6650 XT 8 GB + Ryzen 5 7600X + 32 GB DDR5-6000 + Win 11, 1080p, RT ON, FSR 4)
- **Shared System RAM spill (PCIe 4.0 x8):** cut nearly in half from **1,040–1,190 MB → 549–612 MB**
- **Dedicated VRAM usage (with RT ON):** **6,327–6,450 MB** (500–600 MB headroom under Windows' 6,931 MB budget)
- **Streamed memory refusals:** reduced by **98%** with `stream_budget = 3000`
- **Stability:** 0 crashes / 0 AMD driver timeouts (`0x887A0006`), **0% shader cache invalidation**

---

## Building from Source (Windows + MSVC 2022 + Rust 1.98.1 + Windows SDK DXC)

```cmd
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
set "DXC=C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe"
set "RUSTFLAGS=-C target-cpu=znver4"
set "CFLAGS=/O2 /arch:AVX512"
set "CXXFLAGS=/O2 /arch:AVX512"
cargo build --release --locked -p larp --bin larp
```
*(For non-Zen 4 CPUs, replace `-C target-cpu=znver4` with `-C target-cpu=x86-64-v3` and remove `/arch:AVX512`.)*

---

## Credits & License (GPL-3.0-or-later)
- **[`larpcity/larp`](https://github.com/larpcity/larp)** (`release/amd-v1.3.1` + PRs `#4154`, `#5007`, `#2022`)
- **[`skuza-oss/vodka`](https://github.com/skuza-oss/vodka)** (`v0.6.3`: `dstorage/inflate_cache.rs`, `mip_bias.rs`, `cullfirst.rs`)
- **[`TrinityForever15/larp-amd-rdna2`](https://github.com/TrinityForever15/larp-amd-rdna2)** (`LARP_HEAP_MB`, `LARP_OVERBUDGET_RECLAIM`, RDNA 2 `LARP_RT=off` 1-dummy-instance TLAS fix)
