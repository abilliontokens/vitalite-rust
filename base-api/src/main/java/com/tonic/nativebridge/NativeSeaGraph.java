package com.tonic.nativebridge;

import java.io.IOException;

/**
 * The sea's navigation web in Rust (unit {@code sea-graph}): the GWEB version 2 file read once per load, and the queries
 * over the loaded web through a handle. Keys are the web's packed tiles ({@code SeaGraph.pack}).
 *
 * <p>The queries declare no exception in the original, so a handle that is not open answers the type's default (0,
 * {@code false}, -1 for a nearest node, an empty array for the arrays, never null) and {@link #freeSeaGraph} ignores
 * it. {@link #graphHasNode} and {@link #graphNearestNode} are the two that throw: both ask the web's bit set about a
 * key, as the original does.
 */
public final class NativeSeaGraph {
    private NativeSeaGraph() {
    }

    /**
     * Reads a web from the bytes of its GWEB version 2 file (big-endian: {@code "GWEB"}, the version byte 2, the node
     * count and the nodes ascending, the edge count and each edge's two nodes and mask in file order).
     *
     * @param gwebV2 the file's bytes
     * @return a handle for the other methods, freed by {@link #freeSeaGraph}
     * @throws IOException with {@code SeaGraph.load}'s message for the bytes it refuses ({@code not a sea graph (bad
     *     magic)}, {@code unsupported sea graph version <v>}), or with the port's own for a version 2 file that is
     *     malformed (a negative count, nodes that do not ascend from 0); {@code EOFException} with no message when
     *     the bytes end early; a null array throws {@code NullPointerException}
     */
    public static native long loadSeaGraph(byte[] gwebV2) throws IOException;

    /** Frees a web. A handle that is not open is ignored. */
    public static native void freeSeaGraph(long handle);

    /** How many nodes the web has. */
    public static native int graphNodeCount(long handle);

    /** How many edges the web has; two nodes joined twice are one edge. */
    public static native int graphEdgeCount(long handle);

    /**
     * Whether the key is a node.
     *
     * @throws IndexOutOfBoundsException with {@code i=<packed>} for a key the bit set of the original cannot hold
     *     (below 0, or {@code Integer.MAX_VALUE})
     */
    public static native boolean graphHasNode(long handle, int packed);

    /**
     * The nodes an edge joins to this one, in the order of the file; empty for a key no edge touches.
     *
     * @return a new array
     */
    public static native int[] graphNeighbours(long handle, int packed);

    /**
     * Every node's key, ascending.
     *
     * @return a new array
     */
    public static native int[] graphNodes(long handle);

    /**
     * Every edge once, as {@code [from, to, from, to, ...]}: the lower key (signed) of an edge first, the edges ascending
     * by the key {@code SeaGraph} keeps them under. The original visits its edges in the order of a hash map; nothing
     * depends on that order.
     *
     * @return a new array of twice the edge count
     */
    public static native int[] graphEdges(long handle);

    /**
     * The families on the line of the edge between two nodes, a bit each ({@code number - 1}), whichever node is named
     * first; 0 where no edge joins them.
     */
    public static native int graphEdgeMask(long handle, int from, int to);

    /**
     * The key of the node nearest to a tile by Chebyshev distance: the tile's own key first, then each ring from 1 to
     * {@code maxRadius}, {@code dx} from {@code -r} and {@code dy} from {@code -r}, the first node found.
     *
     * @return the node's key, or -1 when none is in reach (and for a handle that is not open)
     * @throws IndexOutOfBoundsException with {@code i=<key>} for the first key of the scan that the original's bit set
     *     cannot hold (a plane of 8 or more makes it negative)
     */
    public static native int graphNearestNode(long handle, int x, int y, int plane, int maxRadius);

    /**
     * The nodes of the cheapest way through the web from one node to another, by A* on Chebyshev distance, taking no
     * edge whose line crosses an avoided family.
     *
     * @param avoidedMask the families to keep out of, a bit each ({@code number - 1}, bits 0 to 15)
     * @return the nodes in travel order, the one node when both are the same, empty when there is no way
     */
    public static native int[] graphPath(long handle, int from, int to, int avoidedMask);
}
