package com.tonic.nativebridge;

/**
 * The mouse movement packet codec in Rust (unit {@code mouse-packet}): the encoder through a handle that keeps what
 * {@code MousePacketEncoder} kept in statics, and the decoder as two functions of a packet's bytes. A call is one batch
 * (a frame of points in, a packet out; a packet in, its samples out) and nothing is called in Java or made a
 * {@code String} on the way.
 *
 * <p>Packets cross as a region of a Java array, {@code payload[arrayOffset .. arrayOffset + length)}, copied once with
 * {@code GetByteArrayRegion}, so a caller holding a heap buffer passes the buffer's own array and no copy is made in
 * Java. A region the array does not hold, and a null array, are the caller's bug: {@link
 * ArrayIndexOutOfBoundsException} and {@link NullPointerException}.
 */
public final class NativeMouse {
    private NativeMouse() {
    }

    /**
     * A new encoder, with the state of a fresh {@code MousePacketEncoder}: no last position and no last time
     * ({@code -1, -1, -1}).
     *
     * @return a handle for the encoder methods, freed by {@link #closeEncoder}
     */
    public static native long createEncoder();

    /** Frees an encoder. A handle that is not open is ignored. */
    public static native void closeEncoder(long handle);

    /**
     * Puts an encoder back to a fresh one's state, as {@code MousePacketEncoder.reset()} does the statics. A handle that
     * is not open is ignored.
     */
    public static native void encoderReset(long handle);

    /**
     * Encodes the points {@code (xs[i], ys[i], ts[i])} as {@code MousePacketEncoder.encode} does: coordinates clamped to
     * {@code -1..65534}, a point at the last position consumed without being encoded, the smallest of the four schemes
     * that holds each move, and no more samples once 246 bytes of them are written. The encoder moves on only when a
     * packet is made. The shortest of the three arrays sets how many points there are.
     *
     * @param handle an encoder from {@link #createEncoder}
     * @return {@code null} when every point is a duplicate (the original's {@code null} packet); else
     *     {@code {byte[] payload, int[] meta}} with {@code meta = {consumed, small, medium, large, xlarge}}: the payload
     *     is the packet's bytes (total length, average and remainder, then the samples), {@code consumed} how many points
     *     it used up (duplicates count) and the others how many samples of each scheme it holds
     * @throws IllegalStateException for a handle that is not open
     * @throws NullPointerException for a null array
     */
    public static native Object[] encoderEncode(long handle, int[] xs, int[] ys, long[] ts);

    /**
     * Decodes the packet that starts at {@code startOffset} of the region, as {@code MousePacketDecoder.decode} does of
     * a buffer whose capacity is the region: three header bytes, then samples (steps from the one before for the small
     * and medium schemes, positions for the large and xlarge ones) until the bytes read reach the total length less the
     * header's two.
     *
     * @param payload     the array holding the packet's buffer
     * @param arrayOffset where the buffer starts in the array
     * @param length      the buffer's capacity: reads stop at it, not at the writer index
     * @param startOffset where in the buffer the decoder starts reading
     * @return {@code {int[] xs, int[] ys, long[] times, int[] dxs, int[] dys, int[] dticks, byte[] kinds, int[] meta}},
     *     one element of each column for every sample, {@code kinds[i]} 0 for a small sample, 1 medium, 2 large and 3
     *     xlarge, and {@code meta = {avg, remainder, small, medium, large, xlarge, endOffset}}, the last being where the
     *     reader stopped
     * @throws ArrayIndexOutOfBoundsException with no message for a read past the region or before it, as the buffer's
     *     own array throws it
     */
    public static native Object[] decoderDecode(byte[] payload, int arrayOffset, int length, int startOffset);

    /**
     * Whether the region, from {@code startOffset}, looks like a mouse movement packet, as
     * {@code MousePacketDecoder.test} answers for a buffer whose writer index is the region's length: a header of a
     * total of 2 to 248, an average of 1 to 100 ms and a remainder of at most 20, then 1 to 63 samples that tile the
     * total less two exactly. Anything that cannot be read is no, as the original's {@code catch} makes it.
     *
     * @param payload     the array holding the packet's buffer
     * @param arrayOffset where the buffer starts in the array
     * @param length      the buffer's writer index
     * @param startOffset where in the buffer the test starts reading
     */
    public static native boolean decoderTest(byte[] payload, int arrayOffset, int length, int startOffset);
}
