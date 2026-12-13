import com.tonic.nativebridge.NativeBridge;
import com.tonic.services.pathfinder.Walker;
import com.tonic.services.pathfinder.collision.CollisionMap;
import com.tonic.services.pathfinder.impl.BoundedReach;
import com.tonic.services.pathfinder.impl.LiveLayer;
import com.tonic.services.pathfinder.impl.Pathfinder;
import com.tonic.services.pathfinder.transports.TransportAvailability;
import com.tonic.services.pathfinder.transports.Transport;
import com.tonic.services.pathfinder.transports.TransportLoader;
import it.unimi.dsi.fastutil.objects.ObjectArrayList;
import it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap;
import net.runelite.api.coords.WorldPoint;
import net.runelite.api.coords.WorldArea;

import java.io.OutputStream;
import java.io.PrintStream;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;

/**
 * ADR-007 probe for `pathfinder`: the call production makes (`Pathfinder.find`, and
 * `BoundedReach.anyReachable`), natives off against on, interleaved, every round at least
 * {@value #ROUND_NANOS} ns, {@value #REPS} repetitions a side, medians decided.
 *
 * Run it on an idle machine against the release library, with a throwaway home so the user's own
 * shared files are never touched (the first load builds them there, as a first start does):
 *
 * <pre>
 * java -Duser.home=&lt;an empty temp dir named vitalite-pfbench...&gt; -Dvitalite.native.lib=&lt;vitalite_jni.dll&gt;
 *      -cp "&lt;printAllDepCp line&gt;" rust/tools/facade-replay/PathfinderBench.java [site ...]
 * </pre>
 *
 * Sites: {@code find} (the deciding site) and {@code reach}. No site is given: both.
 */
public class PathfinderBench {
    private static final long ROUND_NANOS = 200_000_000L;
    private static final int REPS = 5;
    private static final String UNIT = "vitalite.unit.pathfinder";
    private static final String TEMP_HOME_PREFIX = "vitalite-pfbench";

    /** Keeps every result alive so no round is optimized away. */
    private static volatile Object sink;

    public static void main(String[] args) throws Exception {
        Path home = Path.of(System.getProperty("user.home"));
        if (!home.getFileName().toString().startsWith(TEMP_HOME_PREFIX)) {
            System.err.println("refusing to run: -Duser.home must be a throwaway directory named " + TEMP_HOME_PREFIX + "*");
            System.exit(2);
        }
        if (!NativeBridge.available()) {
            System.err.println("refusing to run: no native library (-Dvitalite.native.lib)");
            System.exit(2);
        }
        List<String> wanted = Arrays.asList(args);
        PrintStream out = System.out;

        // The original builds both shared files in the throwaway home (Java path).
        System.setOut(new PrintStream(OutputStream.nullOutputStream()));
        try {
            System.setProperty("vitalite.unit.collision-map", "java");
            Walker.getCollisionMap();
            Walker.getObjectMap();
        } finally {
            System.clearProperty("vitalite.unit.collision-map");
            System.setOut(out);
        }
        CollisionMap map = Walker.getCollisionMap();

        // Transports: the real graph, as the client loads it.
        TransportLoader.init();
        Int2ObjectOpenHashMap<ObjectArrayList<Transport>> transports = TransportLoader.getTransports();
        if (transports == null || transports.isEmpty()) {
            System.err.println("no transports loaded");
            System.exit(2);
        }

        // Real routes through the map (walkable ends snapped from the real collision data).
        int[][] routeTiles = {
            {3222, 3218, 0, 3213, 3428, 0},   // Lumbridge to Varrock
            {3222, 3218, 0, 3007, 3348, 0},   // Lumbridge to Falador
            {3213, 3428, 0, 3097, 3497, 0},   // Varrock to Barbarian Village
            {3007, 3348, 0, 2964, 3380, 0},   // Falador to Rimmington
            {3222, 3218, 0, 3209, 3213, 0},   // Lumbridge short hop
        };
        List<WorldPoint[]> walks = new ArrayList<>();
        for (int[] r : routeTiles) {
            WorldPoint from = map.nearestWalkableEuclidean(new WorldPoint(r[0], r[1], r[2]), 8);
            WorldPoint to = map.nearestWalkableEuclidean(new WorldPoint(r[3], r[4], r[5]), 8);
            if (from != null && to != null) {
                walks.add(new WorldPoint[] {from, to});
            }
        }
        if (walks.isEmpty()) {
            System.err.println("no walkable route ends found");
            System.exit(2);
        }

        boolean all = wanted.isEmpty();
        if (all || wanted.contains("find")) {
            bench(out, "find (Pathfinder.find over the real map, " + walks.size() + " routes, real transports)",
                () -> sumWalks(walks, transports, false),
                () -> sumWalks(walks, transports, true));
        }
        if (all || wanted.contains("reach")) {
            WorldPoint hub = walks.get(0)[0];
            WorldPoint far = walks.get(1)[1];
            bench(out, "reach (BoundedReach.anyReachable, square of 104 around the start)",
                () -> sumReach(hub, far, false),
                () -> sumReach(hub, far, true));
        }
        System.gc();
    }

    private static long sumWalks(List<WorldPoint[]> walks, Int2ObjectOpenHashMap<ObjectArrayList<Transport>> transports, boolean native_) {
        if (native_) {
            System.clearProperty(UNIT);
        } else {
            System.setProperty(UNIT, "java");
        }
        long sum = 0;
        for (WorldPoint[] walk : walks) {
            Pathfinder engine = new Pathfinder(transports, TransportAvailability.ALL, null,
                Pathfinder.TELEPORT_PENALTY, LiveLayer.NONE);
            List<?> path = engine.find(walk[0], walk[1]);
            sink = path;
            sum += path.size();
        }
        return sum;
    }

    private static long sumReach(WorldPoint start, WorldPoint goal, boolean native_) {
        if (native_) {
            System.clearProperty(UNIT);
        } else {
            System.setProperty(UNIT, "java");
        }
        BoundedReach reach = new BoundedReach(Walker.getCollisionMap(), TransportLoader.getTransports(),
            TransportAvailability.ALL, start.getX() - 52, start.getY() - 52, 104);
        boolean answer = reach.anyReachable(start, List.of(new WorldArea(goal, 1, 1)));
        sink = answer;
        return answer ? 1 : 0;
    }

    /** One round of one side of a site; the return value is a checksum. */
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
}
