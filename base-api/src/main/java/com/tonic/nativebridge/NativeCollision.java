package com.tonic.nativebridge;

import java.io.IOException;

/**
 * The world's collision map in Rust (unit {@code collision-map}): the shared file it is mapped from, opened once per
 * load, and the queries over the mapping. A query on a handle that is not open throws {@code IllegalStateException};
 * if the mapped file was corrupted in place after the open, a query answers 0, false or null rather than throw.
 */
public final class NativeCollision {
    private NativeCollision() {
    }

    /**
     * Maps {@code <dir>/collision-<keyHex>.bin} when it is complete. Otherwise, when a resource is given, builds the
     * file from it first. After a successful open the other {@code collision-*} files are swept. The resource is read
     * only when the file has to be built: from the entry {@code com/tonic/services/pathfinder/collision.dat} of the
     * jar at {@code jarPath}, or, when that is null, from {@code gzipOrNull}. When the file is not complete and neither
     * is given, nothing is built, written or swept and the result is 0: the caller then finds the resource and opens
     * again.
     *
     * @param keyHex the file key, from {@code SharedMapFile.fileKey}
     * @param dir the folder of the shared files
     * @param nowMillis the time the sweep judges the age of temporary files by
     * @param jarPath the jar file that holds the resource, or null
     * @param gzipOrNull the resource, when it is not in a jar file on disk, else null
     * @return a handle for the other methods, freed by {@link #closeCollision}, or 0 when the file is not complete and
     *     no resource was given
     * @throws IOException when the resource is missing or is not a collision map, or the file cannot be built or mapped
     */
    public static native long openCollision(String keyHex, String dir, long nowMillis, String jarPath, byte[] gzipOrNull)
        throws IOException;

    /** The ways out of a tile, as {@code Flags}. */
    public static native byte all(long handle, short x, short y, byte z);

    /** Whether a tile can be walked on. */
    public static native boolean walkable(long handle, short x, short y, byte z);

    /** 1 when a tile's north edge is open, else 0. */
    public static native byte n(long handle, short x, short y, byte z);

    /** 1 when a tile's east edge is open, else 0. */
    public static native byte e(long handle, short x, short y, byte z);

    /**
     * The nearest walkable tile of a plane, as {@code CollisionMap.nearestWalkableXY}: the tile itself when it is walkable,
     * else the closest one of the rings around it, as {@code {x, y}}; {@code null} when there is none.
     */
    public static native int[] nearestWalkable(long handle, int x, int y, byte z, int radius);

    /** Unmaps the file. A handle that is not open is ignored. */
    public static native void closeCollision(long handle);
}
