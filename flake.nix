{
  description = "Deep Time V2 development environment (pure Rust planetary engine + studio + mic-native bridge)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    systems.url = "github:nix-systems/default";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      systems = import inputs.systems;
      perSystem = { pkgs, lib, system, ... }: let
        rustChannel = "1.98.1";
        rustTargets = [
          "x86_64-unknown-linux-gnu"
          "aarch64-unknown-linux-gnu"
          "x86_64-unknown-linux-musl"
          "aarch64-unknown-linux-musl"
          "x86_64-pc-windows-msvc"
          "aarch64-pc-windows-msvc"
          "x86_64-apple-darwin"
          "aarch64-apple-darwin"
        ];
        rust = pkgs.rust-bin.stable.${rustChannel}.default.override {
          extensions = [ "rust-src" "rustfmt" "clippy" "llvm-tools" ];
          targets = rustTargets;
        };
        cargoZigbuild = pkgs.cargo-zigbuild.override { zig = pkgs.zig_0_13; };
      in {
        _module.args.pkgs = import inputs.nixpkgs {
          inherit system;
          overlays = [ inputs.rust-overlay.overlays.default ];
        };

        devShells.default = pkgs.mkShell {
          nativeBuildInputs = [
            rust
            cargoZigbuild
            pkgs.zig_0_13
            pkgs.cargo-xwin
            pkgs.llvmPackages.clang-unwrapped
            pkgs.llvmPackages.lld
            pkgs.llvmPackages.llvm
            pkgs.mold
            pkgs.sccache
            pkgs.cargo-nextest
            pkgs.cargo-deny
            pkgs.jdk21
            pkgs.python3
            pkgs.git
            pkgs.jq
            pkgs.binutils
          ];
          env = {
            JAVA_HOME = "${pkgs.jdk21.home}";
            RUST_SRC_PATH = "${rust}/lib/rustlib/src/rust/library";
          };
        };

        checks.toolchain-channel = let
          toml = builtins.fromTOML (builtins.readFile ./rust-toolchain.toml);
        in
          assert lib.assertMsg (toml.toolchain.channel == rustChannel)
            "rust-toolchain.toml channel ${toml.toolchain.channel} != flake rustChannel ${rustChannel}";
          pkgs.runCommand "toolchain-channel-ok" { } "touch $out";
      };
    };
}
