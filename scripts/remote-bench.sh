#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Offload heavy Tier 2/3 benchmarks, 500 Myr ensembles, and N=128/256/512 bakes to XiaServer.
set -euo pipefail

REMOTE_HOST="${DEEPTIME_REMOTE_HOST:-xiaserver}"
REMOTE_BASE="${DEEPTIME_REMOTE_DIR:-/tmp/deeptime-remote-bench}"
REPO_ROOT="$(git rev-parse --show-toplevel)"
MIC_NATIVE_ROOT="$(cd "$REPO_ROOT/../mic-native" && pwd)"

echo "[remote-bench] Syncing deep-time and mic-native to ${REMOTE_HOST}:${REMOTE_BASE} ..."
ssh "$REMOTE_HOST" "mkdir -p '${REMOTE_BASE}/deep-time' '${REMOTE_BASE}/mic-native'"
rsync -az --delete \
    --exclude 'target/' \
    --exclude '.git/' \
    "$REPO_ROOT/" "${REMOTE_HOST}:${REMOTE_BASE}/deep-time/"
rsync -az --delete \
    --exclude 'target/' \
    --exclude '.git/' \
    --exclude 'build/' \
    "$MIC_NATIVE_ROOT/" "${REMOTE_HOST}:${REMOTE_BASE}/mic-native/"

REMOTE_CMD="${*:-cargo test --workspace --release}"
echo "[remote-bench] Running on ${REMOTE_HOST}: ${REMOTE_CMD}"
ssh "$REMOTE_HOST" "cd '${REMOTE_BASE}/deep-time' && nix develop -c bash -lc '${REMOTE_CMD}'"
