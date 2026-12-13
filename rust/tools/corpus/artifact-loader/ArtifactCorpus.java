import com.tonic.util.ArtifactReader;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Enumeration;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import java.util.zip.ZipOutputStream;

/**
 * Corpus writer for the artifact-loader port: runs the real {@code ArtifactReader.readRepoAndGamepackFlat}
 * over a repository folder and writes the lines it returns to {@code <out>/expected.txt}, for
 * {@code artifact-loader-corpus} (the Rust side) to compare: {@code JAR:}, {@code RL:}, {@code OTHER:},
 * {@code GP:} and {@code CERT:} lines, then {@code STDERR:} lines, or {@code EXC:class|message} when the
 * load ended with an exception; a {@code #} line notes the time it took.
 *
 * <pre>
 * java ArtifactCorpus.java load   &lt;repo-dir&gt; &lt;out&gt; &lt;gamepack-jar&gt;   the folder as it is
 * java ArtifactCorpus.java tamper &lt;repo-dir&gt; &lt;out&gt; &lt;gamepack-jar&gt;   a copy of the signed client jar
 *                                                                   with one byte of one class flipped, alone
 *                                                                   in &lt;out&gt;/repo (what the Rust side loads)
 * </pre>
 */
public class ArtifactCorpus {
    public static void main(String[] args) throws Exception {
        if (args.length != 4) {
            System.err.println("usage: java ArtifactCorpus.java load|tamper <repo-dir> <out> <gamepack-jar>");
            System.exit(2);
        }
        Path repo = Paths.get(args[1]);
        Path out = Paths.get(args[2]);
        Path gamepack = Paths.get(args[3]).toAbsolutePath();
        Files.createDirectories(out);
        if (args[0].equals("tamper")) {
            Path signed = repo.resolve(signedClient(repo));
            repo = out.resolve("repo");
            Files.createDirectories(repo);
            tamper(signed, repo.resolve(signed.getFileName()));
        }

        PrintStream prevErr = System.err;
        ByteArrayOutputStream captured = new ByteArrayOutputStream();
        System.setErr(new PrintStream(captured, true, StandardCharsets.UTF_8));
        List<String> lines = new ArrayList<>();
        long started = System.nanoTime();
        try {
            for (String item : ArtifactReader.readRepoAndGamepackFlat(repo.toString(), gamepack.toUri().toURL().toString())) {
                lines.add(item);
            }
        } catch (Throwable t) {
            lines.add("EXC:" + t.getClass().getName() + "|" + t.getMessage());
        } finally {
            System.setErr(prevErr);
        }
        long millis = (System.nanoTime() - started) / 1_000_000;
        for (String line : captured.toString(StandardCharsets.UTF_8).split("\\R")) {
            if (!line.isEmpty()) {
                lines.add("STDERR:" + line);
            }
        }
        lines.add("# java " + millis + "ms");
        Files.write(out.resolve("expected.txt"), lines, StandardCharsets.UTF_8);
        System.out.println(lines.size() + " lines -> " + out.resolve("expected.txt") + " (" + millis + "ms)");
    }

    /** The jar of the folder that carries a signature block. */
    private static String signedClient(Path repo) throws Exception {
        try (var files = Files.list(repo)) {
            for (Path p : (Iterable<Path>) files.sorted()::iterator) {
                if (p.toString().endsWith(".jar")) {
                    try (ZipFile zf = new ZipFile(p.toFile())) {
                        for (Enumeration<? extends ZipEntry> en = zf.entries(); en.hasMoreElements(); ) {
                            if (en.nextElement().getName().toUpperCase().matches("META-INF/[^/]+\\.RSA")) {
                                return p.getFileName().toString();
                            }
                        }
                    }
                }
            }
        }
        throw new IllegalStateException("no signed jar in " + repo);
    }

    /** The same entries, with the last-but-five byte of the first class flipped. */
    private static void tamper(Path from, Path to) throws Exception {
        boolean done = false;
        try (ZipFile zf = new ZipFile(from.toFile()); ZipOutputStream zo = new ZipOutputStream(Files.newOutputStream(to))) {
            for (Enumeration<? extends ZipEntry> en = zf.entries(); en.hasMoreElements(); ) {
                ZipEntry e = en.nextElement();
                byte[] data = e.isDirectory() ? new byte[0] : zf.getInputStream(e).readAllBytes();
                if (!done && e.getName().endsWith(".class") && data.length > 20) {
                    data[data.length - 5] ^= 1;
                    done = true;
                }
                zo.putNextEntry(new ZipEntry(e.getName()));
                zo.write(data);
                zo.closeEntry();
            }
        }
    }
}
