<!-- SPDX-License-Identifier: MPL-2.0 -->
# Deep Time V2 Empirical Benchmark Ledger (D-05)

Per Founder Decision **D-05**, wall-time and memory budgets are established empirically from measured benchmark runs on `XiaServer` (12-core Linux host, 31 GiB RAM) rather than guesses. All numbers below are measured using `cargo run --release -p deeptime-cli -- v3 bench --face-res <N> --json` (`schema: deeptime-bench-v1`, counting global allocator + `/proc/self/status` `VmRSS`/`VmHWM`).

---

## Baseline 1: M0a/M0b Reference (`03748eed5`, 2026-11-30 PT)

Measured on `XiaServer` via `./scripts/remote-bench.sh` (release profile, `lto = "thin"`, `rustc 1.98.1`, pre-Wave-2 `deeptime-synth` without BVH/`ChunkGeologyProgram`).

| Stage | `N=32` (6,144 cells) | `N=64` (24,576 cells) | `N=128` (98,304 cells) | Notes |
|---|---:|---:|---:|---|
| `kernel.mesh_build` | 5.19 ms | 21.81 ms | 87.10 ms | Scales linearly with cell count; 38.1 MB peak at `N=128` |
| `kernel.spd_laplacian` | 5.02 ms | 21.18 ms | 81.40 ms | `symmetry_defect = 0.0` at all `N` |
| `kernel.spd_viscous_sheet` | 21.39 ms | 83.02 ms | 308.56 ms | `dim = 196,608`, `nnz = 3,538,848` at `N=128`; `symmetry_defect = 0.0` |
| `kernel.spd_bending` | 31.31 ms | 110.60 ms | 428.81 ms | `dim = 98,304`, `nnz = 2,457,432` at `N=128`; `symmetry_defect = 0.0` |
| `kernel.flexure_deflection_solve` | 111.48 ms (4 it) | 525.35 ms (7 it) | 2,341.35 ms (15 it) | `rel_residual <= 3.4e-11`; **8.43 GB total churn allocs at `N=128` (optimization target in Wave 3)** |
| `kernel.engine2_transport` (50 steps) | 13.45 ms | 36.23 ms | 162.23 ms | `mass_drift_rel <= 3.14e-15`, `max_flux_closure_rel = 0.0` |
| `runtime.carrier_advection` (10 steps) | 33.46 ms | 115.90 ms | 406.32 ms | `rock_volume_drift_rel = 0.0` |
| `live.step_1_day` (`N_d=32`) | 1.41 ms | 1.50 ms | 1.08 ms | 245 KB snapshot; 0.18 to 0.30 ms for 30,824-byte Orbis GPU cubemap |
| `synth.64k.compile_chunk_sections` (80 sec) | 11.96 ms | 12.53 ms | 10.29 ms | Pre-BVH baseline (`51 empty / 17 single / 12 mixed`) |
| `synth.2m.compile_chunk_sections` (191 sec) | 119.73 ms | 115.96 ms | 103.30 ms | Pre-BVH baseline (`51 empty / 127 single / 13 mixed`; Gate #6 target after Wave 2-8) |
| `synth.2m.query_surface_bounds` | 3.42 ms | 2.71 ms | 2.04 ms | Supercruise height query |
| **Total wall (`v3 bench`)** | **400.8 ms** | **1,091.8 ms** | **3,965.3 ms** | |
| **Peak process RSS (`VmHWM`)** | **20.3 MB** | **66.2 MB** | **257.9 MB** | Clean `4x` memory scaling per `2x` `N` (~1.0 GB projected at `N=256`, ~4.1 GB at `N=512`) |

### Immediate Bottlenecks Identified by Baseline 1
1. **`kernel.flexure_deflection_solve` allocation churn:** `alloc_total_bytes` reached `209 MB` (`N=32`), `1.33 GB` (`N=64`), and `8.43 GB` (`N=128`) over only `4`, `7`, and `15` PCG iterations. Eliminating per-iteration heap allocations inside the preconditioner/matvec and wiring `deeptime-runtime::Executor` is a high-leverage Wave 3 win.
2. **`synth.2m.compile_chunk_sections` voxel sweep:** At `191` sections, `127` sections are uniform `SingleValue` mantle/core and `51` are `Empty`, yet the M0a reference evaluator looped over all `191 * 4096` voxels (~103 to 120 ms). Wave 2-8 (`ChunkGeologyProgram` + hierarchical BVH + section short-circuiting) targets a dramatic speedup here while preserving bit-exact identity against the reference evaluator (Gate #6).

---

## Baseline 2: Post-Wave-3 Optimization & `N=256` (`de654b2d7`, 2026-11-30 PT)

Measured on `XiaServer` via `./scripts/remote-bench.sh` after landing `W3-1` (Gustavson SPA `matmul`, flat smoothed prolongation, zero-alloc V-cycle) and `W3-4` + `Opus Cleanup 2` (cached `FaceSpatialBvh`, compiled `ChunkGeologyProgram`, exact `Empty`/`SingleValue` section shortcuts, and `query_surface_bounds` chart shortcut).

| Stage | `N=32` (6,144 cells) | `N=64` (24,576 cells) | `N=128` (98,304 cells) | `N=256` (393,216 cells) | Speedup vs Baseline 1 (`N=128`) |
|---|---:|---:|---:|---:|---:|
| `kernel.mesh_build` | 4.67 ms | 19.33 ms | 77.26 ms | 324.97 ms | 1.13x |
| `kernel.spd_laplacian` | 4.08 ms | 16.63 ms | 66.24 ms | 263.80 ms | 1.23x |
| `kernel.spd_viscous_sheet` | 16.47 ms | 66.74 ms | 261.84 ms | 1,050.56 ms | 1.18x |
| `kernel.spd_bending` | 15.82 ms | 65.57 ms | 259.51 ms | 1,066.46 ms | **1.65x** (8.3x less alloc churn) |
| `kernel.flexure_deflection_solve` | 47.36 ms (4 it) | 179.49 ms (7 it) | 885.40 ms (15 it) | 4,784.04 ms (31 it) | **2.64x** (**22.3x less alloc churn**: 8.43 GB -> 378.7 MB) |
| `kernel.engine2_transport` (50 steps) | 7.27 ms | 28.41 ms | 149.09 ms | 645.74 ms | 1.09x (`mass_drift <= 1.65e-14`) |
| `runtime.carrier_advection` (10 steps) | 22.27 ms | 92.14 ms | 420.68 ms | 1,916.96 ms | 0.97x (`rock_volume_drift = 0.0`) |
| `live.step_1_day` (`N_d=32`) | 1.12 ms | 1.13 ms | 1.12 ms | 1.61 ms | 1.0x (30,824 B cubemap in 0.28 ms) |
| `synth.64k.compile_chunk_sections` (80 sec) | 3.22 ms | 2.96 ms | 2.96 ms | 2.96 ms | **3.48x to 4.23x** |
| `synth.2m.compile_chunk_sections` (191 sec) | 3.70 ms | 3.66 ms | 3.67 ms | 3.69 ms | **28.1x to 32.5x** |
| `synth.2m.query_surface_bounds` | 0.002 ms | 0.002 ms | 0.002 ms | 0.002 ms | **~1,000x** (2.4 us) |
| **Total wall (`v3 bench`)** | **156.1 ms** | **506.5 ms** | **2,158.3 ms** | **10,092.5 ms** | **1.84x (`N=128`), 2.57x (`N=32`)** |
| **Peak process RSS (`VmHWM`)** | **17.6 MB** | **59.7 MB** | **190.5 MB** | **716.5 MB** | **26% lower RSS at `N=128`** |

All deflection values (`4.482285262913879 m` at `N=128`), symmetry defects (`0.0`), and conservation residuals (`<= 1.65e-14`) remained bit-identical across Baseline 1 and Baseline 2.

---

## Provisional Empirical Budgets (D-05, Updated from Baseline 2)

Based on Baseline 2 scaling (now empirically measured up to `N=256`, 393,216 cells):
- **Fast dev tier (`N=32`, 6,144 cells):** Peak RSS `~18 MB` (budget `< 128 MB`); full kernel + advection + synth bench `156 ms`.
- **Standard tier (`N=64` to `N=128`, 24,576 to 98,304 cells):** Peak RSS `60 MB` (`N=64`) to `191 MB` (`N=128`) (budget `< 1 GiB`).
- **Offline mega-world tier (`N=256` to `N=512`, 393,216 to 1,572,864 cells):** Measured `N=256` peak RSS `717 MB` (`~2.9 GiB` projected at `N=512`); well inside XiaServer's 31 GiB RAM and checkpointed 30m to 8h offline bake budget.
- **2M+ Orbis chunk synthesis (191 sections):** Measured **`3.67 ms` per chunk** (28x to 32x faster than M0a baseline) and **`2.4 us`** supercruise `query_surface_bounds`.
- **Live overlay (`N_d=32`):** `1.1 to 1.6 ms/day`, `30,824 B` Orbis GPU cubemap (`< 50 KB` budget).
