import com.tonic.util.asm.SignerMapper;

import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Random;
import java.util.stream.Stream;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * Corpus writer for the signer-mapper port: runs the real {@code SignerMapper.scanClassBytes} over
 * class files and writes what it answers next to the class bytes, for {@code signer-mapper-corpus}
 * (the Rust side) to compare. Output, in {@code <out>}: {@code corpus.bin} (a big-endian int length
 * and the bytes, per class) and {@code expected.txt} (per class: label TAB "OK" and the sorted names
 * escaped like SeamJson, or label TAB "ERR" and the exception class).
 *
 * <pre>
 * java SignerCorpus.java jars  &lt;out&gt; &lt;jar-or-dir&gt;...            every .class of every jar
 * java SignerCorpus.java dir   &lt;out&gt; &lt;dir-with-.class-files&gt;...  every loose .class file
 * java SignerCorpus.java fuzz  &lt;out&gt; &lt;seed&gt; &lt;count&gt; &lt;jar-or-dir&gt;...  mutated copies of sampled classes
 * </pre>
 */
public class SignerCorpus {
    private static DataOutputStream bin;
    private static PrintWriter expected;
    private static int count;
    private static int errors;

    public static void main(String[] args) throws Exception {
        Path out = Paths.get(args[1]);
        Files.createDirectories(out);
        bin = new DataOutputStream(new BufferedOutputStream(Files.newOutputStream(out.resolve("corpus.bin")), 1 << 20));
        expected = new PrintWriter(Files.newBufferedWriter(out.resolve("expected.txt"), StandardCharsets.UTF_8));
        switch (args[0]) {
            case "jars":
                for (int i = 2; i < args.length; i++) {
                    for (Path jar : listJars(Paths.get(args[i]))) {
                        readJar(jar, null);
                    }
                }
                break;
            case "dir":
                for (int i = 2; i < args.length; i++) {
                    try (Stream<Path> s = Files.walk(Paths.get(args[i]))) {
                        List<Path> files = new ArrayList<>();
                        s.filter(p -> p.toString().endsWith(".class")).sorted().forEach(files::add);
                        for (Path f : files) {
                            record(f.toString(), Files.readAllBytes(f));
                        }
                    }
                }
                break;
            case "fuzz":
                fuzz(Long.parseLong(args[2]), Integer.parseInt(args[3]), Arrays.copyOfRange(args, 4, args.length));
                break;
            default:
                throw new IllegalArgumentException(args[0]);
        }
        bin.close();
        expected.close();
        System.out.println("classes=" + count + " javaErrors=" + errors);
    }

    private static List<Path> listJars(Path p) throws IOException {
        List<Path> jars = new ArrayList<>();
        if (Files.isDirectory(p)) {
            try (Stream<Path> s = Files.walk(p)) {
                s.filter(f -> f.toString().endsWith(".jar")).sorted().forEach(jars::add);
            }
        } else {
            jars.add(p);
        }
        return jars;
    }

    /** Every .class entry of the jar; with {@code sink} they are collected instead of recorded. */
    private static void readJar(Path jar, List<byte[]> sink) throws IOException {
        try (InputStream in = Files.newInputStream(jar); ZipInputStream zis = new ZipInputStream(in)) {
            ZipEntry e;
            while ((e = zis.getNextEntry()) != null) {
                if (e.isDirectory() || !e.getName().endsWith(".class")) {
                    continue;
                }
                ByteArrayOutputStream baos = new ByteArrayOutputStream();
                zis.transferTo(baos);
                if (sink != null) {
                    sink.add(baos.toByteArray());
                } else {
                    record(jar.getFileName() + "!" + e.getName(), baos.toByteArray());
                }
            }
        }
    }

    private static void fuzz(long seed, int n, String[] sources) throws IOException {
        List<byte[]> pool = new ArrayList<>();
        for (String s : sources) {
            Path p = Paths.get(s);
            if (Files.isDirectory(p) && !listJarsQuiet(p)) {
                try (Stream<Path> w = Files.walk(p)) {
                    List<Path> files = new ArrayList<>();
                    w.filter(f -> f.toString().endsWith(".class")).sorted().forEach(files::add);
                    for (Path f : files) {
                        pool.add(Files.readAllBytes(f));
                    }
                }
            } else {
                for (Path jar : listJars(p)) {
                    readJar(jar, pool);
                }
            }
        }
        Random rnd = new Random(seed);
        for (int i = 0; i < n; i++) {
            byte[] base = pool.get(rnd.nextInt(pool.size()));
            byte[] m = base.clone();
            String how;
            switch (rnd.nextInt(6)) {
                case 0: { // truncate
                    int len = rnd.nextInt(base.length + 1);
                    m = Arrays.copyOf(base, len);
                    how = "trunc" + len;
                    break;
                }
                case 1: { // one byte to a random value
                    int at = rnd.nextInt(base.length);
                    m[at] = (byte) rnd.nextInt(256);
                    how = "set" + at;
                    break;
                }
                case 2: { // one byte to an extreme
                    int at = rnd.nextInt(base.length);
                    byte[] ext = {0, (byte) 0xFF, (byte) 0x7F, (byte) 0x80, 1};
                    m[at] = ext[rnd.nextInt(ext.length)];
                    how = "ext" + at;
                    break;
                }
                case 3: { // a few bytes in the first 300 (header, constant pool start)
                    for (int k = 0; k < 3; k++) {
                        m[rnd.nextInt(Math.min(300, base.length))] = (byte) rnd.nextInt(256);
                    }
                    how = "head";
                    break;
                }
                case 4: { // several bytes anywhere
                    for (int k = 0; k < 1 + rnd.nextInt(8); k++) {
                        m[rnd.nextInt(base.length)] = (byte) rnd.nextInt(256);
                    }
                    how = "multi";
                    break;
                }
                default: { // a run of one value
                    int at = rnd.nextInt(base.length);
                    int len = Math.min(base.length - at, 1 + rnd.nextInt(16));
                    byte v = (byte) rnd.nextInt(256);
                    for (int k = 0; k < len; k++) {
                        m[at + k] = v;
                    }
                    how = "run" + at;
                    break;
                }
            }
            record("fuzz" + i + ":" + how, m);
        }
    }

    private static boolean listJarsQuiet(Path dir) throws IOException {
        try (Stream<Path> s = Files.walk(dir)) {
            return s.anyMatch(f -> f.toString().endsWith(".jar"));
        }
    }

    private static void record(String label, byte[] cls) throws IOException {
        bin.writeInt(cls.length);
        bin.write(cls);
        String answer;
        try {
            String[] names = SignerMapper.scanClassBytes(cls);
            Arrays.sort(names);
            StringBuilder sb = new StringBuilder("OK");
            for (String n : names) {
                sb.append('\t').append(escape(n));
            }
            answer = sb.toString();
        } catch (Throwable t) {
            errors++;
            StackTraceElement[] trace = t.getStackTrace();
            StringBuilder sites = new StringBuilder();
            int shown = 0;
            for (StackTraceElement e : trace) {
                if (e.getClassName().startsWith("org.objectweb.asm") && shown++ < 4) {
                    sites.append(sites.length() == 0 ? "" : "<").append(e.getClassName().replaceAll(".*\\.", "")).append('.').append(e.getMethodName()).append(':').append(e.getLineNumber());
                }
            }
            String where = sites.length() == 0 ? (trace.length > 0 ? trace[0].toString() : "?") : sites.toString();
            answer = "ERR\t" + t.getClass().getName() + "\t" + where;
        }
        expected.println(label.replace('\t', ' ') + "\t" + answer);
        count++;
    }

    /** {@code SeamJson.escapeString}. */
    static String escape(String s) {
        StringBuilder sb = new StringBuilder("\"");
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '"') {
                sb.append("\\\"");
            } else if (c == '\\') {
                sb.append("\\\\");
            } else if (c < 0x20 || c > 0x7E) {
                sb.append(String.format("\\u%04x", (int) c));
            } else {
                sb.append(c);
            }
        }
        return sb.append('"').toString();
    }
}
