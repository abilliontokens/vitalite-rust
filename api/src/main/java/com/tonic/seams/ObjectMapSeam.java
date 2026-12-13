package com.tonic.seams;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeObjects;
import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.Walker;
import com.tonic.services.pathfinder.objects.ObjectMap;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.Base64;
import java.util.Comparator;
import java.util.List;
import java.util.stream.Stream;

public final class ObjectMapSeam {
    private static final String RESOURCE = "objects.dat";
    private static final int FORMAT = 1;
    private static final int HEADER = 8;
    private static final int MAGIC = 0x56504D46;

    /** The walker resource, read once, and the payload the Java route builds from it, built once: every file case asks for the same. */
    private static byte[] fileDat;
    private static ByteBuffer filePayload;
    /** The folder the native route keeps its shared files in, made when first needed and deleted when the JVM ends. */
    private static Path directory;

    private ObjectMapSeam() {
    }

    /** The saved object map a case asks about; null when the resource is missing. */
    private interface Dat {
        byte[] get() throws IOException;
    }

    public static String probeFile(String resourceName, int[] xyzFlat) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        return probe(() -> RESOURCE.equals(resourceName) ? readResource() : null, xyzFlat);
    }

    public static String probeBytes(String datBase64, int[] xyzFlat) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        byte[] dat;
        try {
            dat = Base64.getDecoder().decode(datBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }
        return probe(() -> dat, xyzFlat);
    }

    public static String openPayload(String payloadBase64, int[] xyzFlat) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        byte[] payload;
        try {
            payload = Base64.getDecoder().decode(payloadBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }
        return openMap(payload, xyzFlat);
    }

    private static String openMap(byte[] payload, int[] xyz) {
        try {
            if (NativeBridge.use("object-map")) {
                return openNative(payload, xyz);
            }
            ByteBuffer data = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN);
            return render(open(data), sha256Hex(data), xyz);
        } catch (Throwable t) {
            return failure(t);
        }
    }

    private static String probe(Dat source, int[] xyz) {
        try {
            byte[] dat = source.get();
            if (dat != null && NativeBridge.use("object-map")) {
                return probeNative(dat, xyz);
            }
            ByteBuffer data = javaPayload(dat);
            return render(open(data), sha256Hex(data), xyz);
        } catch (Throwable t) {
            return failure(t);
        }
    }

    /** The answers of a map, as the compact JSON every route writes. */
    private static String render(ObjectMap map, String payloadSha256, int[] xyz) {
        StringBuilder sb = new StringBuilder(160 + xyz.length / 3 * 48);
        sb.append("{\"error\":null,\"version\":").append(map.getVersion())
                .append(",\"size\":").append(map.size())
                .append(",\"payloadSha256\":").append(SeamJson.escapeString(payloadSha256))
                .append(",\"results\":[");
        for (int i = 0; i < xyz.length; i += 3) {
            int x = xyz[i];
            int y = xyz[i + 1];
            int z = xyz[i + 2];
            if (i > 0) {
                sb.append(',');
            }
            sb.append("{\"x\":").append(x).append(",\"y\":").append(y).append(",\"z\":").append(z)
                    .append(",\"has\":").append(map.hasObjects(x, y, z)).append(",\"ids\":[");
            List<Integer> ids = map.getObjects(x, y, z);
            for (int j = 0; j < ids.size(); j++) {
                if (j > 0) {
                    sb.append(',');
                }
                sb.append(ids.get(j));
            }
            sb.append("]}");
        }
        return sb.append("]}").toString();
    }

    /** The route {@code object-map} selects when it is on: the file Rust builds and maps, read back for its digest. */
    private static String probeNative(byte[] dat, int[] xyz) throws Throwable {
        String key = SharedMapFile.fileKey(SharedMapFile.resourceKeyBytes(dat), FORMAT);
        Path dir = directory();
        long handle = NativeObjects.openObjects(key, dir.toString(), 0L, null, dat);
        try {
            byte[] file = Files.readAllBytes(dir.resolve("objects-" + key + ".bin"));
            return render(open(handle), sha256Hex(ByteBuffer.wrap(file, HEADER, file.length - HEADER)), xyz);
        } finally {
            NativeObjects.closeObjects(handle);
        }
    }

    /** The route {@code object-map} selects when it is on: a complete shared file of the payload, written here, that Rust maps as it stands. */
    private static String openNative(byte[] payload, int[] xyz) throws Throwable {
        String sha = sha256Hex(ByteBuffer.wrap(payload));
        String key = sha.substring(0, 32);
        Path dir = directory();
        ByteBuffer file = ByteBuffer.allocate(HEADER + payload.length).order(ByteOrder.LITTLE_ENDIAN);
        file.putInt(MAGIC).putInt(FORMAT).put(payload);
        Files.write(dir.resolve("objects-" + key + ".bin"), file.array());
        long handle = NativeObjects.openObjects(key, dir.toString(), 0L, null, null);
        try {
            return render(open(handle), sha, xyz);
        } finally {
            NativeObjects.closeObjects(handle);
        }
    }

    private static String failure(Throwable t) {
        // The message of an IndexOutOfBoundsException is not recorded: JDK 11 gives IntBuffer.get's out-of-range
        // exception the bare index in C1-compiled code and no message in the interpreter and in C2, so the
        // original's message is not a stable fact.
        Throwable shown = t.getClass() == IndexOutOfBoundsException.class ? new IndexOutOfBoundsException() : t;
        return "{\"error\":" + SeamJson.errorObject(shown)
                + ",\"version\":-1,\"size\":-1,\"payloadSha256\":null,\"results\":[]}";
    }

    private static synchronized byte[] readResource() throws IOException {
        if (fileDat == null) {
            try (InputStream in = Walker.class.getResourceAsStream(RESOURCE)) {
                if (in == null) {
                    return null;
                }
                fileDat = in.readAllBytes();
            }
        }
        return fileDat;
    }

    private static synchronized ByteBuffer javaPayload(byte[] dat) throws Throwable {
        if (dat == null || dat != fileDat) {
            return buildPayload(dat == null ? null : new ByteArrayInputStream(dat));
        }
        if (filePayload == null) {
            filePayload = buildPayload(new ByteArrayInputStream(dat));
        }
        return filePayload;
    }

    private static synchronized Path directory() throws IOException {
        if (directory == null) {
            Path created = Files.createTempDirectory("vitalite-object-map-");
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

    private static ByteBuffer buildPayload(InputStream in) throws Throwable {
        Method write = ObjectMap.class.getMethod("write", InputStream.class, SharedMapFile.Output.class);
        Method build = SharedMapFile.class.getMethod("build", SharedMapFile.Writer.class);
        Object writer = Proxy.newProxyInstance(
                SharedMapFile.class.getClassLoader(),
                new Class<?>[]{SharedMapFile.Writer.class},
                (proxy, method, args) -> {
                    try {
                        write.invoke(null, in, args[0]);
                    } catch (InvocationTargetException e) {
                        throw e.getCause();
                    }
                    return null;
                });
        try {
            return (ByteBuffer) build.invoke(null, writer);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static ObjectMap open(ByteBuffer data) throws Throwable {
        Constructor<ObjectMap> constructor = ObjectMap.class.getDeclaredConstructor(ByteBuffer.class);
        constructor.setAccessible(true);
        try {
            return constructor.newInstance(data);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static ObjectMap open(long handle) throws Throwable {
        Constructor<ObjectMap> constructor = ObjectMap.class.getDeclaredConstructor(long.class);
        constructor.setAccessible(true);
        try {
            return constructor.newInstance(handle);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static String sha256Hex(ByteBuffer data) throws Exception {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        digest.update(data.duplicate());
        byte[] d = digest.digest();
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[d.length * 2];
        for (int i = 0; i < d.length; i++) {
            int v = d[i] & 0xFF;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0F];
        }
        return new String(out);
    }
}
