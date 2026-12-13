import com.tonic.nativebridge.NativeBridge;
import com.tonic.services.pathfinder.sailing.sea.SeaMap;

import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.lang.reflect.Method;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

/**
 * ADR-007 probes for the Phase 3 sailing data units ({@code sea-map} and {@code rapids}):
 * each call as its caller makes it, natives off against on, interleaved, every round at least
 * {@value #ROUND_NANOS} ns, {@value #REPS} repetitions a side, medians decided.
 *
 * <pre>
 * java -Dvitalite.native.lib=&lt;vitalite_jni.dll&gt; -cp "&lt;printAllDepCp line&gt;"
 *      rust/tools/facade-replay/SeaBench.java [site ...]
 * </pre>
 *
 * Sites: {@code load-sea}, {@code render-block}, {@code scalar-tile}, {@code load-rapids}.
 * No site is given: all of them.
 */
public class SeaBench {
    private static final long ROUND_NANOS = 200_000_000L;
    private static final int REPS = 5;
    private static final String UNIT_SEA = "vitalite.unit.sea-map";
    private static final String UNIT_RAPIDS = "vitalite.unit.rapids";

    private static volatile Object sink;

    public static void main(String[] args) throws Exception {
        if (!NativeBridge.available()) {
            System.err.println("refusing to run: no native library (-Dvitalite.native.lib)");
            System.exit(2);
        }
        List<String> wanted = Arrays.asList(args);
        boolean all = wanted.isEmpty();

        byte[] seaBytes;
        try (InputStream in = SeaMap.class.getResourceAsStream("/com/tonic/services/pathfinder/sea-242.dat")) {
            seaBytes = in.readAllBytes();
        }
        byte[] rapidsBytes;
        try (InputStream in = SeaMap.class.getResourceAsStream("/com/tonic/services/pathfinder/rapids-242.tsv")) {
            rapidsBytes = in.readAllBytes();
        }

        System.setProperty(UNIT_SEA, "java");
        SeaMap javaSea = SeaMap.load(new ByteArrayInputStream(seaBytes));
        System.clearProperty(UNIT_SEA);
        SeaMap nativeSea = SeaMap.load(new ByteArrayInputStream(seaBytes));

        // Real dock approach coordinates for render-block (radius 16 -> 33x33 = 1,089 tiles, matching BoatDebugOverlay.SEA_RADIUS).
        List<SeaMap.Dock> docks = javaSea.docks();
        int[] cx = new int[docks.size()];
        int[] cy = new int[docks.size()];
        for (int i = 0; i < docks.size(); i++) {
            var p = docks.get(i).approach();
            cx[i] = p.getX();
            cy[i] = p.getY();
        }

        if (all || wanted.contains("load-sea")) {
            bench("load-sea (SeaMap.load on real sea-242.dat, 746 KB gzip)", () -> {
                System.setProperty(UNIT_SEA, "java");
                try {
                    SeaMap m = SeaMap.load(new ByteArrayInputStream(seaBytes));
                    sink = m;
                    return m.regionCount();
                } catch (Exception e) {
                    throw new IllegalStateException(e);
                }
            }, () -> {
                System.clearProperty(UNIT_SEA);
                try {
                    SeaMap m = SeaMap.load(new ByteArrayInputStream(seaBytes));
                    sink = m;
                    return m.regionCount();
                } catch (Exception e) {
                    throw new IllegalStateException(e);
                }
            });
        }

        if (all || wanted.contains("render-block")) {
            // SailingRenderUtil.renderSeaCells: Java per-tile loop vs native batched queryBlock(radius=16 -> 33x33).
            bench("render-block (SailingRenderUtil radius=16, 33x33 across " + cx.length + " docks)", () -> {
                long sum = 0;
                for (int i = 0; i < cx.length; i++) {
                    int minX = cx[i] - 16, maxX = cx[i] + 16, minY = cy[i] - 16, maxY = cy[i] + 16;
                    for (int x = minX; x <= maxX; x++) {
                        for (int y = minY; y <= maxY; y++) {
                            if (javaSea.isWater(x, y)) {
                                sum += javaSea.cells(x, y);
                                if (javaSea.walkBlocked(x, y)) {
                                    sum++;
                                }
                            }
                        }
                    }
                }
                return sum;
            }, () -> {
                long sum = 0;
                for (int i = 0; i < cx.length; i++) {
                    int minX = cx[i] - 16, maxX = cx[i] + 16, minY = cy[i] - 16, maxY = cy[i] + 16;
                    SeaMap.Block block = nativeSea.queryBlock(minX, minY, maxX, maxY);
                    for (int x = minX; x <= maxX; x++) {
                        for (int y = minY; y <= maxY; y++) {
                            if (block.isWater(x, y)) {
                                sum += block.cells(x, y);
                                if (block.walkBlocked(x, y)) {
                                    sum++;
                                }
                            }
                        }
                    }
                }
                return sum;
            });
        }

        if (all || wanted.contains("scalar-tile")) {
            bench("scalar-tile (SeaMap.isWater+cells+walkBlocked per-tile, 33x33 x " + cx.length + ")", () -> {
                long sum = 0;
                for (int i = 0; i < cx.length; i++) {
                    for (int x = cx[i] - 16; x <= cx[i] + 16; x++) {
                        for (int y = cy[i] - 16; y <= cy[i] + 16; y++) {
                            if (javaSea.isWater(x, y)) {
                                sum += javaSea.cells(x, y);
                                if (javaSea.walkBlocked(x, y)) {
                                    sum++;
                                }
                            }
                        }
                    }
                }
                return sum;
            }, () -> {
                long sum = 0;
                for (int i = 0; i < cx.length; i++) {
                    for (int x = cx[i] - 16; x <= cx[i] + 16; x++) {
                        for (int y = cy[i] - 16; y <= cy[i] + 16; y++) {
                            if (nativeSea.isWater(x, y)) {
                                sum += nativeSea.cells(x, y);
                                if (nativeSea.walkBlocked(x, y)) {
                                    sum++;
                                }
                            }
                        }
                    }
                }
                return sum;
            });
        }

        if (all || wanted.contains("load-rapids")) {
            Class<?> seaRapids = Class.forName("com.tonic.services.pathfinder.sailing.SeaRapids");
            Method parse = seaRapids.getDeclaredMethod("parse", InputStream.class, String.class);
            parse.setAccessible(true);
            bench("load-rapids (SeaRapids.parse on real rapids-242.tsv, 96 patches)", () -> {
                System.setProperty(UNIT_RAPIDS, "java");
                try {
                    List<?> list = (List<?>) parse.invoke(null, new ByteArrayInputStream(rapidsBytes), "rapids-242.tsv");
                    sink = list;
                    return list.size();
                } catch (Exception e) {
                    throw new IllegalStateException(e);
                }
            }, () -> {
                System.clearProperty(UNIT_RAPIDS);
                try {
                    List<?> list = (List<?>) parse.invoke(null, new ByteArrayInputStream(rapidsBytes), "rapids-242.tsv");
                    sink = list;
                    return list.size();
                } catch (Exception e) {
                    throw new IllegalStateException(e);
                }
            });
        }

        System.clearProperty(UNIT_SEA);
        System.clearProperty(UNIT_RAPIDS);
        System.gc();
    }

    private interface Work {
        long run();
    }

    private static double time(Work work) {
        long end = System.nanoTime() + ROUND_NANOS;
        long runs = 0;
        long start = System.nanoTime();
        long checksum = 0;
        do {
            checksum += work.run();
            runs++;
        } while (System.nanoTime() < end);
        sink = checksum;
        return (System.nanoTime() - start) / (double) runs;
    }

    private static double median(double[] values) {
        double[] sorted = values.clone();
        Arrays.sort(sorted);
        return sorted[sorted.length / 2];
    }

    private static String perRound(double[] values) {
        StringBuilder sb = new StringBuilder();
        for (double value : values) {
            sb.append(String.format(Locale.ROOT, "%.1f ", value));
        }
        return sb.toString().trim();
    }

    private static void bench(String name, Work javaWork, Work nativeWork) {
        System.gc();
        for (Work work : new Work[] {javaWork, nativeWork, javaWork, nativeWork}) {
            long end = System.nanoTime() + 500_000_000L;
            do {
                sink = work.run();
            } while (System.nanoTime() < end);
        }
        double[] off = new double[REPS];
        double[] on = new double[REPS];
        for (int rep = 0; rep < REPS; rep++) {
            off[rep] = time(javaWork);
            on[rep] = time(nativeWork);
            System.gc();
        }
        double offMedian = median(off);
        double onMedian = median(on);
        System.out.printf(Locale.ROOT, "%-74s java %11.1f ns/op  native %11.1f ns/op  native/java %.3f  %s%n",
            name, offMedian, onMedian, onMedian / offMedian,
            onMedian > offMedian * 1.02 ? "SLOWER" : "not slower");
        System.out.printf(Locale.ROOT, "    java   ns/op per round: %s%n    native ns/op per round: %s%n",
            perRound(off), perRound(on));
    }
}
