import com.tonic.Static;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeCollision;
import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.Walker;
import com.tonic.services.pathfinder.collision.CollisionMap;
import com.tonic.services.pathfinder.collision.GlobalCollisionMap;
import com.tonic.services.pathfinder.collision.SparseBitSet;
import com.tonic.services.pathfinder.collision.VcolCodec;
import com.tonic.util.WorldPointUtil;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.PrintStream;
import java.io.RandomAccessFile;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.file.Files;
import java.nio.file.attribute.FileTime;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.Comparator;
import java.util.List;
import java.util.SplittableRandom;
import java.util.jar.JarEntry;
import java.util.jar.JarOutputStream;
import java.util.stream.Stream;

/**
 * L3 corpus harness of the {@code collision-map} unit: the Java original against the Rust library on the real
 * {@code collision.dat}, printing one verdict line.
 *
 * <p>The reference is the map the Java original builds from the resource (the seam's reflective route, so
 * {@code GlobalCollisionMap.write} itself) and its payload's SHA-256. The native side opens the same bytes through
 * {@code NativeCollision.openCollision} in a temporary folder, once from the bytes and once from a jar file, and the
 * file it writes must have the header of a shared file and a payload of that SHA-256; the file is then opened again with
 * no resource at all, which must map it without building. A million tiles from a fixed seed (uniform over x 0..8191,
 * y 0..16383 and the four planes, on and next to the borders of 64x64 squares, in the busy parts of the world, and past
 * the map's edges) are asked of both, the reference and the handle-backed map: {@code all}, {@code walkable} (by tile and
 * packed), {@code n}, {@code e}, {@code s}, {@code w}, the four diagonals, {@code computedAll} and
 * {@code nearestWalkableXY(x, y, z, 5)}. An open of an empty folder with no resource must answer 0 and write nothing,
 * and a file corrupted in place after the open (the slot count of its header made negative) makes the queries, which
 * declare no checked exception, answer 0, false and null instead of throwing. An owner nothing refers to any more has
 * its handle closed by its cleaner after a collection, and closing that stale handle again leaves the map that took its
 * slot alone.
 * Then the protocol Java opens a native map with, {@code SharedMapFile.openNative} on a walker folder that does not
 * exist yet: the first open asks without a resource and gets 0, the second brings it (the entry of the jar it is in
 * when it is in one, else its bytes) and builds the shared file, and a second {@code openNative} maps that complete
 * file with one open and must not rewrite it. Last, the production path: {@code Walker}'s own map, which
 * {@code GlobalCollisionMap.load()} opens (the unit is on the Java path, so Java reads the shared file, here the one
 * the native side built), answers the same as the handle-backed map.
 *
 * <p>Nothing is written outside the temporary folder: {@code user.home} is pointed into it before VitaLite's classes
 * load, so {@code Static.VITA_DIR} is there too.
 *
 * <pre>
 * java -Dvitalite.native.lib=&lt;vitalite_jni&gt; -cp "&lt;printAllDepCp line&gt;" rust/tools/corpus/collision-map/CollisionCorpus.java
 * </pre>
 */
public class CollisionCorpus {
    private static final int FORMAT = 2;
    private static final int HEADER = 8;
    private static final int MAGIC = 0x56504D46;
    private static final long SEED = 20261213L;
    private static final int TILES = 1_000_000;
    private static final int PRODUCTION_TILES = 50_000;
    private static final int OPEN_NATIVE_TILES = 20_000;

    /** Busy parts of the world: x range, y range. */
    private static final int[][] DENSE = {
        {3136, 3328, 3136, 3520}, {2944, 3392, 3200, 3520}, {2432, 2688, 3072, 3328}, {1600, 1900, 3400, 3700},
        {3136, 3328, 9600, 9920}, {2560, 2700, 9400, 9900}, {3000, 3400, 2800, 3200}, {1100, 1500, 3500, 3900},
    };

    private static class Mismatch extends Exception {
        Mismatch(String message) {
            super(message);
        }
    }

    public static void main(String[] args) throws Exception {
        Path work = Files.createTempDirectory("vitalite-collision-corpus-");
        System.setProperty("user.home", work.resolve("home").toString());
        int exit;
        try {
            exit = run(work);
        } catch (Mismatch m) {
            System.out.println("L3 collision-map: MISMATCH " + m.getMessage());
            exit = 1;
        } catch (Throwable t) {
            System.out.println("L3 collision-map: FAILED " + t);
            t.printStackTrace(System.out);
            exit = 2;
        } finally {
            delete(work);
        }
        System.exit(exit);
    }

    private static int run(Path work) throws Throwable {
        if (!NativeBridge.available() || !NativeBridge.use("collision-map")) {
            System.out.println("L3 collision-map: FAILED natives are not bound (-Dvitalite.native.lib=<cdylib>)");
            return 2;
        }
        if (!Static.VITA_DIR.startsWith(work)) {
            System.out.println("L3 collision-map: FAILED VITA_DIR " + Static.VITA_DIR + " is not under the temporary folder");
            return 2;
        }

        // the reference: the map the Java original builds from the resource
        byte[] gzip;
        try (InputStream in = SharedMapFile.class.getResourceAsStream("collision.dat")) {
            if (in == null) {
                throw new IOException("Missing walker resource collision.dat");
            }
            gzip = in.readAllBytes();
        }
        ByteBuffer payload = javaPayload(gzip);
        String referenceSha = sha256(payload.duplicate());
        GlobalCollisionMap reference = newMap(ByteBuffer.class, payload);

        // the native side, from the bytes and from a jar
        String key = SharedMapFile.fileKey(SharedMapFile.resourceKeyBytes(gzip), FORMAT);
        Path bytesDir = Files.createDirectory(work.resolve("bytes"));
        long bytesHandle = NativeCollision.openCollision(key, bytesDir.toString(), 0L, null, gzip);
        require(referenceSha.equals(fileSha256(bytesDir.resolve("collision-" + key + ".bin"))), "file built from the bytes has another payload digest");

        Path jarDir = Files.createDirectory(work.resolve("jar"));
        Path jar = jarDir.resolve("walker.jar");
        try (JarOutputStream out = new JarOutputStream(Files.newOutputStream(jar))) {
            out.putNextEntry(new JarEntry("com/tonic/services/pathfinder/collision.dat"));
            out.write(gzip);
            out.closeEntry();
        }
        Path jarFiles = Files.createDirectory(work.resolve("jar-files"));
        long jarHandle = NativeCollision.openCollision(key, jarFiles.toString(), 0L, jar.toString(), null);
        require(referenceSha.equals(fileSha256(jarFiles.resolve("collision-" + key + ".bin"))), "file built from the jar has another payload digest");
        NativeCollision.closeCollision(jarHandle);

        // a complete file is mapped without a resource
        long reopened = NativeCollision.openCollision(key, bytesDir.toString(), 0L, null, null);
        require(reopened != 0L, "a complete file was not mapped without a resource");
        GlobalCollisionMap again = newMap(long.class, reopened);
        for (int i = 0; i < 1000; i++) {
            require(reference.all((short) (3000 + i), (short) 3200, (byte) 0) == again.all((short) (3000 + i), (short) 3200, (byte) 0), "reopened file answers differently");
        }
        NativeCollision.closeCollision(reopened);

        // no complete file and no resource: the answer is 0 and nothing is written
        Path emptyFolder = Files.createDirectory(work.resolve("empty"));
        require(NativeCollision.openCollision(key, emptyFolder.toString(), 0L, null, null) == 0L, "an incomplete file without a resource did not answer 0");
        try (Stream<Path> written = Files.list(emptyFolder)) {
            require(written.count() == 0, "an open without a resource wrote into the folder");
        }

        // a file corrupted in place after the open: the queries declare no checked exception, so they answer 0, false and null
        int probeX = -1;
        int probeY = -1;
        for (int x = 3200; x < 3300 && probeX < 0; x++) {
            for (int y = 3200; y < 3300; y++) {
                if (reference.all((short) x, (short) y, (byte) 0) != 0 && reference.walkable((short) x, (short) y, (byte) 0)) {
                    probeX = x;
                    probeY = y;
                    break;
                }
            }
        }
        require(probeX >= 0, "no walkable tile near Lumbridge to probe");
        short probeShortX = (short) probeX;
        short probeShortY = (short) probeY;
        Path corruptFolder = Files.createDirectory(work.resolve("corrupt"));
        Path corruptFile = corruptFolder.resolve("collision-" + key + ".bin");
        Files.copy(bytesDir.resolve("collision-" + key + ".bin"), corruptFile);
        long corrupted = NativeCollision.openCollision(key, corruptFolder.toString(), 0L, null, null);
        require(corrupted != 0L, "a copy of the complete file was not mapped");
        require(NativeCollision.all(corrupted, probeShortX, probeShortY, (byte) 0) == reference.all(probeShortX, probeShortY, (byte) 0)
                && NativeCollision.walkable(corrupted, probeShortX, probeShortY, (byte) 0)
                && NativeCollision.nearestWalkable(corrupted, probeX, probeY, (byte) 0, 5) != null, "the copy answers differently before it is corrupted");
        try (RandomAccessFile file = new RandomAccessFile(corruptFile.toFile(), "rw")) {
            file.seek(HEADER); // the slot count, the first int of the payload's header
            file.writeInt(-1);
        }
        require(NativeCollision.all(corrupted, probeShortX, probeShortY, (byte) 0) == 0
                && !NativeCollision.walkable(corrupted, probeShortX, probeShortY, (byte) 0)
                && NativeCollision.n(corrupted, probeShortX, probeShortY, (byte) 0) == 0
                && NativeCollision.e(corrupted, probeShortX, probeShortY, (byte) 0) == 0
                && NativeCollision.nearestWalkable(corrupted, probeX, probeY, (byte) 0, 5) == null,
                "the queries did not answer 0, false and null on a corrupted file");
        NativeCollision.closeCollision(corrupted);

        // an owner nothing refers to any more gives its handle back, and a stale close never touches the map that took its slot
        long orphan = NativeCollision.openCollision(key, bytesDir.toString(), 0L, null, null);
        require(orphan != 0L, "a complete file was not mapped");
        newMap(long.class, orphan); // unreachable at once: its cleaner closes the handle once a collection finds it
        boolean released = false;
        for (int attempt = 0; attempt < 200 && !released; attempt++) {
            System.gc();
            try {
                NativeCollision.walkable(orphan, probeShortX, probeShortY, (byte) 0);
                Thread.sleep(50);
            } catch (IllegalStateException closed) {
                released = true;
            }
        }
        require(released, "the cleaner did not close the handle of a collected owner");
        long successor = NativeCollision.openCollision(key, bytesDir.toString(), 0L, null, null);
        NativeCollision.closeCollision(orphan); // a stale handle closed again, as an explicit close after the cleaner would
        require(successor != orphan && NativeCollision.walkable(successor, probeShortX, probeShortY, (byte) 0), "closing a stale handle touched the map that took its slot");
        NativeCollision.closeCollision(successor);

        // a million tiles
        GlobalCollisionMap facade = newMap(long.class, bytesHandle);
        SplittableRandom random = new SplittableRandom(SEED);
        for (int i = 0; i < TILES; i++) {
            Tile tile = tile(random, i);
            String field = differs(reference, facade, tile.x, tile.y, tile.z);
            if (field != null) {
                throw new Mismatch("at (" + tile.x + ", " + tile.y + ", " + tile.z + ") " + field);
            }
        }

        // the protocol Java opens a native map with, on a walker folder that does not exist yet: the first open asks
        // without a resource and gets 0, the second brings it and builds the file; the next openNative maps the complete
        // file with one open and no resource. The opener below records what each open is given.
        Path walkerFolder = Static.VITA_DIR.resolve("pathfinder");
        require(!Files.exists(walkerFolder), "the walker folder exists before the first openNative");
        String branch = "jar".equals(Walker.class.getResource("collision.dat").getProtocol()) ? "jar" : "bytes";
        List<String> opens = new ArrayList<>();
        SharedMapFile.NativeOpener counting = (keyHex, directory, nowMillis, jarPath, bytes) -> {
            opens.add(jarPath != null ? "jar" : bytes != null ? "bytes" : "none");
            return NativeCollision.openCollision(keyHex, directory, nowMillis, jarPath, bytes);
        };
        long builtHandle = SharedMapFile.openNative("collision.dat", FORMAT, counting);
        require(opens.equals(Arrays.asList("none", branch)), "the first openNative made the opens " + opens);
        Path built = walkerFolder.resolve("collision-" + key + ".bin");
        require(referenceSha.equals(fileSha256(built)), "the file SharedMapFile.openNative built has another payload digest");
        FileTime builtAt = Files.getLastModifiedTime(built);
        opens.clear();
        long mappedHandle = SharedMapFile.openNative("collision.dat", FORMAT, counting);
        require(opens.equals(Collections.singletonList("none")), "the second openNative made the opens " + opens);
        require(Files.getLastModifiedTime(built).equals(builtAt), "the second SharedMapFile.openNative rewrote the file");
        GlobalCollisionMap builtMap = newMap(long.class, builtHandle);
        GlobalCollisionMap mappedMap = newMap(long.class, mappedHandle);
        for (int i = 0; i < OPEN_NATIVE_TILES; i++) {
            Tile tile = tile(random, i);
            String field = differs(reference, builtMap, tile.x, tile.y, tile.z);
            if (field == null) {
                field = differs(reference, mappedMap, tile.x, tile.y, tile.z);
            }
            if (field != null) {
                throw new Mismatch("the map openNative opened differs at (" + tile.x + ", " + tile.y + ", " + tile.z + ") " + field);
            }
        }
        NativeCollision.closeCollision(builtHandle);
        NativeCollision.closeCollision(mappedHandle);

        // the production path: what Walker holds is the Java route, as the unit is on the Java path; it maps the file above
        System.setProperty("vitalite.unit.object-map", "java");
        PrintStream stdout = System.out;
        CollisionMap held;
        System.setOut(new PrintStream(OutputStream.nullOutputStream()));
        try {
            held = Walker.getCollisionMap();
        } finally {
            System.setOut(stdout);
        }
        require(held instanceof GlobalCollisionMap, "Walker holds " + held);
        GlobalCollisionMap walkerMap = (GlobalCollisionMap) held;
        for (int i = 0; i < PRODUCTION_TILES; i++) {
            Tile tile = tile(random, i);
            String field = differs(walkerMap, facade, tile.x, tile.y, tile.z);
            if (field != null) {
                throw new Mismatch("Walker's map at (" + tile.x + ", " + tile.y + ", " + tile.z + ") " + field);
            }
        }
        NativeCollision.closeCollision(bytesHandle);

        System.out.println("L3 collision-map: payload sha256 equal " + referenceSha + "; shared file header ok; built from bytes and from a jar, "
                + "reopened without a resource; no resource and no file answers 0 and writes nothing; a file corrupted in place answers 0, false and null; "
                + "a collected owner's handle is closed by its cleaner and a second close of it leaves the map that took its slot alone; " + TILES + "/" + TILES + " tiles equal; "
                + "SharedMapFile.openNative via " + branch + ": opens none then " + branch + " built on an empty folder, one open with none mapped it again without a rewrite, " + OPEN_NATIVE_TILES + " tiles equal each; "
                + "Walker's Java-route map over that file: " + PRODUCTION_TILES + " tiles equal to the native map");
        return 0;
    }

    /** A tile of the corpus: every fifth is on or next to a square border, one in ten in a busy part, the rest uniform. */
    private static Tile tile(SplittableRandom random, int index) {
        int x;
        int y;
        int z = random.nextInt(4);
        switch (index % 10) {
            case 0:
            case 5:
                x = (random.nextInt(128) << 6) + random.nextInt(-1, 2) + (random.nextBoolean() ? 63 : 0);
                y = random.nextInt(16384);
                if (random.nextBoolean()) {
                    int t = x;
                    x = Math.floorMod(y, 8192);
                    y = (Math.floorMod(t, 256) << 6) + random.nextInt(-1, 2) + (random.nextBoolean() ? 63 : 0) + random.nextInt(0, 256) * 64;
                }
                break;
            case 3:
            case 8: {
                int[] box = DENSE[random.nextInt(DENSE.length)];
                x = random.nextInt(box[0], box[1]);
                y = random.nextInt(box[2], box[3]);
                break;
            }
            case 9:
                // past the edges of the map, and the planes past its last
                x = pick(random, -3, -1, 0, 8190, 8191, 8192, 8193, 8200, random.nextInt(-40000, 40000));
                y = pick(random, -3, -1, 0, 1, 16383, 32766, 32767, 32768, random.nextInt(-40000, 70000));
                z = pick(random, -1, 0, 1, 2, 3, 4, 5, 7, 127, 128);
                break;
            default:
                x = random.nextInt(8192);
                y = random.nextInt(16384);
        }
        return new Tile((short) x, (short) y, (byte) z);
    }

    private static int pick(SplittableRandom random, int... values) {
        return values[random.nextInt(values.length)];
    }

    private static final class Tile {
        final short x;
        final short y;
        final byte z;

        Tile(short x, short y, byte z) {
            this.x = x;
            this.y = y;
            this.z = z;
        }
    }

    /** The first query the two maps answer differently, or null. */
    private static String differs(GlobalCollisionMap reference, GlobalCollisionMap other, short x, short y, byte z) {
        if (reference.all(x, y, z) != other.all(x, y, z)) {
            return "all";
        }
        if (reference.walkable(x, y, z) != other.walkable(x, y, z)) {
            return "walkable";
        }
        int packed = WorldPointUtil.compress(x & 0x3FFF, y & 0x7FFF, z & 7);
        if (reference.walkable(packed) != other.walkable(packed)) {
            return "walkable(packed)";
        }
        if (reference.n(x, y, z) != other.n(x, y, z)) {
            return "n";
        }
        if (reference.e(x, y, z) != other.e(x, y, z)) {
            return "e";
        }
        if (reference.s(x, y, z) != other.s(x, y, z)) {
            return "s";
        }
        if (reference.w(x, y, z) != other.w(x, y, z)) {
            return "w";
        }
        if (reference.ne(x, y, z) != other.ne(x, y, z)) {
            return "ne";
        }
        if (reference.nw(x, y, z) != other.nw(x, y, z)) {
            return "nw";
        }
        if (reference.se(x, y, z) != other.se(x, y, z)) {
            return "se";
        }
        if (reference.sw(x, y, z) != other.sw(x, y, z)) {
            return "sw";
        }
        if (reference.computedAll(x, y, z) != other.computedAll(x, y, z)) {
            return "computedAll";
        }
        if (!Arrays.equals(reference.nearestWalkableXY(x, y, z, 5), other.nearestWalkableXY(x, y, z, 5))) {
            return "nearestWalkableXY";
        }
        return null;
    }

    private static void require(boolean condition, String message) throws Mismatch {
        if (!condition) {
            throw new Mismatch(message);
        }
    }

    /** The payload the Java original builds from a gzip'd vcol resource: {@code GlobalCollisionMap.write} behind {@code SharedMapFile.build}. */
    private static ByteBuffer javaPayload(byte[] gzip) throws Exception {
        SparseBitSet bitSet = VcolCodec.readStream(new ByteArrayInputStream(gzip));
        Method write = GlobalCollisionMap.class.getDeclaredMethod("write", SparseBitSet.class, SharedMapFile.Output.class);
        write.setAccessible(true);
        return SharedMapFile.build(out ->
        {
            try {
                write.invoke(null, bitSet, out);
            } catch (InvocationTargetException e) {
                throw new IOException(e.getCause());
            } catch (IllegalAccessException e) {
                throw new IOException(e);
            }
        });
    }

    private static GlobalCollisionMap newMap(Class<?> parameter, Object argument) throws Exception {
        Constructor<GlobalCollisionMap> constructor = GlobalCollisionMap.class.getDeclaredConstructor(parameter);
        constructor.setAccessible(true);
        return constructor.newInstance(argument);
    }

    /** The SHA-256 of a shared file's payload, after checking its header: the magic and the layout version, little-endian. */
    private static String fileSha256(Path file) throws Exception {
        byte[] bytes = Files.readAllBytes(file);
        ByteBuffer header = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN);
        require(header.getInt(0) == MAGIC, "file " + file.getFileName() + " has the magic " + Integer.toHexString(header.getInt(0)));
        require(header.getInt(4) == FORMAT, "file " + file.getFileName() + " has the format " + header.getInt(4));
        return sha256(ByteBuffer.wrap(bytes, HEADER, bytes.length - HEADER));
    }

    private static String sha256(ByteBuffer data) throws Exception {
        MessageDigest digest = MessageDigest.getInstance("SHA-256");
        digest.update(data);
        StringBuilder hex = new StringBuilder(64);
        for (byte b : digest.digest()) {
            hex.append(Character.forDigit((b >> 4) & 0xF, 16)).append(Character.forDigit(b & 0xF, 16));
        }
        return hex.toString();
    }

    private static void delete(Path root) {
        try (Stream<Path> files = Files.walk(root)) {
            files.sorted(Comparator.reverseOrder()).forEach(file -> file.toFile().delete());
        } catch (IOException ignored) {
        }
    }
}
