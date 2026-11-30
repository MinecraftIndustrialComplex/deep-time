#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Fast per-worktree Rust build/test runner with shared sccache, mold linker, and nextest.
# Designed so 6-10 parallel sub-agents get 1-5s inner feedback loops with zero target/ lock contention.
set -euo pipefail

REPO_ROOT="$(git rev-parse --show-toplevel)"
WORKTREE_HASH="$(printf '%s' "$REPO_ROOT" | sha256sum | cut -c1-12)"

export SCCACHE_DIR="${SCCACHE_DIR:-/tmp/deeptime-sccache}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/deeptime-target-${WORKTREE_HASH}}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
mkdir -p "$SCCACHE_DIR" "$CARGO_TARGET_DIR"

if command -v sccache >/dev/null 2>&1; then
    export RUSTC_WRAPPER="$(command -v sccache)"
fi

if [[ "$(uname -s)" == "Linux" ]] && command -v mold >/dev/null 2>&1; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER:-cc}"
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:--C link-arg=-fuse-ld=mold}"
fi

CMD="${1:-test}"
shift || true

case "$CMD" in
    test)
        if command -v cargo-nextest >/dev/null 2>&1; then
            exec cargo nextest run "$@"
        else
            exec cargo test "$@"
        fi
        ;;
    check)
        exec cargo check "$@"
        ;;
    clippy)
        exec cargo clippy "$@" -- -D warnings
        ;;
    fmt)
        exec cargo fmt --all -- --check
        ;;
    all-crate)
        # Fast single-crate verification gate: ./scripts/fast-test.sh all-crate <pkg>
        PKG="${1:?usage: fast-test.sh all-crate <crate-name>}"
        cargo fmt --all -- --check
        cargo clippy -p "$PKG" --all-targets -- -D warnings
        if command -v cargo-nextest >/dev/null 2>&1; then
            cargo nextest run -p "$PKG"
        else
            cargo test -p "$PKG"
        fi
        ;;
    *)
        exec cargo "$CMD" "$@"
        ;;
esac
