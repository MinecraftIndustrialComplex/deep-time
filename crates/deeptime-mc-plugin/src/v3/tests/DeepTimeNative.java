// SPDX-License-Identifier: MPL-2.0
package com.minecraftindustrialcomplex.deeptime;

import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

/** JNI client exercised against the cdylib built alongside the nextest binary. */
public final class DeepTimeNative {
    static native long nativeCreateRegistry(long maxBytes);
    static native int nativeCloseRegistry(long registry);
    static native long nativeRegisterPlanet(long registry, String save, String dimension, long generation, String config);
    static native int nativeUnloadPlanet(long registry, String save, String dimension, long generation);
    static native int nativeAdvanceOverlay(long registry, String save, String dimension, long generation,
            long timekeeper, long expectedDay, int days);
    static native int nativeSetRegistries(long registry, String save, String dimension, long generation,
            long paletteGeneration, ByteBuffer blocks, int blockBytes, ByteBuffer biomes, int biomeBytes, String bindings);
    static native int nativeFillChunkColumn(long registry, String save, String dimension, long generation,
            long paletteGeneration, long cx, long cz, ByteBuffer output);
    static native int nativeQuerySurfaceBounds(long registry, String save, String dimension, long generation,
            int face, double u0, double u1, double v0, double v1, float[] bounds);
    static native int nativeExportOverlayCubemap(long registry, String save, String dimension, long generation, ByteBuffer output);

    private static void check(boolean ok, String context) {
        if (!ok) throw new AssertionError(context);
    }

    private static ByteBuffer direct(Path path) throws Exception {
        byte[] bytes = Files.readAllBytes(path);
        return ByteBuffer.allocateDirect(bytes.length).put(bytes).flip();
    }

    public static void main(String[] args) throws Exception {
        System.load(args[0]);
        Path dir = Path.of(args[1]);
        long h = nativeCreateRegistry(32L << 20);
        check(h > 0, "create registry");
        ByteBuffer out = ByteBuffer.allocateDirect(512 << 10);
        try {
            long owner = nativeRegisterPlanet(h, "codec", "orbis", 1, Files.readString(dir.resolve("load.json")));
            check(owner > 0, "register failed: " + owner);
            check(nativeAdvanceOverlay(h, "codec", "orbis", 1, owner + 1, 0, 1) == -1, "non-owner advance");
            check(nativeAdvanceOverlay(h, "codec", "orbis", 1, owner, 0, 1) == 0, "owner advance");
            ByteBuffer blocks = direct(dir.resolve("blocks.mnr1"));
            ByteBuffer biomes = direct(dir.resolve("biomes.mnr1"));
            check(nativeSetRegistries(h, "codec", "orbis", 1, 1, blocks, blocks.remaining(), biomes, biomes.remaining(),
                    Files.readString(dir.resolve("bindings.json"))) == 0, "MNR1 load");
            long x = Long.parseLong(args[2]), z = Long.parseLong(args[3]);
            check(nativeFillChunkColumn(h, "codec", "orbis", 1, 2, x, z, out) == -1, "stale palette");
            int n = nativeFillChunkColumn(h, "codec", "orbis", 1, 1, x, z, out);
            check(n > 0, "fill failed: " + n);
            byte[] bytes = new byte[n];
            out.get(0, bytes);
            check(Arrays.equals(bytes, Files.readAllBytes(dir.resolve("chunk.mnc1"))), "JNI chunk differs from Rust");
            float[] bounds = {Float.NaN, Float.NaN};
            check(nativeQuerySurfaceBounds(h, "codec", "orbis", 1, 4, .5, .5, .5, .5, bounds) == 0
                    && Float.isFinite(bounds[0]) && bounds[0] <= bounds[1], "surface bounds");
            check(nativeExportOverlayCubemap(h, "codec", "orbis", 1, out.asReadOnlyBuffer()) == -1, "read-only slab");
            n = nativeExportOverlayCubemap(h, "codec", "orbis", 1, out);
            check(n > 0, "export failed: " + n);
            bytes = new byte[n];
            out.get(0, bytes);
            check(Arrays.equals(bytes, Files.readAllBytes(dir.resolve("overlay.dtcm"))), "JNI cubemap differs from Rust");
            check(nativeUnloadPlanet(h, "codec", "orbis", 1) == 0, "unload");
            check(nativeExportOverlayCubemap(h, "codec", "orbis", 1, out) == -5, "unloaded generation");
        } finally {
            check(nativeCloseRegistry(h) == 0, "close registry");
        }
        System.out.println("JNI verified registration, clock ownership, MNR1, MNC1, surface bounds, cubemap and unload");
    }
}
