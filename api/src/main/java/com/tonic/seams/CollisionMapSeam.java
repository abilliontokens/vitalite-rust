package com.tonic.seams;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeCollision;
import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.collision.GlobalCollisionMap;
import com.tonic.services.pathfinder.collision.SparseBitSet;
import com.tonic.services.pathfinder.collision.VcolCodec;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Stream;

public final class CollisionMapSeam {
    private static final String RESOURCE = "collision.dat";
    private static final String RESOURCE_DIR = "/com/tonic/services/pathfinder/";
    private static final int FORMAT = 2;
    private static final int HEADER = 8;

    /** The walker resource, read once, and the payload the Java route builds from it, built once: every file case asks for the same. */
    private static byte[] fileGzip;
    private static ByteBuffer filePayload;
    /** The folder the native route keeps its shared files in, made when first needed and deleted when the JVM ends. */
    private static Path directory;

    private CollisionMapSeam() {
    }

    /** Answers for a map: the instance that holds it and the payload it was made from. */
    private interface Query<T> {
        T on(GlobalCollisionMap map, ByteBuffer payload) throws Exception;
    }

    public static String probeFile(String resourceName, int[] xyzFlat) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        try {
            return probe(readResource(resourceName), xyzFlat);
        } catch (Throwable t) {
            return failure(t);
        }
    }

    public static String probeBytes(String gzipBase64, int[] xyzFlat) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        byte[] gzip;
        try {
            gzip = Base64.getDecoder().decode(gzipBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }
        try {
            return probe(gzip, xyzFlat);
        } catch (Throwable t) {
            return failure(t);
        }
    }

    public static String nearest(String resourceName, int x, int y, int z, int radius) {
        Map<String, Object> out = new LinkedHashMap<>();
        try {
            int[] found = onMap(readResource(resourceName), (map, payload) -> map.nearestWalkableXY(x, y, (byte) z, radius));
            out.put("error", null);
            out.put("found", found != null);
            out.put("x", found == null ? null : found[0]);
            out.put("y", found == null ? null : found[1]);
            out.put("z", found == null ? null : (int) (byte) z);
        } catch (Throwable t) {
            out.put("error", describe(t));
            out.put("found", false);
            out.put("x", null);
            out.put("y", null);
            out.put("z", null);
        }
        return SeamJson.toJson(out);
    }

    private static String probe(byte[] gzip, int[] xyzFlat) throws Exception {
        return onMap(gzip, (map, payload) -> render(map, payload, xyzFlat));
    }

    private static String render(GlobalCollisionMap map, ByteBuffer payload, int[] xyzFlat) throws Exception {
        byte[] bytes = new byte[payload.remaining()];
        payload.duplicate().get(bytes);

        List<Object> results = new ArrayList<>(xyzFlat.length / 3);
        for (int i = 0; i < xyzFlat.length; i += 3) {
            short x = (short) xyzFlat[i];
            short y = (short) xyzFlat[i + 1];
            byte z = (byte) xyzFlat[i + 2];
            Map<String, Object> row = new LinkedHashMap<>();
            row.put("x", (int) x);
            row.put("y", (int) y);
            row.put("z", (int) z);
            row.put("all", (int) map.all(x, y, z));
            row.put("walkable", map.walkable(x, y, z));
            row.put("n", (int) map.n(x, y, z));
            row.put("e", (int) map.e(x, y, z));
            row.put("s", (int) map.s(x, y, z));
            row.put("w", (int) map.w(x, y, z));
            row.put("ne", (int) map.ne(x, y, z));
            row.put("nw", (int) map.nw(x, y, z));
            row.put("se", (int) map.se(x, y, z));
            row.put("sw", (int) map.sw(x, y, z));
            row.put("computedAll", (int) map.computedAll(x, y, z));
            results.add(row);
        }

        Map<String, Object> out = new LinkedHashMap<>();
        out.put("error", null);
        out.put("slots", payload.getInt(0));
        out.put("blockCount", payload.getInt(4));
        out.put("tableCount", payload.getInt(8));
        out.put("payloadSha256", sha256Hex(bytes));
        out.put("payloadSize", bytes.length);
        out.put("results", results);
        return SeamJson.toJson(out);
    }

    private static String failure(Throwable t) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("error", describe(t));
        out.put("slots", 0);
        out.put("blockCount", 0);
        out.put("tableCount", 0);
        out.put("payloadSha256", null);
        out.put("payloadSize", 0);
        out.put("results", new ArrayList<>());
        return SeamJson.toJson(out);
    }

    private static String describe(Throwable t) {
        Throwable cause = t instanceof InvocationTargetException && t.getCause() != null ? t.getCause() : t;
        return cause.toString();
    }

    private static synchronized byte[] readResource(String resourceName) throws IOException {
        if (fileGzip != null && RESOURCE.equals(resourceName)) {
            return fileGzip;
        }
        InputStream in = RESOURCE.equals(resourceName) ? CollisionMapSeam.class.getResourceAsStream(RESOURCE_DIR + RESOURCE) : null;
        if (in == null) {
            throw new IOException("Missing walker resource " + resourceName);
        }
        try (InputStream stream = in) {
            fileGzip = stream.readAllBytes();
        }
        return fileGzip;
    }

    /** Runs a query over the map made from a gzip'd vcol resource, by the route {@code collision-map} selects. */
    private static <T> T onMap(byte[] gzip, Query<T> query) throws Exception {
        if (!NativeBridge.use("collision-map")) {
            ByteBuffer payload = javaPayload(gzip);
            return query.on(newMap(payload), payload);
        }
        String key = SharedMapFile.fileKey(SharedMapFile.resourceKeyBytes(gzip), FORMAT);
        Path dir = directory();
        long handle = NativeCollision.openCollision(key, dir.toString(), 0L, null, gzip);
        try {
            byte[] file = Files.readAllBytes(dir.resolve("collision-" + key + ".bin"));
            ByteBuffer payload = ByteBuffer.wrap(file, HEADER, file.length - HEADER).slice().order(ByteOrder.LITTLE_ENDIAN);
            return query.on(newMap(handle), payload);
        } finally {
            NativeCollision.closeCollision(handle);
        }
    }

    private static synchronized ByteBuffer javaPayload(byte[] gzip) throws Exception {
        if (gzip != fileGzip) {
            return buildPayload(gzip);
        }
        if (filePayload == null) {
            filePayload = buildPayload(gzip);
        }
        return filePayload;
    }

    private static synchronized Path directory() throws IOException {
        if (directory == null) {
            Path created = Files.createTempDirectory("vitalite-collision-map-");
            Runtime.getRuntime().addShutdownHook(new Thread(() -> delete(created)));
            directory = created;
        }
        return directory;
    }

    private static void delete(Path root) {
        try (Stream<Path> files = Files.walk(root)) {
            files.sorted(Comparator.reverseOrder()).forEach(file -> file.toFile().delete());
        } catch (IOException ignored) {
        }
    }

    private static ByteBuffer buildPayload(byte[] gzip) throws Exception {
        SparseBitSet bitSet = VcolCodec.readStream(new ByteArrayInputStream(gzip));
        Method write = GlobalCollisionMap.class.getDeclaredMethod("write", SparseBitSet.class, SharedMapFile.Output.class);
        write.setAccessible(true);
        return SharedMapFile.build(out ->
        {
            try {
                write.invoke(null, bitSet, out);
            } catch (InvocationTargetException e) {
                Throwable cause = e.getCause();
                if (cause instanceof IOException) {
                    throw (IOException) cause;
                }
                if (cause instanceof RuntimeException) {
                    throw (RuntimeException) cause;
                }
                if (cause instanceof Error) {
                    throw (Error) cause;
                }
                throw new IOException(cause);
            } catch (IllegalAccessException e) {
                throw new IOException(e);
            }
        });
    }

    private static GlobalCollisionMap newMap(ByteBuffer payload) throws Exception {
        Constructor<GlobalCollisionMap> constructor = GlobalCollisionMap.class.getDeclaredConstructor(ByteBuffer.class);
        constructor.setAccessible(true);
        return constructor.newInstance(payload);
    }

    private static GlobalCollisionMap newMap(long handle) throws Exception {
        Constructor<GlobalCollisionMap> constructor = GlobalCollisionMap.class.getDeclaredConstructor(long.class);
        constructor.setAccessible(true);
        return constructor.newInstance(handle);
    }

    private static String sha256Hex(byte[] data) throws Exception {
        byte[] digest = MessageDigest.getInstance("SHA-256").digest(data);
        StringBuilder hex = new StringBuilder(digest.length * 2);
        for (byte b : digest) {
            hex.append(Character.forDigit((b >> 4) & 0xF, 16)).append(Character.forDigit(b & 0xF, 16));
        }
        return hex.toString();
    }
}
