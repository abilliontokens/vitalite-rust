package com.tonic.nativebridge;

import java.io.IOException;

/**
 * The object ids at each world tile in Rust (unit {@code object-map}): the shared file it is mapped from, opened once
 * per load, and the queries over the mapping. A query on a handle that is not open throws
 * {@code IllegalStateException}; if the mapped file was corrupted in place after the open, {@code hasObjects},
 * {@code size} and {@code version} answer false or 0 rather than throw.
 */
public final class NativeObjects {
    private NativeObjects() {
    }

    /**
     * Maps {@code <dir>/objects-<keyHex>.bin} when it is complete. Otherwise, when a resource is given, builds the file
     * from it first. After a successful open the other {@code objects-*} files are swept. The resource is read only
     * when the file has to be built: from the entry {@code com/tonic/services/pathfinder/objects.dat} of the jar at
     * {@code jarPath}, or, when that is null, from {@code datOrNull}. When the file is not complete and neither is
     * given, nothing is built, written or swept and the result is 0: the caller then finds the resource and opens
     * again.
     *
     * @param keyHex the file key, from {@code SharedMapFile.fileKey}
     * @param dir the folder of the shared files
     * @param nowMillis the time the sweep judges the age of temporary files by
     * @param jarPath the jar file that holds the resource, or null
     * @param datOrNull the resource, when it is not in a jar file on disk, else null
     * @return a handle for the other methods, freed by {@link #closeObjects}, or 0 when the file is not complete and no
     *     resource was given
     * @throws IOException when the resource is missing, cannot be read or is not a version 2 object map, or the file cannot
     *     be built or mapped
     */
    public static native long openObjects(String keyHex, String dir, long nowMillis, String jarPath, byte[] datOrNull)
        throws IOException;

    /** The object ids on a tile, in order; empty when it has none. */
    public static native int[] getObjects(long handle, int x, int y, int z);

    /** Whether the map lists a tile. */
    public static native boolean hasObjects(long handle, int x, int y, int z);

    /** The number of tiles the map lists. */
    public static native int size(long handle);

    /** The version of the saved object map the file was built from. */
    public static native int version(long handle);

    /** Unmaps the file. A handle that is not open is ignored. */
    public static native void closeObjects(long handle);
}
