package com.tonic.seams;

import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;
import java.util.function.IntConsumer;

/**
 * The sea's navigation web ({@code SeaGraph}, "GWEB") as one seam: the bundled web is loaded once, as
 * {@code Sailing.graph()} loads it, and asked what the planner and the renderer ask it. The original is reached by
 * reflection: {@code SeaGraph.load()}, its public twin {@code load(InputStream)} for bytes that may not be a web, the
 * statics {@code pack}, {@code x}, {@code y} and {@code plane}, and the queries {@code nodeCount}, {@code edgeCount},
 * {@code hasNode}, {@code neighbours}, {@code forEachNode}, {@code forEachEdge}, {@code edgeMask}, {@code crossable},
 * {@code nearestNode} and {@code path} (the last two are what {@code SeaPlanner.webLine} calls).
 *
 * <p>The families to avoid travel as a mask, as the plan's {@code NativeSeaGraph} passes them: bit {@code number - 1}
 * for the families numbered 1 to 13 that {@code WaterFamily} has. The set the original is given also holds
 * {@code NONE}, as every set {@code WaterFamily.avoided} makes does: its number 0 is below the first bit and the
 * original's check leaves it out.
 *
 * <p>Java reads the version 1 file that the repository bundles ({@code graph.dat}: a Java-serialized
 * {@code SparseBitSet} of nodes, a varint edge count, the edges); the Rust port reads the version 2 file that
 * {@code rust/tools/GraphV2Converter.java} makes from it (the nodes as plain ints, a fixed edge count, the same edges in
 * the same order). A case holds no file format: a key, a mask or a radius, and what the web says of it, so the two sides
 * agree only if the version 2 file rebuilds the version 1 web, which {@code stats} digests whole. {@code loadErrors} is
 * the one export about bytes, and they are version 1 bytes that Java refuses (the port reads their framing, not the
 * serialized node set); none of them loads, and {@code stats} says what the one that does comes to.
 */
public final class SeaGraphSeam {
    private static final String SEA_PACKAGE = "com.tonic.services.pathfinder.sailing.sea.";
    private static final String SEA_GRAPH = SEA_PACKAGE + "SeaGraph";
    private static final String WATER_FAMILY = SEA_PACKAGE + "WaterFamily";
    /** The families a mask can name: the numbers 1 to 13 that {@code WaterFamily} has, bits 0 to 12. */
    private static final int FAMILIES = 13;
    /** The furthest ring a probe may scan: a scan costs the square of its radius, and a radius is any int. */
    private static final int MAX_RADIUS = 1000;
    private static final String INVALID_MASK = "{\"invalidInput\":\"avoidedMask\"}";

    /** Where each reflected method sits in the table {@link #api()} makes. */
    private static final int LOAD = 0;
    private static final int LOAD_STREAM = 1;
    private static final int NODE_COUNT = 2;
    private static final int EDGE_COUNT = 3;
    private static final int HAS_NODE = 4;
    private static final int NEIGHBOURS = 5;
    private static final int FOR_EACH_NODE = 6;
    private static final int EDGE_MASK = 7;
    private static final int CROSSABLE = 8;
    private static final int NEAREST_NODE = 9;
    private static final int PATH = 10;
    private static final int PACK = 11;
    private static final int X = 12;
    private static final int Y = 13;
    private static final int PLANE = 14;
    private static final int FAMILY_OF = 15;
    private static final int POINT_X = 16;
    private static final int POINT_Y = 17;
    private static final int POINT_PLANE = 18;
    private static final int FOR_EACH_EDGE = 19;

    /** The bundled web, loaded once: every case on the real file asks the same one. */
    private static Object bundledGraph;

    private SeaGraphSeam() {
    }

    /**
     * Counts what the bundled web holds and walks all of it: a digest of every node, its neighbours in order and each
     * edge's mask, then of every edge, and how many edges the avoided families leave crossable.
     *
     * @param avoidedMask the families to keep out of, bit {@code number - 1}, bits 0 to 12
     * @return the JSON {@code {"error":null,"nodes":n,"edges":e,"digest":"<sha256>","crossable":c}}: each edge is counted
     * once, from its lower node; the digest is of big-endian ints, per node: the node, its neighbour count, then each
     * neighbour and the mask of the edge to it, and after the nodes the edge count and each edge ascending by the key
     * {@code SeaGraph} keeps it under (its lower node, its other node, its mask)
     */
    public static String stats(int avoidedMask) {
        if (!validMask(avoidedMask)) {
            return INVALID_MASK;
        }
        try {
            Method[] api = api();
            Object graph = bundled();
            Set<?> avoided = avoided(api, avoidedMask);
            MessageDigest digest = sha256();
            long crossable = 0;
            for (int node : nodes(api, graph)) {
                List<?> next = (List<?>) invoke(api[NEIGHBOURS], graph, node);
                put(digest, node);
                put(digest, next.size());
                for (Object neighbour : next) {
                    int to = (Integer) neighbour;
                    put(digest, to);
                    put(digest, (Integer) invoke(api[EDGE_MASK], graph, node, to));
                    if (node < to && (Boolean) invoke(api[CROSSABLE], graph, node, to, avoided)) {
                        crossable++;
                    }
                }
            }
            long[] edges = edges(api, graph);
            put(digest, edges.length);
            for (long key : edges) {
                int from = (int) (key >>> 32);
                int to = (int) key;
                put(digest, from);
                put(digest, to);
                put(digest, (Integer) invoke(api[EDGE_MASK], graph, from, to));
            }
            return "{\"error\":null,\"nodes\":" + invoke(api[NODE_COUNT], graph) + ",\"edges\":" + invoke(api[EDGE_COUNT], graph)
                    + ",\"digest\":" + SeamJson.escapeString(hex(digest.digest())) + ",\"crossable\":" + crossable + "}";
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Packs a tile into the web's key and unpacks the key again.
     *
     * @return the JSON {@code {"error":null,"packed":k,"x":x,"y":y,"plane":p}}
     */
    public static String pack(int x, int y, int plane) {
        try {
            Method[] api = api();
            int packed = (Integer) invoke(api[PACK], null, x, y, plane);
            return "{\"error\":null,\"packed\":" + packed + ",\"x\":" + invoke(api[X], null, packed) + ",\"y\":"
                    + invoke(api[Y], null, packed) + ",\"plane\":" + invoke(api[PLANE], null, packed) + "}";
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Finds the nearest node of the bundled web.
     *
     * @return the JSON {@code {"error":null,"node":k}} ({@code -1} for none in reach), {@code {"invalidInput":"radius"}}
     * for a radius above the seam's limit, or the {@code IndexOutOfBoundsException} the bit set raises for a key it
     * cannot hold (a plane of 8 or more makes the key negative)
     */
    public static String nearest(int x, int y, int plane, int radius) {
        if (radius > MAX_RADIUS) {
            return "{\"invalidInput\":\"radius\"}";
        }
        try {
            Method[] api = api();
            return "{\"error\":null,\"node\":" + invoke(api[NEAREST_NODE], bundled(), x, y, plane, radius) + "}";
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Lists the nodes an edge joins to one, in the order the file gave the edges.
     *
     * @return the JSON {@code {"error":null,"node":whether the key is a node,"neighbours":[k,...]}}, or the exception of
     * {@code hasNode} for a key the bit set cannot hold
     */
    public static String neighbours(int packed) {
        try {
            Method[] api = api();
            Object graph = bundled();
            boolean node = (Boolean) invoke(api[HAS_NODE], graph, packed);
            List<?> next = (List<?>) invoke(api[NEIGHBOURS], graph, packed);
            StringBuilder sb = new StringBuilder(64 + next.size() * 10)
                    .append("{\"error\":null,\"node\":").append(node).append(",\"neighbours\":[");
            for (int i = 0; i < next.size(); i++) {
                sb.append(i > 0 ? "," : "").append(next.get(i));
            }
            return sb.append("]}").toString();
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Gets the families on an edge's line.
     *
     * @return the JSON {@code {"error":null,"mask":m}}, 0 for two nodes no edge joins
     */
    public static String edgeMask(int from, int to) {
        try {
            return "{\"error\":null,\"mask\":" + invoke(api()[EDGE_MASK], bundled(), from, to) + "}";
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Finds the cheapest way through the bundled web.
     *
     * @return the JSON {@code {"error":null,"tiles":[[x,y,plane],...]}}, no tiles when there is no way
     */
    public static String path(int from, int to, int avoidedMask) {
        if (!validMask(avoidedMask)) {
            return INVALID_MASK;
        }
        try {
            Method[] api = api();
            List<?> tiles = (List<?>) invoke(api[PATH], bundled(), from, to, avoided(api, avoidedMask));
            StringBuilder sb = new StringBuilder(64 + tiles.size() * 24).append("{\"error\":null,\"tiles\":[");
            for (int i = 0; i < tiles.size(); i++) {
                Object tile = tiles.get(i);
                sb.append(i > 0 ? "," : "").append('[').append(invoke(api[POINT_X], tile)).append(',')
                        .append(invoke(api[POINT_Y], tile)).append(',').append(invoke(api[POINT_PLANE], tile)).append(']');
            }
            return sb.append("]}").toString();
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Reads bytes that may not be a web in the format the original reads, GWEB version 1.
     *
     * @param hexV the bytes, as hexadecimal digits
     * @return the exception the load ends in, or the node and edge counts of the web it made
     */
    public static String loadErrors(String hexV) {
        byte[] bytes = fromHex(hexV);
        if (bytes == null) {
            return "{\"invalidInput\":\"hex\"}";
        }
        try {
            Method[] api = api();
            Object graph = invoke(api[LOAD_STREAM], null, new ByteArrayInputStream(bytes));
            return "{\"error\":null,\"nodes\":" + invoke(api[NODE_COUNT], graph) + ",\"edges\":" + invoke(api[EDGE_COUNT], graph) + "}";
        } catch (Throwable t) {
            return error(t);
        }
    }

    private static String error(Throwable t) {
        return "{\"error\":" + SeamJson.errorObject(t) + "}";
    }

    private static boolean validMask(int mask) {
        return mask >>> FAMILIES == 0;
    }

    /** The families of a mask as the set the original takes: the numbers its bits name, and {@code NONE} as every real set has. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    private static Set<?> avoided(Method[] api, int mask) throws Throwable {
        Set set = EnumSet.noneOf((Class) Class.forName(WATER_FAMILY));
        set.add(invoke(api[FAMILY_OF], null, 0));
        for (int bit = 0; bit < FAMILIES; bit++) {
            if ((mask & 1 << bit) != 0) {
                set.add(invoke(api[FAMILY_OF], null, bit + 1));
            }
        }
        return set;
    }

    /** Every node, ascending as {@code forEachNode} visits them. */
    private static List<Integer> nodes(Method[] api, Object graph) throws Throwable {
        List<Integer> nodes = new ArrayList<>();
        IntConsumer collect = nodes::add;
        invoke(api[FOR_EACH_NODE], graph, collect);
        return nodes;
    }

    /**
     * Every edge as the key {@code SeaGraph} keeps it under (the lower node above, the other below), ascending:
     * {@code forEachEdge} walks a hash map, so the order it gives is no web's.
     */
    private static long[] edges(Method[] api, Object graph) throws Throwable {
        List<Long> keys = new ArrayList<>();
        Class<?> consumer = Class.forName(SEA_GRAPH + "$EdgeConsumer");
        Object visit = Proxy.newProxyInstance(consumer.getClassLoader(), new Class<?>[]{consumer}, (proxy, method, args) -> {
            long from = (Integer) args[0];
            long to = (Integer) args[1];
            return keys.add(from << 32 | to & 0xFFFFFFFFL);
        });
        invoke(api[FOR_EACH_EDGE], graph, visit);
        long[] sorted = new long[keys.size()];
        for (int i = 0; i < sorted.length; i++) {
            sorted[i] = keys.get(i);
        }
        Arrays.sort(sorted);
        return sorted;
    }

    private static MessageDigest sha256() throws Exception {
        return MessageDigest.getInstance("SHA-256");
    }

    private static void put(MessageDigest digest, int value) {
        digest.update((byte) (value >>> 24));
        digest.update((byte) (value >>> 16));
        digest.update((byte) (value >>> 8));
        digest.update((byte) value);
    }

    private static String hex(byte[] data) {
        StringBuilder hex = new StringBuilder(data.length * 2);
        for (byte b : data) {
            hex.append(Character.forDigit((b >> 4) & 0xF, 16)).append(Character.forDigit(b & 0xF, 16));
        }
        return hex.toString();
    }

    /** The bytes of a hexadecimal text, or null for an odd length or a character that is not an ASCII hexadecimal digit. */
    private static byte[] fromHex(String text) {
        if (text.length() % 2 != 0) {
            return null;
        }
        byte[] bytes = new byte[text.length() / 2];
        for (int i = 0; i < bytes.length; i++) {
            int high = digit(text.charAt(2 * i));
            int low = digit(text.charAt(2 * i + 1));
            if (high < 0 || low < 0) {
                return null;
            }
            bytes[i] = (byte) (high << 4 | low);
        }
        return bytes;
    }

    private static int digit(char c) {
        if (c >= '0' && c <= '9') {
            return c - '0';
        }
        if (c >= 'a' && c <= 'f') {
            return c - 'a' + 10;
        }
        if (c >= 'A' && c <= 'F') {
            return c - 'A' + 10;
        }
        return -1;
    }

    /** The bundled web, as {@code Sailing.graph()} loads it, once. */
    private static synchronized Object bundled() throws Throwable {
        if (bundledGraph == null) {
            bundledGraph = invoke(api()[LOAD], null);
        }
        return bundledGraph;
    }

    private static Method[] api() throws Exception {
        Class<?> graph = Class.forName(SEA_GRAPH);
        Class<?> family = Class.forName(WATER_FAMILY);
        Class<?> point = Class.forName("net.runelite.api.coords.WorldPoint");
        Method[] methods = {
                graph.getMethod("load"),
                graph.getMethod("load", InputStream.class),
                graph.getMethod("nodeCount"),
                graph.getMethod("edgeCount"),
                graph.getMethod("hasNode", int.class),
                graph.getMethod("neighbours", int.class),
                graph.getMethod("forEachNode", IntConsumer.class),
                graph.getMethod("edgeMask", int.class, int.class),
                graph.getMethod("crossable", int.class, int.class, Set.class),
                graph.getMethod("nearestNode", int.class, int.class, int.class, int.class),
                graph.getMethod("path", int.class, int.class, Set.class),
                graph.getMethod("pack", int.class, int.class, int.class),
                graph.getMethod("x", int.class),
                graph.getMethod("y", int.class),
                graph.getMethod("plane", int.class),
                family.getMethod("of", int.class),
                point.getMethod("getX"),
                point.getMethod("getY"),
                point.getMethod("getPlane"),
                graph.getMethod("forEachEdge", Class.forName(SEA_GRAPH + "$EdgeConsumer")),
        };
        for (Method method : methods) {
            method.setAccessible(true);
        }
        return methods;
    }

    private static Object invoke(Method method, Object target, Object... args) throws Throwable {
        try {
            return method.invoke(target, args);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }
}
