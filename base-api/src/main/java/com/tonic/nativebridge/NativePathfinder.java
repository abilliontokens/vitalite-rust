package com.tonic.nativebridge;

/**
 * The walker's route search in Rust (unit {@code pathfinder}): a transport graph and, for the static map a search
 * reads where the loaded scene does not cover a tile, a collision source, each registered once and named by a
 * handle; then one call per search and one per bounded-reach question. Every native batches what it reads and
 * returns in primitive arrays and calls nothing back.
 *
 * <p>A handle is freed by its owner; a handle that is not open (never made, or freed) makes {@code findPath} and
 * {@code boundedReach} throw {@code IllegalStateException}, and freeing one is ignored.
 *
 * <p>A {@code collision} handle is one of two kinds: the handle {@link NativeCollision#openCollision} returned for
 * the shared collision file, or a table registered here with {@link #registerCollisionTable}. Which it is stays
 * with the registries; Java passes a handle on as it got it.
 */
public final class NativePathfinder {
    private NativePathfinder() {
    }

    /**
     * Registers the transport graph: transport {@code i} leaves tile {@code fromPacked[i]} for {@code destPacked[i]}
     * and takes {@code durationTicks[i]} ticks (the search weighs it at {@code max(1, 2 * ticks)} steps, in
     * {@code int} arithmetic). The transports that leave one tile are taken in index order.
     *
     * @return a handle for {@link #findPath} and {@link #boundedReach}, freed by {@link #freeTransports}
     * @throws IllegalArgumentException when the three arrays differ in length (the message names the three lengths)
     * @throws NullPointerException when an array is null
     */
    public static native long registerTransports(int[] fromPacked, int[] destPacked, int[] durationTicks);

    /** Frees a transport graph. A handle that is not open is ignored; a search that already holds the graph finishes on it. */
    public static native void freeTransports(long handle);

    /**
     * Registers a collision source that answers from a table: {@code allFlags[i]} (the ways out, as {@code Flags})
     * and {@code walkable[i]} for the tile {@code packed[i]}, and {@code defaultAll} and {@code defaultWalkable} for
     * every other tile. A tile listed twice answers with its last entry.
     *
     * @return a handle to pass as {@code collision}, freed by {@link #freeCollisionTable}
     * @throws IllegalArgumentException when the three arrays differ in length
     * @throws NullPointerException when an array is null
     */
    public static native long registerCollisionTable(int[] packed, byte[] allFlags, boolean[] walkable, byte defaultAll, boolean defaultWalkable);

    /** Frees a collision table. A handle that is not open is ignored. */
    public static native void freeCollisionTable(long handle);

    /**
     * One route search, {@code Pathfinder.find}: a breadth-first search in which a transport's far end joins
     * {@code max(1, 2 * ticks)} levels on, a teleport's landing joins at {@code teleportPenalty}, and tiles the live
     * scene covers are planned over its own flags, the rest over the {@code collision} source.
     *
     * <p>{@code goalsPacked} are the raw target tiles; the search adds the copies of each that the instance map puts
     * in the scene. {@code availability[i]} says whether transport {@code i} of the graph may be taken. The live scene
     * is {@code LiveLayer.NONE} when {@code liveSizeX} and {@code liveSizeY} are 0 and the arrays are empty;
     * otherwise {@code liveFlags} and {@code liveSolid} hold four planes of {@code liveSizeX * liveSizeY} bytes, plane
     * after plane, each indexed {@code x * liveSizeY + y} ({@code liveSolid} is 1 where a loc fills the tile).
     * {@code chunkDims} is {@code {columns, rows}} per plane and {@code chunkFlat} the template chunks of the
     * instance, plane after plane, a column at a time ({@code column * rows + row}), {@code -1} for a chunk copied from
     * nowhere (and for the padding of a short column).
     *
     * @return {@code {int[] packedPath, int[] transportIndexPerStep, int[] meta}}: the route's tiles from its first to
     *     the goal, the index of the transport taken from each tile ({@code -1} for none, and for the last), and
     *     {@code meta[0]}, how many tiles the search reached, which is set on every exit (an empty route too).
     *     {@code null} after throwing or if the mapped collision file cannot be decoded
     * @throws IllegalStateException when {@code collision} or {@code transports} is not open
     * @throws IllegalArgumentException when the live arrays or chunk arrays do not match the sizes given
     * @throws NullPointerException when an array is null
     */
    public static native Object[] findPath(long collision, long transports, int startPacked, int[] goalsPacked, boolean[] availability, int[] teleportDestsPacked,
        int teleportPenalty, int mostTiles, int liveBaseX, int liveBaseY, int liveSizeX, int liveSizeY, int marginW, int marginS, int marginE, int marginN,
        byte[] liveFlags, byte[] liveSolid, boolean instanced, int instBaseX, int instBaseY, int[] chunkDims, int[] chunkFlat);

    /**
     * {@code BoundedReach.anyReachable}: whether a route from {@code startPacked} to any of {@code goalsPacked} never
     * leaves the square of {@code size} tiles from ({@code westX}, {@code southY}) on any plane, over the
     * {@code collision} source and the transports with both ends inside the square. False when the start or every
     * goal lies outside it.
     *
     * @throws IllegalStateException when {@code collision} or {@code transports} is not open
     * @throws NullPointerException when an array is null
     */
    public static native boolean boundedReach(long collision, long transports, boolean[] availability, int westX, int southY, int size, int startPacked, int[] goalsPacked);
}
