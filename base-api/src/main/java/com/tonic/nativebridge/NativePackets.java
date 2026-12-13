package com.tonic.nativebridge;

/**
 * The packet definitions of {@code packets.json} and the two dispatchers over them, in Rust (unit
 * {@code packet-map}): {@code PacketMapReader.analyze} and {@code prettify} (a packet's bytes to the value of each of
 * its reads) and {@code PacketMapReader.createBuffer} (the values of a packet's writes to its bytes).
 *
 * <p>The definitions cross once, in {@link #load}, flattened into parallel arrays; the Rust side numbers them in the
 * order they were given, which is the order of {@code PacketMapReader.defs}, and every other call names a definition by
 * that index. A call is one batch: a packet's bytes in and its values out, or the values of its writes in and its
 * bytes out, as primitive arrays inside one {@code Object[]}. Nothing is called in Java, no critical region is taken
 * and no {@code String} crosses except in {@link #load} and for the string values of a packet that writes text.
 *
 * <p>Errors are the originals': a read or write past the end of the buffer is an {@link
 * ArrayIndexOutOfBoundsException} (for a read, the cursor it left comes back in the result instead, as the Java
 * caller has to put it into the buffer before it throws) and a literal argument name that {@code Integer.parseInt}
 * rejects is a {@link NumberFormatException}. Neither carries the message the JVM gives the array's own exception,
 * which C2 stops giving once it compiles the access.
 */
public final class NativePackets {
    private NativePackets() {
    }

    /**
     * Replaces the definitions with the {@code n} that the arrays describe. The arrays are parallel: definition
     * {@code i} is {@code names[i]}, {@code packetIds[i]}, {@code packetLengths[i]} (the packet's size, {@code -1} for a
     * buffer of the default size), {@code minVersions[i]} ({@link Integer#MIN_VALUE} when it has no minimum client
     * version) and {@code maxVersions[i]} ({@link Integer#MAX_VALUE} when it has no maximum), and its three lists. Each
     * list is held as one flat array of every definition's list one after another, with an offsets array of
     * {@code n + 1} entries: the list of definition {@code i} is {@code flat[offsets[i] .. offsets[i + 1])}, so the first
     * offset is 0 and the last is the length of the flat array.
     *
     * <p>The new definitions replace the old ones as a whole, once they are all read; a call that throws leaves the old
     * ones in place, and a call to {@link #analyzeRaw} or {@link #createBuffer} that is under way finishes against the
     * definitions it started with.
     *
     * @param names        per definition, its name
     * @param packetIds    per definition, its packet id
     * @param packetLengths per definition, its packet length
     * @param minVersions  per definition, its minimum client version
     * @param maxVersions  per definition, its maximum client version
     * @param argsFlat     the {@code args} of every definition
     * @param argOffsets   where the {@code args} of each definition start in {@code argsFlat}, and its length
     * @param readsFlat    the {@code reads} of every definition
     * @param readOffsets  as {@code argOffsets}, for {@code readsFlat}
     * @param writesFlat   the {@code writes} of every definition
     * @param writeOffsets as {@code argOffsets}, for {@code writesFlat}
     * @throws IllegalArgumentException for arrays that do not describe {@code n} definitions, and for a definition the
     *                                  original could not use: fewer {@code args} than {@code reads} or {@code writes},
     *                                  or a packet length below {@code -1}
     * @throws NullPointerException     for a null array or a null string in one
     */
    public static native void load(
            String[] names,
            int[] packetIds,
            int[] packetLengths,
            int[] minVersions,
            int[] maxVersions,
            String[] argsFlat,
            int[] argOffsets,
            String[] readsFlat,
            int[] readOffsets,
            String[] writesFlat,
            int[] writeOffsets);

    /**
     * Reads the packet {@code packetId} out of {@code payload[arrayOffset .. arrayOffset + length)}, the array of a
     * buffer whose capacity is {@code length}, as {@code PacketMapReader.analyze} does of a buffer whose cursor is
     * {@code startOffset}: every read of the first definition of that id, in order, with the cursor moving where the
     * original's reads move it. The region is copied once. When the id has no definition the payload is not looked at.
     *
     * @param payload     the array holding the packet's buffer
     * @param arrayOffset where the buffer starts in the array
     * @param length      the buffer's capacity: reads stop at it, not at the writer index
     * @param startOffset where in the buffer the reads start
     * @return {@code null} for an id no definition has; else {@code {long[] values, int[] meta}} with
     * {@code meta = {entryIndex, errorKind, errorCursor}}. {@code entryIndex} is the definition's index, {@code values}
     * holds one value for each of its reads, literal arguments included, and {@code errorKind} is 0. A read that goes
     * past the buffer gives {@code errorKind} 1 with an empty {@code values}, and {@code errorCursor} is the cursor the
     * original's exception left in the buffer; {@code errorCursor} is 0 when {@code errorKind} is 0
     * @throws IllegalStateException         when {@link #load} has not run
     * @throws NullPointerException          for a null {@code payload} (of an id that has a definition)
     * @throws ArrayIndexOutOfBoundsException for a region the array does not hold
     */
    public static native Object[] analyzeRaw(int packetId, byte[] payload, int arrayOffset, int length, int startOffset);

    /**
     * Writes the packet of definition {@code entryIndex} out of the values a caller's map held for its writes, as
     * {@code PacketMapReader.createBuffer} does. The arrays are parallel, one element for each of the definition's
     * writes, in order: {@code argKinds[i]} says what the map held under the name of the write's argument, and the value
     * is read from the array of that kind.
     *
     * <ul>
     * <li>{@code 0}: nothing; the literal the name spells is written, if it spells one</li>
     * <li>{@code 1}: an {@code Integer}, in {@code intValues[i]}</li>
     * <li>{@code 2}: a {@code Long}, in {@code longValues[i]}</li>
     * <li>{@code 3}: a {@code String}, in {@code stringValues[i]}</li>
     * <li>{@code 4}: any other value, which writes nothing and keeps the literal from being written</li>
     * </ul>
     *
     * @param stringValues the strings, by position; may be {@code null} when no kind is {@code 3}, and only the
     *                     positions of kind {@code 3} are read. A string that is not well-formed UTF-16 (an unpaired
     *                     surrogate) does not survive the crossing and must not be passed
     * @return {@code {byte[] payloadBytes, int[] meta}} with {@code meta = {packetId, trueLength, offset}}:
     * {@code payloadBytes} is the whole array of the buffer (its capacity long, bytes never written 0), {@code offset}
     * the writer's cursor and {@code trueLength} the length {@code PacketBuffer.trueLength} counts, which is not the
     * cursor when a write counts what it skips
     * @throws ArrayIndexOutOfBoundsException when a write goes past the end of the buffer
     * @throws NumberFormatException          when an absent value's name is a number {@code Integer.parseInt} rejects,
     *                                        with the message {@code For input string: "<name>"}
     * @throws IllegalArgumentException       for an index outside the definitions, arrays that are not parallel to the
     *                                        definition's writes, or a kind that is none of the five
     * @throws IllegalStateException          when {@link #load} has not run
     * @throws NullPointerException           for a null array other than {@code stringValues}, or a null string of kind
     *                                        {@code 3}
     */
    public static native Object[] createBuffer(
            int entryIndex,
            byte[] argKinds,
            int[] intValues,
            long[] longValues,
            String[] stringValues);
}
