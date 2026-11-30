# Deep Time V2 Contributor Guide

- **License:** MPL-2.0 (`LICENSE`). Third-party attributions live in `NOTICE.md`.
- **Three-tier isolation:** Tier 1 (`deeptime-noddy`, `deeptime-format`, `deeptime-core`,
  `deeptime-synth`, `deeptime-ffi`) and Tier 2 (`deeptime-cli`, `deeptime-studio`) must NEVER
  import Minecraft concepts, block IDs, or `mic-native` crates. Only Tier 3 (`deeptime-mc-plugin`)
  bridges to `mic-native` and Minecraft.
- **True physical scale:** `deeptime-core` always simulates at true planetary radius in SI units
  (meters, seconds, Pascals, Kelvin, kg/m^3). Game-scale coordinate projection and vertical relief
  amplification belong solely in `deeptime-synth` and Tier 3 adapters.
- **Data-driven geology:** Rock classes, planetary clocks, mineral systems, and coupled fantasy
  fields are loaded from JSON/data (`data/earthlike/`), never hardcoded to Earth or Minecraft.
- **No private thread pools in Tier 3:** `deeptime-core` accepts a generic `Executor` trait; Tier 1
  defaults to Rayon, while `deeptime-mc-plugin` routes all parallel work through `mic-native`'s
  Foreground and Background pools.
- **Verification:** Always run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, and `cargo deny check licenses bans` through `nix develop`.
