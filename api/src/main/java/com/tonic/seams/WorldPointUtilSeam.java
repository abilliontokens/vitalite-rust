package com.tonic.seams;

import com.tonic.util.WorldPointUtil;
import net.runelite.api.coords.WorldPoint;

/**
 * Phase 7 seam for the {@code WorldPointUtil} packing helpers. Every export
 * calls the production entry point, so recording with
 * {@code -Dvitalite.unit.world-point-util=java} captures the Java originals
 * and replaying without it (and with {@code bytecode_spike.worldpoint} on
 * the classpath) captures the compiled Rust bytecode class.
 * {@code WorldPoint} results cross as {@code int[]{x, y, plane}}.
 */
public final class WorldPointUtilSeam {
    private WorldPointUtilSeam() {
    }

    public static int compress(int x, int y, int z) {
        return WorldPointUtil.compress(x, y, z);
    }

    public static int compressedX(int compressed) {
        return WorldPointUtil.getCompressedX(compressed);
    }

    public static int compressedY(int compressed) {
        return WorldPointUtil.getCompressedY(compressed);
    }

    public static int compressedPlane(int compressed) {
        return WorldPointUtil.getCompressedPlane(compressed);
    }

    public static int dx(int compressed, int n) {
        return WorldPointUtil.dx(compressed, n);
    }

    public static int dy(int compressed, int n) {
        return WorldPointUtil.dy(compressed, n);
    }

    public static int dxy(int compressed, int nx, int ny) {
        return WorldPointUtil.dxy(compressed, nx, ny);
    }

    public static int[] fromCompressed(int compressed) {
        WorldPoint wp = WorldPointUtil.fromCompressed(compressed);
        return new int[]{wp.getX(), wp.getY(), wp.getPlane()};
    }

    public static int[] fromJagexCoord(int c) {
        WorldPoint wp = WorldPointUtil.fromJagexCoord(c);
        return new int[]{wp.getX(), wp.getY(), wp.getPlane()};
    }
}
