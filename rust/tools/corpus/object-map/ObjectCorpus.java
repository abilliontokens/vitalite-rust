import com.tonic.Static;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeObjects;
import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.Walker;
import com.tonic.services.pathfinder.objects.ObjectMap;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.PrintStream;
import java.io.RandomAccessFile;
import java.lang.reflect.Constructor;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.attribute.FileTime;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.Comparator;
import java.util.List;
import java.util.SplittableRandom;
import java.util.jar.JarEntry;
import java.util.jar.JarOutputStream;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Stream;

/**
 * L3 corpus harness of the {@code object-map} unit: the Java original against the Rust library on the real
 * {@code objects.dat}, printing one verdict line.
 *
 * <p>The reference is the map the Java original builds from the resource ({@code ObjectMap.write} behind
 * {@code SharedMapFile.build}) and its payload's SHA-256. The native side opens the same bytes through
 * {@code NativeObjects.openObjects} in a temporary folder, once from the bytes and once from a jar file; the file it
 * writes must have the header of a shared file and a payload of that SHA-256, and be mapped again, with no resource
 * at all, as it stands. Then {@code getVersion} and {@code size}; a million tiles from a fixed seed (a part uniform over
 * x 0..8191, y 0..32767 and planes 0..15, a part the listed tiles themselves, a part their neighbours), and every tile
 * of 2,000 random 64x64 squares (half of them around listed tiles), each asked {@code hasObjects} and
 * {@code getObjects} of the reference and of the handle-backed map; then coordinates outside those ranges, which both
 * cut to the tile they alias. An open of an empty folder with no resource must answer 0 and write nothing, and a file
 * corrupted in place after the open (the tile count of its header made negative) makes {@code hasObjects}, {@code size}
 * and {@code version}, which declare no checked exception, answer false and 0 instead of throwing. An owner nothing
 * refers to any more has its handle closed by its cleaner after a collection, and closing that stale handle again
 * leaves the map that took its slot alone. Last, the production path: {@code ObjectMap.load()} on a walker folder that
 * does not exist yet, which asks the native side without a resource, gets 0, and brings the resource (the entry of the
 * jar it is in when it is in one, else its bytes) to a second open that builds the shared file under
 * {@code Static.VITA_DIR}; a second {@code load()} must map that complete file without rewriting it (the collision
 * harness counts the opens of this protocol). Both print their line of the same form and answer the same.
 *
 * <p>Nothing is written outside the temporary folder: {@code user.home} is pointed into it before VitaLite's classes
 * load, so {@code Static.VITA_DIR} is there too.
 *
 * <pre>
 * java -Dvitalite.native.lib=&lt;vitalite_jni&gt; -cp "&lt;printAllDepCp line&gt;" rust/tools/corpus/object-map/ObjectCorpus.java
 * </pre>
 */
public class ObjectCorpus {
    private static final int FORMAT = 1;
    private static final int HEADER = 8;
    private static final int MAGIC = 0x56504D46;
    private static final long SEED = 20261213L;
    private static final int TILES = 1_000_000;
    private static final int SQUARES = 2_000;
    private static final int WILD = 200_000;
    private static final Pattern LOADED = Pattern.compile("Mapped object map: (\\d+) coordinates in \\d+ms\\R?");

    private static class Mismatch extends Exception {
        Mismatch(String message) {
            super(message);
        }
    }

    public static void main(String[] args) throws Exception {
        Path work = Files.createTempDirectory("vitalite-object-corpus-");
        System.setProperty("user.home", work.resolve("home").toString());
        int exit;
        try {
            exit = run(work);
        } catch (Mismatch m) {
            System.out.println("L3 object-map: MISMATCH " + m.getMessage());
            exit = 1;
        } catch (Throwable t) {
            System.out.println("L3 object-map: FAILED " + t);
            t.printStackTrace(System.out);
            exit = 2;
        } finally {
            delete(work);
        }
        System.exit(exit);
    }

    private static int run(Path work) throws Throwable {
        if (!NativeBridge.available() || !NativeBridge.use("object-map")) {
            System.out.println("L3 object-map: FAILED natives are not bound (-Dvitalite.native.lib=<cdylib>)");
            return 2;
        }
        if (!Static.VITA_DIR.startsWith(work)) {
            System.out.println("L3 object-map: FAILED VITA_DIR " + Static.VITA_DIR + " is not under the temporary folder");
            return 2;
        }

        // the reference: the map the Java original builds from the resource
        byte[] dat;
        try (InputStream in = SharedMapFile.class.getResourceAsStream("objects.dat")) {
            if (in == null) {
                throw new IOException("Missing walker resource objects.dat");
            }
            dat = in.readAllBytes();
        }
        ByteBuffer payload = SharedMapFile.build(out -> ObjectMap.write(new ByteArrayInputStream(dat), out));
        String referenceSha = sha256(payload.duplicate());
        ObjectMap reference = newMap(ByteBuffer.class, payload);
        int[] listed = listedTiles(payload);

        // the native side, from the bytes and from a jar
        String key = SharedMapFile.fileKey(SharedMapFile.resourceKeyBytes(dat), FORMAT);
        Path bytesDir = Files.createDirectory(work.resolve("bytes"));
        long handle = NativeObjects.openObjects(key, bytesDir.toString(), 0L, null, dat);
        require(referenceSha.equals(fileSha256(bytesDir.resolve("objects-" + key + ".bin"))), "file built from the bytes has another payload digest");

        Path jar = Files.createDirectory(work.resolve("jar")).resolve("walker.jar");
        try (JarOutputStream out = new JarOutputStream(Files.newOutputStream(jar))) {
            out.putNextEntry(new JarEntry("com/tonic/services/pathfinder/objects.dat"));
            out.write(dat);
            out.closeEntry();
        }
        Path jarFiles = Files.createDirectory(work.resolve("jar-files"));
        long jarHandle = NativeObjects.openObjects(key, jarFiles.toString(), 0L, jar.toString(), null);
        require(referenceSha.equals(fileSha256(jarFiles.resolve("objects-" + key + ".bin"))), "file built from the jar has another payload digest");
        NativeObjects.closeObjects(jarHandle);

        // a complete file is mapped without a resource
        long reopened = NativeObjects.openObjects(key, bytesDir.toString(), 0L, null, null);
        require(reopened != 0L, "a complete file was not mapped without a resource");
        require(NativeObjects.size(reopened) == reference.size() && NativeObjects.version(reopened) == reference.getVersion(), "reopened file answers differently");
        NativeObjects.closeObjects(reopened);

        // no complete file and no resource: the answer is 0 and nothing is written
        Path emptyFolder = Files.createDirectory(work.resolve("empty"));
        require(NativeObjects.openObjects(key, emptyFolder.toString(), 0L, null, null) == 0L, "an incomplete file without a resource did not answer 0");
        try (Stream<Path> written = Files.list(emptyFolder)) {
            require(written.count() == 0, "an open without a resource wrote into the folder");
        }

        // a file corrupted in place after the open: the queries that declare no checked exception answer false and 0
        require(listed.length > 0, "the map lists no tile");
        int probeX = listed[0] & 8191;
        int probeY = (listed[0] >> 13) & 32767;
        int probeZ = (listed[0] >> 28) & 15;
        Path corruptFolder = Files.createDirectory(work.resolve("corrupt"));
        Path corruptFile = corruptFolder.resolve("objects-" + key + ".bin");
        Files.copy(bytesDir.resolve("objects-" + key + ".bin"), corruptFile);
        long corrupted = NativeObjects.openObjects(key, corruptFolder.toString(), 0L, null, null);
        require(corrupted != 0L, "a copy of the complete file was not mapped");
        require(NativeObjects.hasObjects(corrupted, probeX, probeY, probeZ) && NativeObjects.size(corrupted) == reference.size()
                && NativeObjects.version(corrupted) == reference.getVersion(), "the copy answers differently before it is corrupted");
        try (RandomAccessFile file = new RandomAccessFile(corruptFile.toFile(), "rw")) {
            file.seek(HEADER + 4); // the tile count, the second int of the payload's header
            file.writeInt(-1);
        }
        require(!NativeObjects.hasObjects(corrupted, probeX, probeY, probeZ) && NativeObjects.size(corrupted) == 0 && NativeObjects.version(corrupted) == 0,
                "the queries did not answer false and 0 on a corrupted file");
        NativeObjects.closeObjects(corrupted);

        // an owner nothing refers to any more gives its handle back, and a stale close never touches the map that took its slot
        long orphan = NativeObjects.openObjects(key, bytesDir.toString(), 0L, null, null);
        require(orphan != 0L, "a complete file was not mapped");
        newMap(long.class, orphan); // unreachable at once: its cleaner closes the handle once a collection finds it
        boolean released = false;
        for (int attempt = 0; attempt < 200 && !released; attempt++) {
            System.gc();
            try {
                NativeObjects.size(orphan);
                Thread.sleep(50);
            } catch (IllegalStateException closed) {
                released = true;
            }
        }
        require(released, "the cleaner did not close the handle of a collected owner");
        long successor = NativeObjects.openObjects(key, bytesDir.toString(), 0L, null, null);
        NativeObjects.closeObjects(orphan); // a stale handle closed again, as an explicit close after the cleaner would
        require(successor != orphan && NativeObjects.size(successor) == reference.size(), "closing a stale handle touched the map that took its slot");
        NativeObjects.closeObjects(successor);

        ObjectMap facade = newMap(long.class, handle);
        require(facade.getVersion() == reference.getVersion(), "version " + facade.getVersion() + " against " + reference.getVersion());
        require(facade.size() == reference.size(), "size " + facade.size() + " against " + reference.size());

        // a million tiles, and every tile of some squares
        SplittableRandom random = new SplittableRandom(SEED);
        for (int i = 0; i < TILES; i++) {
            int x;
            int y;
            int z;
            int kind = i % 10;
            if (kind < 4 || listed.length == 0) {
                x = random.nextInt(8192);
                y = random.nextInt(32768);
                z = random.nextInt(16);
            } else {
                int packed = listed[random.nextInt(listed.length)];
                x = packed & 8191;
                y = (packed >> 13) & 32767;
                z = (packed >> 28) & 15;
                if (kind >= 7) {
                    x = Math.max(0, Math.min(8191, x + random.nextInt(-2, 3)));
                    y = Math.max(0, Math.min(32767, y + random.nextInt(-2, 3)));
                }
            }
            check(reference, facade, x, y, z);
        }
        long squareTiles = 0;
        for (int i = 0; i < SQUARES; i++) {
            int sx;
            int sy;
            int z;
            if (i % 2 == 0 && listed.length > 0) {
                int packed = listed[random.nextInt(listed.length)];
                sx = (packed & 8191) >> 6;
                sy = ((packed >> 13) & 32767) >> 6;
                z = (packed >> 28) & 15;
            } else {
                sx = random.nextInt(128);
                sy = random.nextInt(512);
                z = random.nextInt(16);
            }
            for (int dx = 0; dx < 64; dx++) {
                for (int dy = 0; dy < 64; dy++) {
                    check(reference, facade, (sx << 6) + dx, (sy << 6) + dy, z);
                    squareTiles++;
                }
            }
        }

        // coordinates outside the ranges alias the tile their casts name
        for (int i = 0; i < WILD; i++) {
            int x = i % 3 == 0 ? random.nextInt() : random.nextInt(-70000, 70000);
            int y = i % 3 == 0 ? random.nextInt() : random.nextInt(-70000, 70000);
            int z = i % 3 == 0 ? random.nextInt() : random.nextInt(-300, 300);
            check(reference, facade, x, y, z);
        }
        NativeObjects.closeObjects(handle);

        // the production path: the first ObjectMap.load() builds the file (an open without a resource answers 0, the open
        // that brings it builds), the second maps the complete file with one open
        Path walkerFolder = Static.VITA_DIR.resolve("pathfinder");
        require(!Files.exists(walkerFolder), "the walker folder exists before the first load");
        String branch = "jar".equals(Walker.class.getResource("objects.dat").getProtocol()) ? "jar" : "bytes";
        ObjectMap loaded = load(reference);
        Path built = walkerFolder.resolve("objects-" + key + ".bin");
        require(Files.isRegularFile(built), "ObjectMap.load() did not leave " + built.getFileName());
        require(referenceSha.equals(fileSha256(built)), "the file ObjectMap.load() built has another payload digest");
        FileTime builtAt = Files.getLastModifiedTime(built);
        long builtSize = Files.size(built);
        ObjectMap loadedAgain = load(reference);
        require(Files.getLastModifiedTime(built).equals(builtAt) && Files.size(built) == builtSize, "the second ObjectMap.load() rewrote the file");
        for (int i = 0; i < 100_000; i++) {
            int packed = listed.length == 0 || i % 2 == 0 ? random.nextInt() : listed[random.nextInt(listed.length)];
            int x = packed & 8191;
            int y = (packed >> 13) & 32767;
            int z = (packed >> 28) & 15;
            check(reference, loaded, x, y, z);
            check(reference, loadedAgain, x, y, z);
        }

        System.out.println("L3 object-map: payload sha256 equal " + referenceSha + "; shared file header ok; built from bytes and from a jar, "
                + "reopened without a resource; no resource and no file answers 0 and writes nothing; a file corrupted in place answers false and 0; "
                + "a collected owner's handle is closed by its cleaner and a second close of it leaves the map that took its slot alone; version " + reference.getVersion() + ", size " + reference.size() + " equal; "
                + TILES + "/" + TILES + " tiles equal; " + SQUARES + " squares (" + squareTiles + " tiles) equal; " + WILD + " aliasing coordinates equal; "
                + "ObjectMap.load() via " + branch + ": built on an empty folder and mapped again without a rewrite, line and 100000 tiles equal each");
        return 0;
    }

    /** {@code ObjectMap.load()} with its line captured and checked against the reference map. */
    private static ObjectMap load(ObjectMap reference) throws Exception {
        PrintStream stdout = System.out;
        ByteArrayOutputStream said = new ByteArrayOutputStream();
        System.setOut(new PrintStream(said, true, StandardCharsets.UTF_8));
        ObjectMap loaded;
        try {
            loaded = ObjectMap.load();
        } finally {
            System.setOut(stdout);
        }
        String text = said.toString(StandardCharsets.UTF_8);
        Matcher line = LOADED.matcher(text);
        require(line.matches() && Integer.parseInt(line.group(1)) == reference.size(), "ObjectMap.load() said \"" + text.trim() + "\"");
        require(loaded.getVersion() == reference.getVersion() && loaded.size() == reference.size(), "ObjectMap.load() has version " + loaded.getVersion() + ", size " + loaded.size());
        return loaded;
    }

    private static void check(ObjectMap reference, ObjectMap other, int x, int y, int z) throws Mismatch {
        boolean has = reference.hasObjects(x, y, z);
        if (has != other.hasObjects(x, y, z)) {
            throw new Mismatch("hasObjects(" + x + ", " + y + ", " + z + ") native " + other.hasObjects(x, y, z) + " reference " + has);
        }
        List<Integer> ids = reference.getObjects(x, y, z);
        List<Integer> found = other.getObjects(x, y, z);
        if (!ids.equals(found)) {
            throw new Mismatch("getObjects(" + x + ", " + y + ", " + z + ") native " + found + " reference " + ids);
        }
    }

    /** The packed coordinates the payload lists: its header, then that many little-endian ints. */
    private static int[] listedTiles(ByteBuffer payload) {
        ByteBuffer ints = payload.duplicate().order(ByteOrder.LITTLE_ENDIAN);
        int tiles = ints.getInt(4);
        int[] coordinates = new int[tiles];
        for (int i = 0; i < tiles; i++) {
            coordinates[i] = ints.getInt(16 + 4 * i);
        }
        return coordinates;
    }

    private static void require(boolean condition, String message) throws Mismatch {
        if (!condition) {
            throw new Mismatch(message);
        }
    }

    private static ObjectMap newMap(Class<?> parameter, Object argument) throws Exception {
        Constructor<ObjectMap> constructor = ObjectMap.class.getDeclaredConstructor(parameter);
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
