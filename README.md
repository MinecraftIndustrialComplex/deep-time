# Deep Time V2

An engine-agnostic, research-backed planetary geology, climate, and live dynamics simulator in pure
Rust (MPL-2.0), plus standalone worldbuilding tools and a zero-copy Minecraft bridge plugin on
`mic-native`.

V1 history is archived on branch `v1-archive` and tag `v1.0-archive`.

## Architecture (Strict Three-Tier Boundary)

- **Tier 1 (`deeptime-core`, `deeptime-noddy`, `deeptime-format`, `deeptime-synth`, `deeptime-ffi`):**
  Pure Rust, pure SI units, zero Minecraft or `mic-native` dependencies. Usable from other games,
  worldbuilding studios, C/C++/Python/WASM, or GIS pipelines.
- **Tier 2 (`deeptime-cli`, `deeptime-studio`):**
  Standalone CLI (`run`, `validate`, `dynamics`, `export`) and self-contained interactive 3D globe
  and atlas exporter. Zero Minecraft dependencies.
- **Tier 3 (`deeptime-mc-plugin`):**
  Thin `mic-native` plugin (`cdylib` + `rlib`) adapting `deeptime-core` and `deeptime-synth` onto
  `mic-native`'s Foreground/Background pools, publishing lock-free C-ABI services
  (`deeptime.planet`, `deeptime.dynamics`, `deeptime.sites`), and encoding zero-copy `MNC1` tall
  chunk columns (`y = -256..1023`, 80 sections with `EmptyAir`/`SingleValue` fast-skip).

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): V2 governing physics, cubed-sphere FV numerics,
  on-demand local geomorphology synthesis, live dynamics & tracer plumes, binary format, and C FFI.
- [docs/HANDOFF.md](docs/HANDOFF.md): Specification for the out-of-scope follow-on tracks
  (Minecraft Java chunk generator / Toroidal World / Distant Horizons / `mic-accel`, MIC simulation
  integrations, and the future Inflated-Cube Spherical World & Megaproject Storage engine).

## Quickstart

```sh
nix develop -c cargo test --workspace
nix develop -c cargo run --release -p deeptime-cli -- validate --preset earthlike --myr 500
nix develop -c cargo run --release -p deeptime-cli -- dynamics --preset earthlike --days 365 --nuke-test
nix develop -c cargo run --release -p deeptime-cli -- export --preset earthlike --out target/atlas
```
