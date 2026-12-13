package com.tonic.nativebridge;

import java.io.IOException;

/**
 * The sea map in Rust (unit {@code sea-map}): the VSEA file read once per load, and the queries over the loaded map
 * through a handle. The queries declare no exception: a handle that is not open answers 0, or null for the arrays.
 */
public final class NativeSea {
    private NativeSea() {
    }

    /**
     * Reads a sea map from the bytes of its VSEA file (gzip over big-endian fields), as {@code SeaCodec.read} does.
     *
     * @param vseaGzip the file's bytes
     * @return a handle for the other methods, freed by {@link #freeSeaMap}
     * @throws IOException with {@code SeaCodec.read}'s class and message for every input it refuses: that class is
     *     {@code IOException} itself, or one of its subclasses {@code ZipException} and {@code EOFException}; the same
     *     input can end in an {@code IllegalArgumentException}, an {@code ArrayIndexOutOfBoundsException} or an
     *     {@code OutOfMemoryError}, which are thrown as they are; a null array throws {@code NullPointerException}
     */
    public static native long loadSeaMap(byte[] vseaGzip) throws IOException;

    /** Frees a sea map. A handle that is not open is ignored. */
    public static native void freeSeaMap(long handle);

    /** How many different regions the map carries water for. */
    public static native int seaRegionCount(long handle);

    /**
     * Every dock of the map, in the file's order.
     *
     * @return {@code {int[] dockIds, int[] locIds, int[] landXYZ, int[] approachXYZ}}: one id of each per dock, and
     *     three ints (x, y, plane) per dock for each tile; a dock whose file leaves a tile out has {@code -1, -1, 0}
     *     there, and no tile of a file has an x of -1, so a tile is missing exactly when its x is -1; null for a handle
     *     that is not open
     */
    public static native Object[] seaDocks(long handle);

    /** A tile's info byte, 0 to 255: the family in its low four bits, bit 4 walking blocked, the clearance above. */
    public static native int seaInfo(long handle, int x, int y);

    /** A tile's cell mask, 0 to 65535: a bit for each of its 4 x 4 sub-cells, none for land. */
    public static native int seaCells(long handle, int x, int y);

    /**
     * The info bytes and cell masks of the tiles {@code minX..maxX} by {@code minY..maxY}, as {@link #seaInfo} and
     * {@link #seaCells} give them.
     *
     * @return {@code {int[] info, int[] cells}}, row by row from {@code minY}, a row from {@code minX} to {@code maxX}:
     *     tile {@code (x, y)} is at {@code (y - minY) * w + (x - minX)} with {@code w = maxX - minX + 1}; both arrays are
     *     empty when a side runs backwards; null when the block holds more than 16,384 tiles (128 x 128) or the handle is
     *     not open
     */
    public static native Object[] seaQueryBlock(long handle, int minX, int minY, int maxX, int maxY);
}
