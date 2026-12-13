import com.tonic.services.pathfinder.collision.SparseBitSet;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.ObjectInputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeSet;
import java.util.function.IntConsumer;

/**
 * The one-time converter of the sea graph: GWEB version 1 (a Java-serialized {@code SparseBitSet} of nodes, a varint
 * edge count, edges of two ints and a short) to GWEB version 2 (the nodes as plain ints, a fixed edge count, the same
 * edges), for the Rust port ({@code rust/sea-graph-rs}). It stays until the cut-over deletes it with the v1 parser.
 *
 * <p>Run on the recording classpath with JDK 11:
 * {@code java -cp "$CLASSPATH" rust/tools/GraphV2Converter.java [<v1 file> [<v2 file>]]}. The input defaults to the
 * bundled {@code graph.dat} and the output to {@code rust/sea-graph-rs/fixtures/graph-v2.dat}, so the bundled file
 * (which the v1 parser in {@code SeaGraph} still reads) is left alone; naming the bundled file as the output replaces it
 * in place, which is the cut-over's step: the input is read whole, and the output is written beside it and moved over.
 *
 * <p>GWEB v2, all big-endian: {@code "GWEB"}, {@code u8 2}, {@code int nodeCount}, {@code nodeCount} node keys
 * strictly ascending, {@code int edgeCount}, then per edge {@code int from, int to, short mask}.
 *
 * <p>The edges are read as {@code SeaGraph.load(InputStream)} reads them, one record after the other, and written in
 * that order, never through {@code SeaGraph.forEachEdge} (whose order is a hash map's): a node's neighbours are its edges
 * in file order, and {@code SeaGraph.path} breaks ties by that order. Before it writes anything the converter rebuilds
 * the web from the v2 bytes the way the loader builds it from the file (every edge adds the target to the source's list
 * and the source to the target's, a later edge of the same two nodes replaces the mask) and compares it with the web the
 * v1 parser makes from the input: the node set, every node's neighbour list in order, every mask, the edge count.
 */
public final class GraphV2Converter {
    private static final String BUNDLED = "api/src/main/resources/com/tonic/services/pathfinder/graph.dat";
    private static final String FIXTURE = "rust/sea-graph-rs/fixtures/graph-v2.dat";
    private static final byte[] MAGIC = {'G', 'W', 'E', 'B'};

    private GraphV2Converter() {
    }

    /** The v1 file as the parser reads it: the nodes ascending and the edge records in file order. */
    private static final class Web {
        final int[] nodes;
        final int[] from;
        final int[] to;
        final short[] mask;

        Web(int[] nodes, int[] from, int[] to, short[] mask) {
            this.nodes = nodes;
            this.from = from;
            this.to = to;
            this.mask = mask;
        }
    }

    public static void main(String[] args) throws Exception {
        Path input = Paths.get(args.length > 0 ? args[0] : BUNDLED);
        Path output = Paths.get(args.length > 1 ? args[1] : FIXTURE);
        byte[] v1 = Files.readAllBytes(input);
        Web web = readV1(v1);
        byte[] v2 = writeV2(web);
        verify(v1, v2);
        Path parent = output.toAbsolutePath().getParent();
        Files.createDirectories(parent);
        Path temp = Files.createTempFile(parent, "graph-v2", ".tmp");
        try {
            Files.write(temp, v2);
            Files.move(temp, output, StandardCopyOption.REPLACE_EXISTING);
        } finally {
            Files.deleteIfExists(temp);
        }
        report(web, v1, v2, output);
    }

    /** {@code SeaGraph.load(InputStream)} up to the web it builds, keeping what it reads. */
    private static Web readV1(byte[] bytes) throws Exception {
        DataInputStream in = new DataInputStream(new ByteArrayInputStream(bytes));
        byte[] magic = new byte[MAGIC.length];
        in.readFully(magic);
        for (int i = 0; i < MAGIC.length; i++) {
            if (magic[i] != MAGIC[i]) {
                throw new IOException("not a sea graph (bad magic)");
            }
        }
        int version = in.readByte();
        if (version != 1) {
            throw new IOException("unsupported sea graph version " + version);
        }
        byte[] nodeBytes = new byte[in.readInt()];
        in.readFully(nodeBytes);
        SparseBitSet set;
        try (ObjectInputStream objects = new ObjectInputStream(new ByteArrayInputStream(nodeBytes))) {
            set = (SparseBitSet) objects.readObject();
        }
        List<Integer> nodeList = new ArrayList<>();
        for (int node = set.nextSetBit(0); node >= 0; node = set.nextSetBit(node + 1)) {
            nodeList.add(node);
        }
        if (nodeList.size() != set.cardinality()) {
            throw new IllegalStateException("the node set holds " + set.cardinality() + " bits but visits " + nodeList.size());
        }
        int[] nodes = new int[nodeList.size()];
        for (int i = 0; i < nodes.length; i++) {
            nodes[i] = nodeList.get(i);
            if (nodes[i] < 0 || i > 0 && nodes[i] <= nodes[i - 1]) {
                throw new IllegalStateException("node " + nodes[i] + " is negative or not above the one before");
            }
        }
        int count = Math.max(0, readVarInt(in));
        int[] from = new int[count];
        int[] to = new int[count];
        short[] mask = new short[count];
        for (int i = 0; i < count; i++) {
            from[i] = in.readInt();
            to[i] = in.readInt();
            mask[i] = in.readShort();
        }
        if (in.available() != 0) {
            throw new IllegalStateException(in.available() + " bytes follow the last edge");
        }
        return new Web(nodes, from, to, mask);
    }

    private static int readVarInt(DataInputStream in) throws IOException {
        long result = 0;
        int shift = 0;
        while (true) {
            byte b = in.readByte();
            result |= (long) (b & 0x7F) << shift;
            if ((b & 0x80) == 0) {
                return (int) result;
            }
            shift += 7;
            if (shift >= Long.SIZE) {
                throw new IOException("varint too long");
            }
        }
    }

    private static byte[] writeV2(Web web) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream(16 + web.nodes.length * 4 + web.from.length * 10);
        DataOutputStream out = new DataOutputStream(bytes);
        out.write(MAGIC);
        out.writeByte(2);
        out.writeInt(web.nodes.length);
        for (int node : web.nodes) {
            out.writeInt(node);
        }
        out.writeInt(web.from.length);
        for (int i = 0; i < web.from.length; i++) {
            out.writeInt(web.from[i]);
            out.writeInt(web.to[i]);
            out.writeShort(web.mask[i]);
        }
        return bytes.toByteArray();
    }

    /**
     * Rebuilds the web from the v2 bytes as the loader builds it from a file, and compares it with the web the v1 parser
     * makes from the v1 bytes. The parser is reached by reflection so that this tool compiles for as long as the other tools
     * do, whatever becomes of {@code SeaGraph} before the cut-over deletes both.
     */
    private static void verify(byte[] v1, byte[] v2) throws Exception {
        DataInputStream in = new DataInputStream(new ByteArrayInputStream(v2));
        in.skipBytes(MAGIC.length + 1);
        int[] nodes = new int[in.readInt()];
        for (int i = 0; i < nodes.length; i++) {
            nodes[i] = in.readInt();
        }
        int count = in.readInt();
        Map<Integer, List<Integer>> neighbours = new HashMap<>();
        Map<Long, Short> masks = new HashMap<>();
        int[] from = new int[count];
        int[] to = new int[count];
        for (int i = 0; i < count; i++) {
            from[i] = in.readInt();
            to[i] = in.readInt();
            short mask = in.readShort();
            neighbours.computeIfAbsent(from[i], key -> new ArrayList<>()).add(to[i]);
            neighbours.computeIfAbsent(to[i], key -> new ArrayList<>()).add(from[i]);
            masks.put(edgeKey(from[i], to[i]), mask);
        }
        if (in.available() != 0) {
            throw new IllegalStateException("the v2 bytes hold " + in.available() + " bytes more than they declare");
        }
        Class<?> type = Class.forName("com.tonic.services.pathfinder.sailing.sea.SeaGraph");
        Object oracle = call(type.getMethod("load", InputStream.class), null, new ByteArrayInputStream(v1));
        Method nodeCount = type.getMethod("nodeCount");
        Method edgeCount = type.getMethod("edgeCount");
        Method hasNode = type.getMethod("hasNode", int.class);
        Method neighbourList = type.getMethod("neighbours", int.class);
        Method edgeMask = type.getMethod("edgeMask", int.class, int.class);
        List<Integer> visited = new ArrayList<>();
        IntConsumer collect = visited::add;
        call(type.getMethod("forEachNode", IntConsumer.class), oracle, collect);
        require(visited.size() == nodes.length, "node count " + visited.size() + " against " + nodes.length);
        for (int i = 0; i < nodes.length; i++) {
            require(visited.get(i) == nodes[i], "node " + i + ": " + visited.get(i) + " against " + nodes[i]);
        }
        require((Integer) call(nodeCount, oracle) == nodes.length, "cardinality differs from " + nodes.length);
        require((Integer) call(edgeCount, oracle) == masks.size(), "edge count differs from " + masks.size());
        for (Map.Entry<Integer, List<Integer>> entry : neighbours.entrySet()) {
            List<?> expected = (List<?>) call(neighbourList, oracle, entry.getKey());
            require(expected.equals(entry.getValue()), "neighbours of " + entry.getKey() + " differ: " + expected + " against " + entry.getValue());
        }
        for (int node : nodes) {
            require((Boolean) call(hasNode, oracle, node), "node " + node + " is not a node of the v1 web");
        }
        for (int i = 0; i < count; i++) {
            int expected = masks.get(edgeKey(from[i], to[i])) & 0xFFFF;
            require((Integer) call(edgeMask, oracle, from[i], to[i]) == expected, "mask of edge " + i + " differs");
            require((Integer) call(edgeMask, oracle, to[i], from[i]) == expected, "mask of edge " + i + " reversed differs");
        }
    }

    private static Object call(Method method, Object target, Object... args) throws Exception {
        try {
            return method.invoke(target, args);
        } catch (InvocationTargetException e) {
            Throwable cause = e.getCause();
            throw cause instanceof Exception ? (Exception) cause : e;
        }
    }

    private static void require(boolean condition, String what) {
        if (!condition) {
            throw new IllegalStateException("the v2 file does not rebuild the v1 web: " + what);
        }
    }

    private static long edgeKey(int a, int b) {
        return a <= b ? (long) a << Integer.SIZE | (b & 0xFFFFFFFFL) : (long) b << Integer.SIZE | (a & 0xFFFFFFFFL);
    }

    /** What the file holds that the loader's semantics make matter, and the digest of what was written. */
    private static void report(Web web, byte[] v1, byte[] v2, Path output) throws Exception {
        TreeSet<Long> keys = new TreeSet<>();
        TreeSet<Integer> nodes = new TreeSet<>();
        for (int node : web.nodes) {
            nodes.add(node);
        }
        int selfLoops = 0;
        int outside = 0;
        int maxPlane = 0;
        TreeSet<Integer> ends = new TreeSet<>();
        for (int i = 0; i < web.from.length; i++) {
            keys.add(edgeKey(web.from[i], web.to[i]));
            selfLoops += web.from[i] == web.to[i] ? 1 : 0;
            ends.add(web.from[i]);
            ends.add(web.to[i]);
        }
        for (int end : ends) {
            outside += nodes.contains(end) ? 0 : 1;
            maxPlane = Math.max(maxPlane, end >> 28 & 0xF);
        }
        MessageDigest sha = MessageDigest.getInstance("SHA-256");
        StringBuilder hex = new StringBuilder();
        for (byte b : sha.digest(v2)) {
            hex.append(String.format("%02x", b));
        }
        System.out.println("v1 " + v1.length + " bytes -> v2 " + v2.length + " bytes at " + output);
        System.out.println("nodes " + web.nodes.length + ", edge records " + web.from.length + ", distinct edges " + keys.size()
                + ", repeated records " + (web.from.length - keys.size()) + ", self loops " + selfLoops
                + ", edge ends outside the node set " + outside + ", highest plane of an edge end " + maxPlane);
        System.out.println("v2 sha256 " + hex);
    }
}
