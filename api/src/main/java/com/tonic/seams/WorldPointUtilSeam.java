package com.tonic.seams;

import com.tonic.util.WorldPointUtil;
import net.runelite.api.coords.WorldPoint;

/**
 * Phase 7 seam for the {@code WorldPointUtil} packing helpers. Every
 * export calls the production entry point (the Java original), so
 * the recording holds the originals' answers. The compiled Rust
 * class {@code bytecode_spike.worldpoint} is checked against those
 * originals by {@code rust/tools/bytecode-diff/BytecodeDiff.java}
 * and shares its source with this crate's {@code port.rs}
 * ({@code rust/world-point-util-rs/src/worldpoint.rs}).
 * {@code WorldPoint} results cross as {@code int[]{x, y, plane}};
 * {@code jagexX}/{@code jagexY}/{@code jagexPlane} are the scalar
 * steps of {@code fromJagexCoord} (its x/y/plane extractions).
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

    public static int jagexX(int c) {
        return WorldPointUtil.fromJagexCoord(c).getX();
    }

    public static int jagexY(int c) {
        return WorldPointUtil.fromJagexCoord(c).getY();
    }

    public static int jagexPlane(int c) {
        return WorldPointUtil.fromJagexCoord(c).getPlane();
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
