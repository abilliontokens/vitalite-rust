import com.tonic.seams.TrajectorySeam;
import com.tonic.services.mouserecorder.MouseDataPoint;

import java.io.BufferedOutputStream;
import java.io.BufferedWriter;
import java.io.DataOutputStream;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.ObjectInputStream;
import java.io.ObjectOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;

/**
 * Corpus run of the {@code trajectory} port over a legacy {@code trajectories.dat} (L3): walks the file the way
 * {@code TrajectoryService.loadFromFile} does, asks the Java generator for a few hundred movements against what it
 * holds, and writes the records, the movements and Java's answers next to each other, for {@code trajectory-corpus}
 * (the Rust side) to run through the port and compare. Only counts are ever printed: the records of a real file
 * are user data and are written nowhere but {@code <out>}, which the caller deletes.
 *
 * <pre>
 * java -cp &lt;classpath&gt; LegacyCorpus.java synth &lt;file.dat&gt; &lt;records&gt; &lt;seed&gt;
 *     writes a legacy file the way saveToFile does, from seeded human-looking paths (for a machine without a real one)
 * java -cp &lt;classpath&gt; LegacyCorpus.java walk &lt;out&gt; &lt;file.dat&gt; &lt;scenarios&gt; &lt;seed&gt; [random]
 *     writes {@code <out>/corpus.bin} and {@code <out>/expected.txt}; half the scenarios are one movement through
 *     {@code TrajectorySeam.generateFromLegacyFile} (and so through the legacy reader), the others are runs of 2-8
 *     movements through {@code generateSeries}, in rapid mode, in the same millisecond and with records added between;
 *     with {@code random} each scenario draws its whole config (counts, thresholds, sigmas, chances, noise name)
 *     from a table of plausible and edge values instead of cycling the 15 presets
 * </pre>
 * The classpath is the line {@code gradlew -q -I rust\tools\print-classpath.gradle printAllDepCp} prints.
 */
public class LegacyCorpus {
    private static final long EPOCH = 1_700_000_000_000L;
    private static final int[] DEFAULT_INTS = {3, 5, 5, 250, 50, 120, 1800, 100, 200, 1, 1};
    private static final double[] DEFAULT_DOUBLES = {1.5, 2.0, 0.7, 0.3, 0.15, 0.6, 0.0};
    /** Distances worth a draw of their own: the analyzer's bucket edges and the generator's thresholds, each side. */
    private static final int[] EDGE_DISTANCES = {0, 1, 14, 15, 16, 49, 50, 51, 99, 100, 101, 119, 120, 121, 149, 150, 151,
            199, 200, 201, 299, 300, 301, 499, 500, 501, 650};
    private static final long[] TIME_STEPS = {0, 0, 1, 10, 100, 900, 1799, 1800, 1801, 5000, 60_000};
    private static final int PRESETS = 15;

    public static void main(String[] args) throws Exception {
        switch (args[0]) {
            case "synth":
                synth(Paths.get(args[1]), Integer.parseInt(args[2]), Long.parseLong(args[3]));
                break;
            case "walk":
                walk(Paths.get(args[1]), Paths.get(args[2]), Integer.parseInt(args[3]), Long.parseLong(args[4]),
                        args.length > 5 && args[5].equals("random"));
                break;
            default:
                throw new IllegalArgumentException(args[0]);
        }
    }

    // ---------------------------------------------------------------------------------------------- synth

    private static void synth(Path file, int records, long seed) throws IOException {
        Random r = new Random(seed);
        long clock = EPOCH;
        List<List<MouseDataPoint>> all = new ArrayList<>();
        for (int i = 0; i < records; i++) {
            clock += 2_000 + r.nextInt(40_000);
            all.add(path(r, i, clock));
        }
        try (ObjectOutputStream out = new ObjectOutputStream(new FileOutputStream(file.toFile()))) {
            out.writeInt(all.size());
            for (List<MouseDataPoint> points : all) {
                out.writeObject(new ArrayList<>(points));
            }
        }
        System.out.println("wrote " + all.size() + " records");
    }

    /** One recorded movement: a curved, eased path with a pixel of jitter, packets of 6-20 ms, some sharing a stamp. */
    private static List<MouseDataPoint> path(Random r, int index, long t0) {
        int sx = r.nextInt(765);
        int sy = r.nextInt(503);
        double distance = r.nextInt(8) == 0 ? 3 + r.nextInt(40) : 30 + r.nextInt(680);
        double angle = r.nextDouble() * 2 * Math.PI;
        int ex = clamp(sx + (int) Math.round(distance * Math.cos(angle)), 764);
        int ey = clamp(sy + (int) Math.round(distance * Math.sin(angle)), 502);
        List<MouseDataPoint> points = new ArrayList<>();
        if (index % 53 == 7) {
            points.add(new MouseDataPoint(sx, sy, t0));
            points.add(new MouseDataPoint(ex, ey, t0 + 40 + r.nextInt(200)));
            return points;
        }
        if (index % 89 == 11) {
            long t = t0;
            for (int i = 0; i < 6 + r.nextInt(10); i++) {
                points.add(new MouseDataPoint(sx, sy, t));
                t += 40 + r.nextInt(60);
            }
            return points;
        }
        double length = Math.hypot(ex - sx, ey - sy);
        int n = Math.min(70, 4 + (int) (length / 11) + r.nextInt(6));
        double bend = (r.nextDouble() - 0.5) * 0.7;
        double cx = (sx + ex) / 2.0 - bend * (ey - sy);
        double cy = (sy + ey) / 2.0 + bend * (ex - sx);
        long duration = 110 + (long) (length * (0.7 + r.nextDouble() * 0.9)) + r.nextInt(120);
        boolean pause = index % 41 == 3;
        long last = t0;
        for (int i = 0; i < n; i++) {
            double f = i / (double) (n - 1);
            double s = f * f * (3 - 2 * f);
            double u = 1 - s;
            int x = (int) Math.round(u * u * sx + 2 * u * s * cx + s * s * ex);
            int y = (int) Math.round(u * u * sy + 2 * u * s * cy + s * s * ey);
            if (i > 0 && i < n - 1 && r.nextInt(10) < 3) {
                x += r.nextInt(3) - 1;
                y += r.nextInt(3) - 1;
            }
            long t = i == n - 1 ? t0 + duration : t0 + (long) (duration * f);
            if (i > 0 && r.nextInt(12) == 0) {
                t = last;
            }
            if (pause && i == n / 2) {
                t += 1_500;
            }
            t = Math.max(t, last);
            last = t;
            points.add(new MouseDataPoint(x, y, t));
        }
        return points;
    }

    private static int clamp(int v, int max) {
        return Math.max(0, Math.min(max, v));
    }

    // ---------------------------------------------------------------------------------------------- walk

    private static void walk(Path out, Path file, int scenarios, long seed, boolean random) throws Exception {
        Files.createDirectories(out);
        if (!Files.isRegularFile(file)) {
            System.out.println("no legacy file at the given path: nothing to walk");
            System.exit(3);
        }
        List<List<MouseDataPoint>> records = read(file);
        int[] counts = new int[records.size()];
        int total = 0;
        for (int i = 0; i < counts.length; i++) {
            counts[i] = records.get(i).size();
            total += counts[i];
        }
        int[] xs = new int[total];
        int[] ys = new int[total];
        long[] ts = new long[total];
        int at = 0;
        for (List<MouseDataPoint> record : records) {
            for (MouseDataPoint p : record) {
                xs[at] = p.getX();
                ys[at] = p.getY();
                ts[at++] = p.getTimestampMillis();
            }
        }
        Random r = new Random(seed);
        int javaErrors = 0;
        int walkMismatches = 0;
        try (DataOutputStream bin = new DataOutputStream(new BufferedOutputStream(
                Files.newOutputStream(out.resolve("corpus.bin")), 1 << 20));
             BufferedWriter expected = Files.newBufferedWriter(out.resolve("expected.txt"), StandardCharsets.UTF_8)) {
            bin.writeInt(0x54524A43);
            bin.writeInt(counts.length);
            for (int c : counts) {
                bin.writeInt(c);
            }
            bin.writeInt(total);
            for (int i = 0; i < total; i++) {
                bin.writeInt(xs[i]);
                bin.writeInt(ys[i]);
                bin.writeLong(ts[i]);
            }
            bin.writeInt(scenarios);
            for (int s = 0; s < scenarios; s++) {
                int preset = s % PRESETS;
                int[] ints = DEFAULT_INTS.clone();
                double[] doubles = DEFAULT_DOUBLES.clone();
                String noise = random ? randomConfig(r, ints, doubles) : preset(preset, ints, doubles);
                long scenarioSeed = r.nextLong();
                boolean single = s % 2 == 0;
                int calls = single ? 1 : 2 + r.nextInt(7);
                int[] sx = new int[calls];
                int[] sy = new int[calls];
                int[] ex = new int[calls];
                int[] ey = new int[calls];
                long[] at0 = new long[calls];
                int[] addCounts = new int[calls];
                List<MouseDataPoint> added = new ArrayList<>();
                long t = EPOCH + 100_000_000L + r.nextInt(1_000_000);
                if (random && r.nextInt(20) == 0) {
                    t = r.nextInt(3) * 1000L;
                }
                for (int k = 0; k < calls; k++) {
                    t += TIME_STEPS[r.nextInt(TIME_STEPS.length)];
                    if (k > 0 && r.nextInt(10) < 7) {
                        sx[k] = ex[k - 1];
                        sy[k] = ey[k - 1];
                    } else {
                        sx[k] = r.nextInt(765);
                        sy[k] = r.nextInt(503);
                    }
                    int d = r.nextInt(3) == 0 ? EDGE_DISTANCES[r.nextInt(EDGE_DISTANCES.length)] : r.nextInt(900);
                    double angle = r.nextDouble() * 2 * Math.PI;
                    ex[k] = sx[k] + (int) Math.round(d * Math.cos(angle));
                    ey[k] = sy[k] + (int) Math.round(d * Math.sin(angle));
                    at0[k] = t;
                    if (!single && !records.isEmpty() && r.nextInt(100) < 35) {
                        List<MouseDataPoint> copy = records.get(r.nextInt(records.size()));
                        addCounts[k] = copy.size();
                        added.addAll(copy);
                    }
                }
                int[] ax = new int[added.size()];
                int[] ay = new int[added.size()];
                long[] atime = new long[added.size()];
                for (int i = 0; i < ax.length; i++) {
                    ax[i] = added.get(i).getX();
                    ay[i] = added.get(i).getY();
                    atime[i] = added.get(i).getTimestampMillis();
                }
                String answer;
                if (single) {
                    answer = TrajectorySeam.generateFromLegacyFile(file.toString(), sx[0], sy[0], ex[0], ey[0], at0[0],
                            scenarioSeed, ints, doubles, noise);
                    String viaArrays = TrajectorySeam.generateSeries(counts, xs, ys, ts, sx, sy, ex, ey, at0,
                            new int[0], new int[0], new int[0], new long[0], scenarioSeed, ints, doubles, noise);
                    if (!answer.equals(viaArrays)) {
                        walkMismatches++;
                    }
                } else {
                    answer = TrajectorySeam.generateSeries(counts, xs, ys, ts, sx, sy, ex, ey, at0, addCounts, ax, ay,
                            atime, scenarioSeed, ints, doubles, noise);
                }
                if (answer.contains("\"error\":{") || answer.startsWith("{\"invalidInput\"")) {
                    javaErrors++;
                }
                bin.writeLong(scenarioSeed);
                for (int v : ints) {
                    bin.writeInt(v);
                }
                for (double v : doubles) {
                    bin.writeLong(Double.doubleToRawLongBits(v));
                }
                bin.writeUTF(noise);
                bin.writeInt(calls);
                for (int k = 0; k < calls; k++) {
                    bin.writeInt(sx[k]);
                    bin.writeInt(sy[k]);
                    bin.writeInt(ex[k]);
                    bin.writeInt(ey[k]);
                    bin.writeLong(at0[k]);
                }
                bin.writeBoolean(!single);
                if (!single) {
                    for (int c : addCounts) {
                        bin.writeInt(c);
                    }
                    bin.writeInt(ax.length);
                    for (int i = 0; i < ax.length; i++) {
                        bin.writeInt(ax[i]);
                        bin.writeInt(ay[i]);
                        bin.writeLong(atime[i]);
                    }
                }
                expected.write(answer);
                expected.write('\n');
            }
        }
        System.out.println("records=" + counts.length + " points=" + total + " scenarios=" + scenarios
                + " javaErrors=" + javaErrors + " walkMismatches=" + walkMismatches);
        if (walkMismatches != 0) {
            System.exit(1);
        }
    }

    /** The walk of {@code TrajectoryService.loadFromFile}: an int count, then one list of points a record. */
    private static List<List<MouseDataPoint>> read(Path file) throws IOException, ClassNotFoundException {
        List<List<MouseDataPoint>> records = new ArrayList<>();
        try (ObjectInputStream in = new ObjectInputStream(new FileInputStream(file.toFile()))) {
            int count = in.readInt();
            for (int i = 0; i < count; i++) {
                @SuppressWarnings("unchecked")
                List<MouseDataPoint> points = (List<MouseDataPoint>) in.readObject();
                records.add(points);
            }
        }
        return records;
    }

    /** Draws every field of a config from a few plausible and a few edge values; returns the noise type. */
    private static String randomConfig(Random r, int[] ints, double[] doubles) {
        int[][] intChoices = {{-1, 0, 1, 2, 3, 5, 8, 20}, {0, 1, 2, 5, 10}, {1, 2, 3, 5, 8, 10, 15, 30},
                {0, 1, 50, 250, 400, 1000, 5000}, {0, 10, 50, 100, 500}, {0, 50, 120, 300}, {0, 100, 1800, 5000},
                {0, 50, 100, 200}, {0, 100, 200, 400}, {0, 1}, {0, 1}};
        double[][] doubleChoices = {{0, 0.5, 1.5, 3, 10}, {0, 1, 2, 5}, {0, 0.3, 0.7, 0.99, 1.0, 1.5, -0.5},
                {0, 0.1, 0.3, 0.7, 1, 2}, {0, 0.15, 0.5, 1}, {0, 0.3, 0.6, 1, 1.5}, {0, 0.2, 0.5, 1}};
        for (int i = 0; i < ints.length; i++) {
            ints[i] = intChoices[i][r.nextInt(intChoices[i].length)];
        }
        for (int i = 0; i < doubles.length; i++) {
            doubles[i] = doubleChoices[i][r.nextInt(doubleChoices[i].length)];
        }
        String[] noises = {"NONE", "WHITE", "CORRELATED", "white", "Correlated", "BOGUS", ""};
        return noises[r.nextInt(noises.length)];
    }

    /** Edits the defaults into one of the config cases; returns the noise type. */
    private static String preset(int which, int[] ints, double[] doubles) {
        switch (which) {
            case 1:
                return "WHITE";
            case 2:
                return "CORRELATED";
            case 3:
                return "BOGUS";
            case 4:
                doubles[3] = 0.0;
                break;
            case 5:
                doubles[3] = 1.0;
                break;
            case 6:
                doubles[4] = 0.0;
                break;
            case 7:
                doubles[4] = 1.0;
                break;
            case 8:
                doubles[6] = 0.5;
                break;
            case 9:
                ints[9] = 0;
                break;
            case 10:
                ints[0] = 1;
                break;
            case 11:
                ints[0] = 8;
                ints[1] = 2;
                break;
            case 12:
                ints[2] = 2;
                break;
            case 13:
                ints[10] = 0;
                doubles[0] = 3.0;
                return "WHITE";
            case 14:
                ints[3] = 400;
                ints[4] = 20;
                doubles[1] = 1.0;
                doubles[2] = 0.9;
                return "CORRELATED";
            default:
                break;
        }
        return "NONE";
    }
}
