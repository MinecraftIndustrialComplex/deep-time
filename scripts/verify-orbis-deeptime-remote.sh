#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# End-to-end Orbis + Deep Time V2 verification on XiaServer (no heavy laptop CPU):
#   1. Syncs deep-time, orbis, mic-native, and a real evolved Deep Time world archive to XiaServer.
#   2. Builds release libdeeptime_mc_plugin.so and liborbis_mc_plugin.so on XiaServer.
#   3. Runs NeoForge JUnit tests (OrbisDeepTimeWorldgenTest, OrbisChunkGeneratorTest,
#      OrbisPlanetSpawnTest, NativeOrbisWave3BridgeTest) against the live libraries and planet.
#   4. Optionally (--ingame) runs the real graphical Minecraft 1.21.1 client under Xvfb with
#      Orbis streaming the Deep Time planet and downloads screenshots + report.json.
#   5. Copies the built release .so libraries back to mods/deep-time/worlds/.native/ so
#      scripts/play-orbis-deeptime.sh starts immediately on the laptop.
set -euo pipefail

DEEPTIME_ROOT="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
ORBIS_ROOT="$(cd "${DEEPTIME_ROOT}/../orbis" && pwd)"
MIC_NATIVE_ROOT="$(cd "${DEEPTIME_ROOT}/../mic-native" && pwd)"

REMOTE_HOST="${ORBIS_REMOTE_HOST:-xiaserver}"
REMOTE_BASE="${ORBIS_REMOTE_DIR:-/tmp/orbis-deeptime-verify}"
PLANET_LOCAL="${1:-${DEEPTIME_ROOT}/worlds/earth-250myr}"
RUN_INGAME="${ORBIS_DEEPTIME_INGAME:-0}"
MEDIA_OUT="${ORBIS_DEEPTIME_MEDIA_DIR:-/tmp/orbis-deeptime-ingame-media}"

if [[ ! -f "${PLANET_LOCAL}/manifest.json" && "${PLANET_LOCAL##*.}" != "json" ]]; then
    echo "Planet archive or load.json not found: ${PLANET_LOCAL}" >&2
    exit 1
fi

SSH_CMD=(ssh)
if [[ -e "${HOME}/.ssh/config" ]] && ! ssh -o BatchMode=yes -o ConnectTimeout=5 "$REMOTE_HOST" true 2>/dev/null; then
    SSH_CFG_TMP="$(mktemp /tmp/dt-orbis-ssh.XXXXXX)"
    cp -L "${HOME}/.ssh/config" "$SSH_CFG_TMP"
    chmod 600 "$SSH_CFG_TMP"
    SSH_CMD=(ssh -F "$SSH_CFG_TMP")
    export RSYNC_RSH="ssh -F ${SSH_CFG_TMP}"
    trap 'rm -f "$SSH_CFG_TMP"' EXIT
fi

REMOTE_DT="${REMOTE_BASE}/deep-time"
REMOTE_ORBIS="${REMOTE_BASE}/orbis"
REMOTE_MIC_NATIVE="${REMOTE_BASE}/mic-native"
REMOTE_PLANET="${REMOTE_BASE}/planet"

echo "== Syncing deep-time, orbis, mic-native and planet -> ${REMOTE_HOST}:${REMOTE_BASE}"
"${SSH_CMD[@]}" "$REMOTE_HOST" "mkdir -p '${REMOTE_DT}' '${REMOTE_ORBIS}' '${REMOTE_MIC_NATIVE}' '${REMOTE_PLANET}' /tmp/orbis-remote-sccache /tmp/orbis-gradle-home"

rsync -az --delete \
    --exclude 'target/' --exclude '.git/' --exclude 'worlds/' \
    --exclude 'neoforge/build/' --exclude 'neoforge/.gradle/' \
    "${DEEPTIME_ROOT}/" "${REMOTE_HOST}:${REMOTE_DT}/"

rsync -az --delete \
    --exclude 'target/' --exclude '.git/' \
    --exclude 'neoforge/build/' --exclude 'neoforge/.gradle/' \
    --exclude 'neoforge/run/' --exclude 'neoforge/run-gametest/' --exclude 'neoforge/run-ingame/' \
    "${ORBIS_ROOT}/" "${REMOTE_HOST}:${REMOTE_ORBIS}/"

rsync -az --delete --exclude 'target/' --exclude '.git/' --exclude 'neoforge/build/' \
    "${MIC_NATIVE_ROOT}/" "${REMOTE_HOST}:${REMOTE_MIC_NATIVE}/"

if [[ -d "$PLANET_LOCAL" ]]; then
    rsync -az --delete --exclude '.writer.lock' "${PLANET_LOCAL}/" "${REMOTE_HOST}:${REMOTE_PLANET}/"
    REMOTE_PLANET_ARG="${REMOTE_PLANET}"
else
    PLANET_DIR="$(dirname "$PLANET_LOCAL")"
    PLANET_BASE="$(basename "$PLANET_LOCAL")"
    rsync -az --delete --exclude '.writer.lock' "${PLANET_DIR}/" "${REMOTE_HOST}:${REMOTE_PLANET}/"
    REMOTE_PLANET_ARG="${REMOTE_PLANET}/${PLANET_BASE}"
fi

REMOTE_SCRIPT="${REMOTE_BASE}/run-verify.sh"
"${SSH_CMD[@]}" "$REMOTE_HOST" "cat > '${REMOTE_SCRIPT}'" <<'REMOTE'
set -euo pipefail
REMOTE_BASE="$1"
REMOTE_PLANET_ARG="$2"
RUN_INGAME="$3"
REMOTE_DT="${REMOTE_BASE}/deep-time"
REMOTE_ORBIS="${REMOTE_BASE}/orbis"
export GRADLE_USER_HOME=/tmp/orbis-gradle-home
export RUSTC_WRAPPER=sccache
export SCCACHE_DIR=/tmp/orbis-remote-sccache

echo "== [1/3] Building release libdeeptime_mc_plugin.so on XiaServer"
nix develop "$REMOTE_DT" -c bash -c \
    "cd '${REMOTE_DT}' && CARGO_BUILD_JOBS=8 CARGO_TARGET_DIR=/tmp/dt-remote-mc-target cargo build --release -p deeptime-mc-plugin"
DT_LIB="/tmp/dt-remote-mc-target/release/libdeeptime_mc_plugin.so"
test -f "$DT_LIB"

echo "== [2/3] Building release liborbis_mc_plugin.so on XiaServer"
nix develop "$REMOTE_ORBIS" -c bash -c \
    "cd '${REMOTE_ORBIS}' && CARGO_BUILD_JOBS=8 CARGO_TARGET_DIR=/tmp/orbis-remote-dt-target cargo build --release -p orbis-mc-plugin"
ORBIS_LIB="/tmp/orbis-remote-dt-target/release/liborbis_mc_plugin.so"
test -f "$ORBIS_LIB"

# If planet arg is a load.json with a local archive path, rewrite archive path to remote dir.
if [[ "${REMOTE_PLANET_ARG##*.}" == "json" ]]; then
    python3 - "${REMOTE_PLANET_ARG}" "${REMOTE_BASE}/planet" <<'PY'
import json, sys
p, d = sys.argv[1], sys.argv[2]
data = json.load(open(p))
data["archive"] = d
json.dump(data, open(p, "w"), indent=2)
PY
fi

echo "== [3/3] Running live Orbis + Deep Time NeoForge JUnit suite"
cd "${REMOTE_ORBIS}/neoforge"
flock -w 1800 /tmp/orbis-gradle-dt.lock \
    nix develop "$REMOTE_ORBIS" -c ./gradlew test --no-daemon --console=plain \
        --tests "com.minecraftindustrialcomplex.orbis.world.OrbisDeepTimeWorldgenTest" \
        --tests "com.minecraftindustrialcomplex.orbis.world.OrbisChunkGeneratorTest" \
        --tests "com.minecraftindustrialcomplex.orbis.world.OrbisPlanetSpawnTest" \
        --tests "com.minecraftindustrialcomplex.orbis.world.NativeOrbisWave3BridgeTest.attachDeepTimePluginStreamsRealGeology" \
        "-Dorbis.native.library=${ORBIS_LIB}" \
        "-Dorbis.deeptime.library=${DT_LIB}" \
        "-Dorbis.deeptime.planet=${REMOTE_PLANET_ARG}"

if [[ "$RUN_INGAME" == "1" ]]; then
    echo "== [4/4] Running live graphical Minecraft 1.21.1 client with Deep Time planet under Xvfb"
    RUN="${REMOTE_ORBIS}/neoforge/run-ingame"
    OUT="${RUN}/orbis-ingame"
    out() { nix build --no-link --print-out-paths "nixpkgs#$1" | head -1; }
    MESA="$(out mesa.out)"
    LIBGLVND="$(out libGL.out)"
    LD="${MESA}/lib:${LIBGLVND}/lib"
    for p in xorg.libX11 xorg.libXext xorg.libXcursor xorg.libXrandr xorg.libXxf86vm xorg.libXi xorg.libXinerama \
             xorg.libXrender xorg.libXfixes libxkbcommon alsa-lib libpulseaudio flite.lib; do
        LD="${LD}:$(out "${p}")/lib"
    done
    XVFB="$(out xorg.xvfb.out)/bin/Xvfb"
    rm -rf "${RUN}/saves" "${OUT}" "${RUN}/screenshots" "${RUN}/logs" "${RUN}/runClient.log" "${RUN}/xvfb.log"
    mkdir -p "$RUN"
    export LD_LIBRARY_PATH="${LD}${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
    export LIBGL_DRIVERS_PATH="${MESA}/lib/dri"
    export __GLX_VENDOR_LIBRARY_NAME=mesa
    export LIBGL_ALWAYS_SOFTWARE=1
    export GALLIUM_DRIVER=llvmpipe
    N=104
    while [[ -e "/tmp/.X11-unix/X${N}" || -e "/tmp/.X${N}-lock" ]]; do N=$((N + 1)); done
    "$XVFB" ":${N}" -screen 0 1280x720x24 +extension GLX +render -noreset >"${RUN}/xvfb.log" 2>&1 &
    XPID=$!
    trap 'kill "$XPID" 2>/dev/null || true' EXIT
    sleep 2
    export DISPLAY=":${N}"
    set +e
    flock /tmp/orbis-ingame-client.lock timeout --kill-after=60 25m \
        nix develop "$REMOTE_ORBIS" -c ./gradlew runClient --no-daemon --console=plain \
            -Dorbis.ingame.demo=true -Dorbis.bridge=native \
            "-Dorbis.native.library=${ORBIS_LIB}" \
            "-Dorbis.deeptime.library=${DT_LIB}" \
            "-Dorbis.deeptime.planet=${REMOTE_PLANET_ARG}" \
            -Dorbis.world.restoreSectionsPerTick=1 </dev/null >"${RUN}/runClient.log" 2>&1
    STATUS=$?
    set -e
    echo "runClient exit ${STATUS}"
    tail -n 15 "${RUN}/runClient.log" || true
    test -f "${OUT}/report.json"
    cat "${OUT}/report.json"
fi
REMOTE

"${SSH_CMD[@]}" "$REMOTE_HOST" "bash '${REMOTE_SCRIPT}' '${REMOTE_BASE}' '${REMOTE_PLANET_ARG}' '${RUN_INGAME}'" </dev/null

echo "== Pulling built release .so libraries back to ${DEEPTIME_ROOT}/worlds/.native/"
mkdir -p "${DEEPTIME_ROOT}/worlds/.native"
rsync -az "${REMOTE_HOST}:/tmp/dt-remote-mc-target/release/libdeeptime_mc_plugin.so" \
    "${REMOTE_HOST}:/tmp/orbis-remote-dt-target/release/liborbis_mc_plugin.so" \
    "${DEEPTIME_ROOT}/worlds/.native/"

if [[ "$RUN_INGAME" == "1" ]]; then
    mkdir -p "$MEDIA_OUT"
    rsync -az --include '*.png' --include 'report.json' --exclude '*' \
        "${REMOTE_HOST}:${REMOTE_ORBIS}/neoforge/run-ingame/orbis-ingame/" "$MEDIA_OUT/"
    ls -la "$MEDIA_OUT"
fi
echo "== Verified Orbis + Deep Time integration cleanly!"
