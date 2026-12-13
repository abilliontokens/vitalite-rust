import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.Walker;
import com.tonic.services.pathfinder.collision.CollisionMap;
import com.tonic.services.pathfinder.collision.GlobalCollisionMap;
import com.tonic.services.pathfinder.impl.LiveLayer;
import com.tonic.services.pathfinder.impl.Pathfinder;
import com.tonic.services.pathfinder.objects.ObjectMap;
import com.tonic.nativebridge.NativeCollision;
import it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap;
import net.runelite.api.coords.WorldPoint;

import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.Random;

/**
 * ADR-007 probes for the map units: each call as its caller makes it, natives off against on, interleaved,
 * every round at least {@value #ROUND_NANOS} ns, {@value #REPS} repetitions a side, medians decided.
 *
 * Run it on an idle machine against the release library, with a throwaway home so the user's own shared
 * files are never touched (the first load builds them there, as a first start does):
 *
 * <pre>
 * java -Duser.home=&lt;an empty temp dir named vitalite-mapbench...&gt; -Dvitalite.native.lib=&lt;vitalite_jni.dll&gt;
 *      -cp "&lt;printAllDepCp line&gt;" rust/tools/facade-replay/MapBench.java [site ...]
 * </pre>
 *
 * To measure the path a client takes (the walker's classes in a jar on disk), put the built api jar first on the
 * classpath. Sites:
 *
 * <ul>
 *   <li>{@code load-objects}: {@code ObjectMap.load()} with the unit off and on. The deciding site of {@code object-map}.</li>
 *   <li>{@code scalar-all}, {@code scalar-walkable}, {@code nearest}, {@code pathfinder}: the committed Java map
 *       against a map backed by the natives of {@code collision-map}, which is why that unit stays on the Java path.
 *       The handle-backed map is built the way the corpus harness builds it, because no production code opens one.</li>
 * </ul>
 *
 * No site is given: all of them.
 */
public class MapBench {
    private static final long ROUND_NANOS = 200_000_000L;
    private static final int REPS = 5;
    private static final String UNIT_OBJECTS = "vitalite.unit.object-map";
    private static final String TEMP_HOME_PREFIX = "vitalite-mapbench";

    /** Keeps every result alive so no round is optimized away. */
    private static volatile Object sink;

    public static void main(String[] args) throws Exception {
        Path home = Path.of(System.getProperty("user.home"));
        if (!home.getFileName().toString().startsWith(TEMP_HOME_PREFIX)) {
            System.err.println("refusing to run: -Duser.home must be a throwaway directory named " + TEMP_HOME_PREFIX + "*");
            System.exit(2);
        }
        List<String> wanted = Arrays.asList(args);
        PrintStream out = System.out;

        // The original builds both shared files in the throwaway home (Java path).
        System.setOut(new PrintStream(OutputStream.nullOutputStream()));
        try {
            System.setProperty(UNIT_OBJECTS, "java");
            Walker.getObjectMap();
        } finally {
            System.setOut(out);
        }
        CollisionMap javaMap = Walker.getCollisionMap();
        System.clearProperty(UNIT_OBJECTS);
        Constructor<GlobalCollisionMap> backed = GlobalCollisionMap.class.getDeclaredConstructor(long.class);
        backed.setAccessible(true);
        CollisionMap nativeMap = backed.newInstance(
            SharedMapFile.openNative("collision.dat", 2, NativeCollision::openCollision));
        Field walkerMap = Walker.class.getDeclaredField("collisionMap");
        walkerMap.setAccessible(true);

        // Half the tiles anywhere on the map, half inside two busy towns where the stored tables are hit.
        Random random = new Random(0x5EED_1234L);
        short[] xs = new short[1_000_000];
        short[] ys = new short[1_000_000];
        byte[] zs = new byte[1_000_000];
        for (int i = 0; i < xs.length; i++) {
            if (i % 2 == 0) {
                xs[i] = (short) random.nextInt(8192);
                ys[i] = (short) random.nextInt(8192);
                zs[i] = (byte) random.nextInt(4);
            } else if (i % 4 == 1) {
                xs[i] = (short) (3200 + random.nextInt(96));
                ys[i] = (short) (3400 + random.nextInt(96));
                zs[i] = (byte) random.nextInt(4);
            } else {
                xs[i] = (short) (3150 + random.nextInt(96));
                ys[i] = (short) (3200 + random.nextInt(96));
                zs[i] = (byte) random.nextInt(4);
            }
        }
        WorldPoint[] points = new WorldPoint[xs.length];
        for (int i = 0; i < points.length; i++) {
            points[i] = new WorldPoint(xs[i], ys[i], zs[i]);
        }

        int[][] routes = {
            {3222, 3218, 0, 3213, 3428, 0},   // Lumbridge to Varrock
            {3222, 3218, 0, 3007, 3348, 0},   // Lumbridge to Falador
            {3213, 3428, 0, 3097, 3497, 0},   // Varrock to Barbarian Village
            {3007, 3348, 0, 2964, 3380, 0},   // Falador to Rimmington
        };
        List<WorldPoint[]> walks = new ArrayList<>();
        for (int[] r : routes) {
            WorldPoint from = javaMap.nearestWalkableEuclidean(new WorldPoint(r[0], r[1], r[2]), 8);
            WorldPoint to = javaMap.nearestWalkableEuclidean(new WorldPoint(r[3], r[4], r[5]), 8);
            if (from != null && to != null) {
                walks.add(new WorldPoint[] {from, to});
            }
        }

        boolean all = wanted.isEmpty();
        if (all || wanted.contains("load-objects")) {
            System.setOut(new PrintStream(OutputStream.nullOutputStream()));
            try {
                bench(out, "load-objects (ObjectMap.load, complete shared file)", quiet(() -> {
                    System.setProperty(UNIT_OBJECTS, "java");
                    sink = ObjectMap.load();
                    return 1L;
                }), quiet(() -> {
                    System.clearProperty(UNIT_OBJECTS);
                    sink = ObjectMap.load();
                    return 1L;
                }));
            } finally {
                System.setOut(out);
            }
        }
        if (all || wanted.contains("scalar-all")) {
            bench(out, "scalar-all (1,000,000 all(x,y,z))", () -> sumAll(javaMap, xs, ys, zs), () -> sumAll(nativeMap, xs, ys, zs));
        }
        if (all || wanted.contains("scalar-walkable")) {
            bench(out, "scalar-walkable (1,000,000 walkable(x,y,z))",
                () -> sumWalkable(javaMap, xs, ys, zs), () -> sumWalkable(nativeMap, xs, ys, zs));
        }
        if (all || wanted.contains("nearest")) {
            bench(out, "nearest (nearestWalkableEuclidean radius 5, 200,000 calls)",
                () -> sumNearest(javaMap, points), () -> sumNearest(nativeMap, points));
        }
        if (all || wanted.contains("pathfinder")) {
            bench(out, "pathfinder (Java Pathfinder.find over the map, " + walks.size() + " routes)", () -> {
                setMap(walkerMap, javaMap);
                return sumWalks(walks);
            }, () -> {
                setMap(walkerMap, nativeMap);
                return sumWalks(walks);
            });
        }
        System.gc();
    }

    private static long sumAll(CollisionMap map, short[] xs, short[] ys, byte[] zs) {
        long sum = 0;
        for (int i = 0; i < xs.length; i++) {
            sum += map.all(xs[i], ys[i], zs[i]);
        }
        return sum;
    }

    private static long sumWalkable(CollisionMap map, short[] xs, short[] ys, byte[] zs) {
        long sum = 0;
        for (int i = 0; i < xs.length; i++) {
            if (map.walkable(xs[i], ys[i], zs[i])) {
                sum++;
            }
        }
        return sum;
    }

    private static long sumNearest(CollisionMap map, WorldPoint[] points) {
        long sum = 0;
        for (int i = 0; i < points.length; i += 5) {
            WorldPoint found = map.nearestWalkableEuclidean(points[i], 5);
            sum += found == null ? 0 : found.getX();
        }
        return sum;
    }

    private static long sumWalks(List<WorldPoint[]> walks) {
        long sum = 0;
        for (WorldPoint[] walk : walks) {
            Pathfinder engine = new Pathfinder(new Int2ObjectOpenHashMap<>(), null, null, Pathfinder.TELEPORT_PENALTY, LiveLayer.NONE);
            List<?> path = engine.find(walk[0], walk[1]);
            sink = path;
            sum += path.size();
        }
        return sum;
    }

    /** One round of one side of a site; the return value is a checksum. */
    private interface Work {
        long run();
    }

    private interface Throwing {
        long run() throws Exception;
    }

    /** A round whose call declares a checked exception: it ends the bench as an error. */
    private static Work quiet(Throwing work) {
        return () -> {
            try {
                return work.run();
            } catch (RuntimeException | Error e) {
                throw e;
            } catch (Exception e) {
                throw new IllegalStateException(e);
            }
        };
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

    private static void report(PrintStream out, String name, double[] off, double[] on) {
        double offMedian = median(off);
        double onMedian = median(on);
        out.printf(Locale.ROOT, "%-72s java %11.1f ns/op  native %11.1f ns/op  native/java %.3f  %s%n",
            name, offMedian, onMedian, onMedian / offMedian,
            onMedian > offMedian * 1.02 ? "SLOWER" : "not slower");
        out.printf(Locale.ROOT, "    java   ns/op per round: %s%n    native ns/op per round: %s%n", perRound(off), perRound(on));
    }

    private static void bench(PrintStream out, String name, Work javaWork, Work nativeWork) {
        System.gc();
        for (Work work : new Work[] {javaWork, nativeWork, javaWork, nativeWork}) {
            long end = System.nanoTime() + 1_000_000_000L;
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
        report(out, name, off, on);
    }

    private static void setMap(Field walkerMap, CollisionMap map) {
        try {
            walkerMap.set(null, map);
        } catch (IllegalAccessException e) {
            throw new IllegalStateException(e);
        }
    }
}
