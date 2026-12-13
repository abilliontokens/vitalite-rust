package com.tonic.nativebridge;

/**
 * The rapids reader in Rust (unit {@code rapids}): the bundled rapids file read once per load. The tile map and the boost
 * the planner and the pilot use stay in Java ({@code Rapids}, {@code RapidsBoost}).
 */
public final class NativeRapids {
    private NativeRapids() {
    }

    /**
     * Reads the patches of a rapids file from its bytes, as {@code SeaRapids.parse} does over the same bytes: UTF-8 text
     * with a line for each patch, its x, y, size x, size y and tier separated by tabs; a blank line and a line that starts
     * with {@code #} are skipped, and fields after the fifth are ignored.
     *
     * @param tsvUtf8 the file's bytes
     * @return the patches in the file's order, five ints for each: x, y, size x, size y and tier ({@code int[count * 5]});
     *     empty for a file with no patch
     * @throws NumberFormatException with {@code For input string: "<field>"} for the first field that is not an int
     * @throws ArrayIndexOutOfBoundsException with no message for the first line with fewer than five fields
     * @throws NullPointerException for a null array
     */
    public static native int[] loadRapidsTsv(byte[] tsvUtf8);
}
