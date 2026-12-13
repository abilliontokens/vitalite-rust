import com.tonic.model.Artifact;
import com.tonic.model.Libs;
import com.tonic.patch.PatchApplier;
import com.tonic.util.ArtifactReader;
import com.tonic.vitalite.Main;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.InputStream;
import java.io.PrintStream;
import java.lang.reflect.Field;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

/**
 * Corpus writer for the patch-applier port (L3): loads the real {@code repository2} jars the way
 * {@code Main.loadArtifacts} does (the RuneLite jars into the runelite bucket, the {@code injected-client}
 * jar's top-level classes as the gamepack, through the real {@code ArtifactReader}), runs the real
 * production {@code PatchApplier.applyPatches()} over the real {@code com/tonic/patches.zip} resource, and
 * writes what it did next to the originals, for {@code patch-applier-corpus} (the Rust side) to compare.
 *
 * <p>The jars are copied into a scratch home first ({@code -Duser.home=<scratch>}), so that {@code Main} and
 * {@code Static} never touch the user's {@code ~/.runelite}. Output, in {@code <out>}: {@code corpus.bin}
 * (per class: bucket byte 0 = gamepack, 1 = runelite; modified-UTF name; int length; bytes),
 * {@code expected.txt} (per class: bucket TAB name TAB SHA-256 before TAB SHA-256 after), {@code stdout.txt}
 * and {@code stderr.txt} (the lines {@code applyPatches} printed), and {@code meta.txt} (the SHA-256 of the
 * patches resource that was read, the elapsed milliseconds).
 *
 * <pre>
 * java -Duser.home=&lt;scratch&gt; -cp "&lt;src/main/resources&gt;;&lt;classpath&gt;" PatchCorpus.java &lt;out&gt; &lt;real repository2&gt;
 * </pre>
 */
public class PatchCorpus {
    public static void main(String[] args) throws Exception {
        Path out = Paths.get(args[0]);
        Path realRepo = Paths.get(args[1]);
        Files.createDirectories(out);

        Path repo = Paths.get(System.getProperty("user.home"), ".runelite", "vitalite", "repository2");
        Files.createDirectories(repo);
        try (var jars = Files.list(realRepo)) {
            for (Path jar : (Iterable<Path>) jars::iterator) {
                if (jar.getFileName().toString().endsWith(".jar")) {
                    Files.copy(jar, repo.resolve(jar.getFileName()), StandardCopyOption.REPLACE_EXISTING);
                }
            }
        }
        if (!repo.equals(Main.REPOSITORY_DIR)) {
            throw new IllegalStateException(repo + " is not Main.REPOSITORY_DIR " + Main.REPOSITORY_DIR);
        }

        // Main.loadArtifacts: every jar but the filtered ones; the gamepack is the injected-client jar
        File[] files = repo.toFile().listFiles(f -> f.getName().endsWith(".jar")
                && !f.getName().contains("guice") && !f.getName().contains("javax")
                && !f.getName().contains("guava") && !f.getName().contains("logback-core")
                && !f.getName().contains("logback-classic") && !f.getName().contains("slf4j-api"));
        URL[] urls = new URL[files.length];
        String gamepackUrl = null;
        for (int i = 0; i < files.length; i++) {
            urls[i] = files[i].toURI().toURL();
            if (files[i].getName().startsWith("injected-client-")) {
                gamepackUrl = files[i].toURI().toString();
            }
        }
        if (gamepackUrl == null) {
            throw new IllegalStateException("no injected-client jar in " + repo);
        }
        Libs libs = newLibs();
        ArtifactReader.read(libs, urls, gamepackUrl);
        Main.LIBS = libs;

        Map<String, byte[]>[] buckets = bucketsOf(libs);
        Map<String, String> before = new HashMap<>();
        for (int b = 0; b < 2; b++) {
            for (var e : buckets[b].entrySet()) {
                before.put(b + "\t" + e.getKey(), sha256(e.getValue()));
            }
        }
        try (DataOutputStream bin = new DataOutputStream(new BufferedOutputStream(Files.newOutputStream(out.resolve("corpus.bin"))))) {
            for (int b = 0; b < 2; b++) {
                for (var e : new TreeMap<>(buckets[b]).entrySet()) {
                    bin.writeByte(b);
                    bin.writeUTF(e.getKey());
                    bin.writeInt(e.getValue().length);
                    bin.write(e.getValue());
                }
            }
        }

        // the real thing, with its output captured
        ByteArrayOutputStream capOut = new ByteArrayOutputStream();
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevOut = System.out;
        PrintStream prevErr = System.err;
        System.setOut(new PrintStream(capOut, true, "UTF-8"));
        System.setErr(new PrintStream(capErr, true, "UTF-8"));
        long start = System.nanoTime();
        try {
            PatchApplier.applyPatches();
        } finally {
            System.setOut(prevOut);
            System.setErr(prevErr);
        }
        long millis = (System.nanoTime() - start) / 1_000_000;

        int changed = 0;
        List<String> lines = new ArrayList<>();
        for (int b = 0; b < 2; b++) {
            for (var e : new TreeMap<>(buckets[b]).entrySet()) {
                String key = b + "\t" + e.getKey();
                String after = sha256(e.getValue());
                if (!after.equals(before.get(key))) {
                    changed++;
                }
                lines.add(key + "\t" + before.get(key) + "\t" + after);
            }
        }
        Files.write(out.resolve("expected.txt"), lines, StandardCharsets.UTF_8);
        Files.write(out.resolve("stdout.txt"), capOut.toByteArray());
        Files.write(out.resolve("stderr.txt"), capErr.toByteArray());
        byte[] resource;
        try (InputStream in = com.tonic.VitaLite.class.getResourceAsStream("patches.zip")) {
            resource = in.readAllBytes();
        }
        Files.write(out.resolve("meta.txt"), List.of("patches.zip sha256 " + sha256(resource),
                "applyPatches millis " + millis, "classes " + lines.size(), "changed " + changed));
        System.out.println("classes=" + lines.size() + " changed=" + changed + " applyPatches=" + millis + "ms");
        System.out.print(capOut.toString("UTF-8"));
        System.out.print(capErr.toString("UTF-8").lines().limit(5).reduce("", (a, l) -> a + l + "\n"));
    }

    /** A {@code Libs} without its constructor, which would download the gamepack. */
    private static Libs newLibs() throws Exception {
        Field unsafeField = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        unsafeField.setAccessible(true);
        Object unsafe = unsafeField.get(null);
        Libs libs = (Libs) unsafe.getClass().getMethod("allocateInstance", Class.class).invoke(unsafe, Libs.class);
        for (String name : new String[] {"other", "runelite", "gamepack", "gamepackClean"}) {
            set(libs, name, new Artifact());
        }
        set(libs, "classCerts", new HashMap<>());
        set(libs, "urls", new HashMap<>());
        return libs;
    }

    private static void set(Libs libs, String name, Object value) throws Exception {
        Field f = Libs.class.getDeclaredField(name);
        f.setAccessible(true);
        f.set(libs, value);
    }

    @SuppressWarnings("unchecked")
    private static Map<String, byte[]>[] bucketsOf(Libs libs) {
        return new Map[] {libs.getGamepack().classes, libs.getRunelite().classes};
    }

    private static String sha256(byte[] data) throws Exception {
        StringBuilder sb = new StringBuilder();
        for (byte b : MessageDigest.getInstance("SHA-256").digest(data)) {
            sb.append(String.format("%02x", b));
        }
        return sb.toString();
    }
}
