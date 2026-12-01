#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Launch Minecraft 1.21.1 with Orbis streaming a live Deep Time V2 planet archive.
#
# Usage:
#   scripts/play-orbis-deeptime.sh [options]
#
# Options:
#   --world <name-or-path>   Persisted world name under mods/deep-time/worlds/
#                            (default: earth-250myr) or path to any .dtplanet /
#                            Deep Time run dir or load.json.
#   --server                 Start dedicated NeoForge server (./gradlew runServer)
#                            instead of the graphical client (./gradlew runClient).
#   --with-create            Include Create 6.0.10 in the NeoForge run mods folder.
#   --rebuild                Rebuild libdeeptime_mc_plugin.so and liborbis_mc_plugin.so.
#   --list                   List persisted ready-to-play worlds and exit.
#   -h, --help               Show this help.
set -euo pipefail

DEEPTIME_ROOT="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
ORBIS_ROOT="$(cd "${DEEPTIME_ROOT}/../orbis" && pwd)"
WORLDS_DIR="${DEEPTIME_ROOT}/worlds"
NATIVE_CACHE="${WORLDS_DIR}/.native"

WORLD_ARG="earth-250myr"
MODE="client"
WITH_CREATE=0
REBUILD=0
LIST_ONLY=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --world)
            WORLD_ARG="${2:?--world requires a name or path}"
            shift 2
            ;;
        --server)
            MODE="server"
            shift
            ;;
        --with-create)
            WITH_CREATE=1
            shift
            ;;
        --rebuild)
            REBUILD=1
            shift
            ;;
        --list)
            LIST_ONLY=1
            shift
            ;;
        -h|--help)
            sed -n '3,19p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
done

if [[ "$LIST_ONLY" -eq 1 ]]; then
    echo "Ready-to-play Deep Time worlds in ${WORLDS_DIR}:"
    if [[ -d "$WORLDS_DIR" ]]; then
        for d in "${WORLDS_DIR}"/*; do
            [[ -d "$d" && -f "${d}/manifest.json" ]] || continue
            name="$(basename "$d")"
            epoch="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("epoch","?"))' "${d}/manifest.json" 2>/dev/null || echo "?")"
            printf "  %-24s (epoch %s)  %s\n" "$name" "$epoch" "$d"
        done
    else
        echo "  (none yet)"
    fi
    exit 0
fi

# Resolve planet path: explicit path, or named world under mods/deep-time/worlds/.
if [[ -e "$WORLD_ARG" ]]; then
    PLANET_PATH="$(realpath "$WORLD_ARG")"
elif [[ -f "${WORLDS_DIR}/${WORLD_ARG}/orbis-load.json" ]]; then
    PLANET_PATH="$(realpath "${WORLDS_DIR}/${WORLD_ARG}/orbis-load.json")"
elif [[ -d "${WORLDS_DIR}/${WORLD_ARG}" && -f "${WORLDS_DIR}/${WORLD_ARG}/manifest.json" ]]; then
    PLANET_PATH="$(realpath "${WORLDS_DIR}/${WORLD_ARG}")"
else
    echo "Deep Time world not found: ${WORLD_ARG}" >&2
    echo "Run '$0 --list' to see persisted worlds under ${WORLDS_DIR}." >&2
    exit 1
fi

mkdir -p "$NATIVE_CACHE"
DT_LIB="${ORBIS_DEEPTIME_LIBRARY:-${NATIVE_CACHE}/libdeeptime_mc_plugin.so}"
ORBIS_LIB="${ORBIS_NATIVE_LIBRARY:-${NATIVE_CACHE}/liborbis_mc_plugin.so}"

if [[ "$REBUILD" -eq 1 || ! -f "$DT_LIB" ]]; then
    echo "== Building libdeeptime_mc_plugin.so (release)..."
    nix develop "$DEEPTIME_ROOT" -c bash -c \
        "cd '${DEEPTIME_ROOT}' && CARGO_TARGET_DIR=/tmp/dt-mc-plugin-target cargo build --release -p deeptime-mc-plugin"
    cp /tmp/dt-mc-plugin-target/release/libdeeptime_mc_plugin.so "$DT_LIB"
fi

if [[ "$REBUILD" -eq 1 || ! -f "$ORBIS_LIB" ]]; then
    echo "== Building liborbis_mc_plugin.so (release)..."
    nix develop "$ORBIS_ROOT" -c bash -c \
        "cd '${ORBIS_ROOT}' && CARGO_TARGET_DIR=/tmp/orbis-mc-plugin-target cargo build --release -p orbis-mc-plugin"
    cp /tmp/orbis-mc-plugin-target/release/liborbis_mc_plugin.so "$ORBIS_LIB"
fi

GRADLE_TASK="runClient"
if [[ "$MODE" == "server" ]]; then
    GRADLE_TASK="runServer"
fi

GRADLE_ARGS=(
    "$GRADLE_TASK"
    "-Dorbis.bridge=native"
    "-Dorbis.native.library=${ORBIS_LIB}"
    "-Dorbis.deeptime.library=${DT_LIB}"
    "-Dorbis.deeptime.planet=${PLANET_PATH}"
)
if [[ "$WITH_CREATE" -eq 1 ]]; then
    GRADLE_ARGS+=("-PwithCreate")
fi

echo "================================================================"
echo " Orbis + Deep Time V2 Launcher (${MODE})"
echo "   Planet:  ${PLANET_PATH}"
echo "   Orbis:   ${ORBIS_LIB}"
echo "   DT lib:  ${DT_LIB}"
echo "   Create:  $([[ "$WITH_CREATE" -eq 1 ]] && echo enabled || echo disabled)"
echo "----------------------------------------------------------------"
if [[ "$MODE" == "client" ]]; then
    echo " In Minecraft:"
    echo "   1. Singleplayer -> Create New World -> World tab"
    echo "   2. World Type -> Orbis Spherical Planet -> Create New World"
    echo "   3. Run /orbis debug deeptime status (or press F3) to inspect"
fi
echo "================================================================"

cd "${ORBIS_ROOT}/neoforge"
exec nix develop "$ORBIS_ROOT" -c ./gradlew "${GRADLE_ARGS[@]}"
