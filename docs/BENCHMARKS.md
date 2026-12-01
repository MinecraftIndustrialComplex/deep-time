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

## Provisional Empirical Budgets (D-05, Subject to Wave 3 Coupled Re-Measurement)

Based on Baseline 1 scaling:
- **Fast dev tier (`N=32`, 6,144 cells):** Peak RSS `< 128 MB`; target `< 20 ms/step` coupled (once flexure churn is fixed).
- **Standard tier (`N=64` to `N=128`, 24,576 to 98,304 cells):** Peak RSS `< 1 GiB` at `N=128`; target `< 150 ms/step` at `N=64`, `< 600 ms/step` at `N=128`.
- **Offline mega-world tier (`N=256` to `N=512`, 393,216 to 1,572,864 cells):** Peak RSS `~1.5 to 6 GiB`; checkpointed 30m to 8h offline bake budget with explicit `--compute gpu` (`wgpu` Tier 1/2) evaluated in M7.
- **Live overlay (`N_d=32`):** `< 5 ms/day`, `< 50 KB` Orbis GPU cubemap (`30,824 B` measured).
