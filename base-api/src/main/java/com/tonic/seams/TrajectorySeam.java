package com.tonic.seams;

import com.tonic.services.mouserecorder.MouseDataPoint;
import com.tonic.services.mouserecorder.MouseMovementSequence;
import com.tonic.services.mouserecorder.trajectory.AdaptiveMovementProfile;
import com.tonic.services.mouserecorder.trajectory.Trajectory;
import com.tonic.services.mouserecorder.trajectory.TrajectoryDatabase;
import com.tonic.services.mouserecorder.trajectory.TrajectoryGenerator;
import com.tonic.services.mouserecorder.trajectory.TrajectoryGeneratorConfig;
import com.tonic.services.mouserecorder.trajectory.TrajectoryMetadata;
import com.tonic.util.config.ConfigKey;

import java.io.ByteArrayOutputStream;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.ObjectInputStream;
import java.io.PrintStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Random;

/**
 * The trajectory mouse movement generator as one seam: the recorded-trajectory database, the adaptive profile, the
 * similarity retrieval, the dynamic time warping and the generator itself, reached through what production calls
 * ({@code TrajectoryDatabase.addTrajectory} and {@code findSimilar}, {@code TrajectoryAnalyzer.analyzeDatabase},
 * {@code DynamicTimeWarping.warp} and {@code blend}, {@code TrajectoryGenerator.generate}) and the constructors; the
 * three static ones are reached by reflection.
 * <p>
 * Records travel flat: a count of points per record and one array each for x, y and time, every record's points
 * following the one before. A record of fewer than two points is dropped by {@code addTrajectory}, and a database
 * whose arrays do not add up is refused, as {@code {"invalidInput":"<what>"}} by an export that answers in JSON.
 * <p>
 * Time is an argument. The originals stamp a database with {@code System.currentTimeMillis()}; here every database
 * runs on a clock that starts at {@link #CLOCK_START} and moves one millisecond for each record added, so the
 * generator's profile is rebuilt after a record is added and not otherwise, without a race with the wall clock. The
 * generator's {@code RAPID MODE} lines print through {@code String.format}, which takes the default locale: loading
 * this class pins the default format locale of the JVM to {@code Locale.ROOT}.
 */
public final class TrajectorySeam {
    private static final String PACKAGE = "com.tonic.services.mouserecorder.trajectory.";
    /** What the clock of every database reads before a record is added. */
    private static final long CLOCK_START = 1_000;
    private static final String[] INT_KEYS = {"retrievalCount", "variationAnalysisCount", "maxSamplesPerMovement",
            "movementDurationMs", "minDistanceForTrajectory", "maxDistanceForInstantJump", "rapidModeThresholdMs",
            "rapidModeShortDistanceThreshold", "rapidModeMediumDistanceThreshold"};
    private static final String[] DOUBLE_KEYS = {"whiteNoiseSigma", "correlatedNoiseSigma", "correlatedNoiseCorrelation",
            "blendRandomness", "instantJumpChance", "rapidModeSampleReduction", "rapidModeRandomChance"};

    static {
        Locale.setDefault(Locale.Category.FORMAT, Locale.ROOT);
    }

    private TrajectorySeam() {
    }

    /**
     * Makes generator calls one after the other against one database and one seeded random source, as the click
     * manager does, with a record added to the database between them.
     *
     * @param dbCounts        how many points each record of the starting database has
     * @param dbXs            the x of every point of every record
     * @param dbYs            the y of every point
     * @param dbTs            the time in milliseconds of every point
     * @param callStartX      where each call's movement starts, x
     * @param callStartY      where each call's movement starts, y
     * @param callEndX        where each call's movement ends, x
     * @param callEndY        where each call's movement ends, y
     * @param callStartTimes  the time each call starts at
     * @param addCountsPerCall how many points the one record added to the database just before each call has: 0 adds
     *                        none, 1 adds a record that the database drops; empty for no records at all
     * @param addXs           the x of every point of every record added, in call order
     * @param addYs           the y of every point added
     * @param addTs           the time of every point added
     * @param seed            seeds the {@code java.util.Random} the generator is given
     * @param configInts      {@code retrievalCount, variationAnalysisCount, maxSamplesPerMovement, movementDurationMs,
     *                        minDistanceForTrajectory, maxDistanceForInstantJump, rapidModeThresholdMs,
     *                        rapidModeShortDistanceThreshold, rapidModeMediumDistanceThreshold, useAdaptiveProfiling,
     *                        rapidModeEnabled} (the last two are flags: non-zero is on)
     * @param configDoubles   {@code whiteNoiseSigma, correlatedNoiseSigma, correlatedNoiseCorrelation, blendRandomness,
     *                        instantJumpChance, rapidModeSampleReduction, rapidModeRandomChance}
     * @param noiseType       {@code noiseType}
     * @return {@code {"calls":[{"points":[[x,y,time],...],"stdout":[line,...]},...],"error":e}}: the calls that
     * ran, and for the one that threw {@code "points":null} with the lines it printed before, then the exception;
     * or {@code {"invalidInput":"db"|"calls"|"adds"|"config"}}, checked in that order
     */
    public static String generateSeries(int[] dbCounts, int[] dbXs, int[] dbYs, long[] dbTs,
                                        int[] callStartX, int[] callStartY, int[] callEndX, int[] callEndY,
                                        long[] callStartTimes, int[] addCountsPerCall, int[] addXs, int[] addYs,
                                        long[] addTs, long seed, int[] configInts, double[] configDoubles,
                                        String noiseType) {
        List<List<MouseDataPoint>> initial = records(dbCounts, dbXs, dbYs, dbTs);
        if (initial == null) {
            return invalid("db");
        }
        int calls = callStartX.length;
        if (callStartY.length != calls || callEndX.length != calls || callEndY.length != calls
                || callStartTimes.length != calls) {
            return invalid("calls");
        }
        int[] addCounts = addCountsPerCall.length == 0 ? new int[calls] : addCountsPerCall;
        List<List<MouseDataPoint>> added = addCounts.length == calls ? records(addCounts, addXs, addYs, addTs) : null;
        if (added == null) {
            return invalid("adds");
        }
        TrajectoryGeneratorConfig config = config(configInts, configDoubles, noiseType);
        if (config == null) {
            return invalid("config");
        }
        long[] clock = {CLOCK_START};
        TrajectoryDatabase database = new TrajectoryDatabase(clock[0]);
        for (List<MouseDataPoint> record : initial) {
            database.addTrajectory(record, ++clock[0]);
        }
        PrintStream out = System.out;
        StringBuilder json = new StringBuilder("{\"calls\":[");
        String error = "null";
        try {
            TrajectoryGenerator generator = new TrajectoryGenerator(database, new Random(seed), config);
            for (int k = 0; k < calls; k++) {
                database.addTrajectory(added.get(k), ++clock[0]);
                ByteArrayOutputStream captured = new ByteArrayOutputStream();
                System.setOut(new PrintStream(captured, true, StandardCharsets.UTF_8));
                MouseMovementSequence sequence = null;
                Throwable failure = null;
                try {
                    sequence = generator.generate(callStartX[k], callStartY[k], callEndX[k], callEndY[k],
                            callStartTimes[k]);
                } catch (Throwable t) {
                    failure = t;
                } finally {
                    System.setOut(out);
                }
                json.append(k > 0 ? "," : "").append("{\"points\":")
                        .append(sequence == null ? "null" : points(sequence.getPoints())).append(",\"stdout\":")
                        .append(lines(captured)).append('}');
                if (failure != null) {
                    error = errorOf(failure);
                    break;
                }
            }
        } catch (Throwable t) {
            error = errorOf(t);
        }
        return json.append("],\"error\":").append(error).append('}').toString();
    }

    /**
     * Ranks a database's records against a movement, as the generator does before it blends.
     *
     * @param qDuration the expected duration of the movement the query describes
     * @param limit     how many records to return at most; a negative limit is an {@code IllegalArgumentException}
     * @return the ranked records as {@code [index0, score0, index1, score1, ...]}, best first: the index of a record
     * in the database after the records of fewer than two points are dropped, and its similarity score. This is the one
     * answer that carries doubles, so the one that takes the float tolerance
     * @throws IllegalArgumentException when the arrays of the database do not add up
     */
    public static double[] findSimilar(int[] dbCounts, int[] dbXs, int[] dbYs, long[] dbTs, int qStartX, int qStartY,
                                       int qEndX, int qEndY, long qDuration, int limit) {
        TrajectoryDatabase database = database(dbCounts, dbXs, dbYs, dbTs);
        if (database == null) {
            throw new IllegalArgumentException("bad records");
        }
        TrajectoryMetadata query = TrajectoryMetadata.create(qStartX, qStartY, qEndX, qEndY, qDuration);
        List<Trajectory> all = database.getAllTrajectories();
        List<Trajectory> similar = database.findSimilar(query, limit);
        double[] ranked = new double[similar.size() * 2];
        for (int i = 0; i < similar.size(); i++) {
            ranked[2 * i] = all.indexOf(similar.get(i));
            ranked[2 * i + 1] = similar.get(i).getSimilarityScore(query);
        }
        return ranked;
    }

    /**
     * Builds the adaptive profile of a database and asks it for the characteristics at some distances.
     *
     * @param probeDistances the distances to ask about
     * @return {@code {"hasData":b,"analyzed":n,"probes":[[avgSamples,avgDurationMs],...]}}, or
     * {@code {"invalidInput":"db"|"config"}}
     */
    public static String analyzeProfile(int[] dbCounts, int[] dbXs, int[] dbYs, long[] dbTs, int[] configInts,
                                        double[] configDoubles, String noiseType, double[] probeDistances) {
        TrajectoryDatabase database = database(dbCounts, dbXs, dbYs, dbTs);
        if (database == null) {
            return invalid("db");
        }
        TrajectoryGeneratorConfig config = config(configInts, configDoubles, noiseType);
        if (config == null) {
            return invalid("config");
        }
        AdaptiveMovementProfile profile = (AdaptiveMovementProfile) call("TrajectoryAnalyzer", "analyzeDatabase",
                new Class<?>[]{TrajectoryDatabase.class, TrajectoryGeneratorConfig.class}, database, config);
        StringBuilder json = new StringBuilder("{\"hasData\":").append(profile.hasData()).append(",\"analyzed\":")
                .append(profile.getTrajectoriesAnalyzed()).append(",\"probes\":[");
        for (int i = 0; i < probeDistances.length; i++) {
            AdaptiveMovementProfile.MovementCharacteristics found = profile.getCharacteristics(probeDistances[i]);
            json.append(i > 0 ? ",[" : "[").append(found.getAvgSamples()).append(',').append(found.getAvgDurationMs())
                    .append(']');
        }
        return json.append("]}").toString();
    }

    /**
     * Warps a recorded path onto a start and an end.
     *
     * @return {@code {"points":[[x,y,time],...],"error":null}}, or the exception with {@code "points":null}, or
     * {@code {"invalidInput":"points"}} for arrays of different lengths
     */
    public static String dtwWarp(int[] xs, int[] ys, long[] ts, int sx, int sy, int ex, int ey, long t0) {
        List<List<MouseDataPoint>> source = records(new int[]{xs.length}, xs, ys, ts);
        if (source == null) {
            return invalid("points");
        }
        try {
            return "{\"points\":" + points(warped(source.get(0), sx, sy, ex, ey, t0)) + ",\"error\":null}";
        } catch (Throwable t) {
            return "{\"points\":null,\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Blends warped paths with weights.
     *
     * @param counts how many points each path has
     * @return as {@link #dtwWarp}, with {@code {"invalidInput":"paths"}} for arrays that do not add up. Weights fewer
     * than the paths are an {@code ArrayIndexOutOfBoundsException}
     */
    public static String dtwBlend(int[] counts, int[] xs, int[] ys, long[] ts, double[] weights) {
        List<List<MouseDataPoint>> paths = records(counts, xs, ys, ts);
        if (paths == null) {
            return invalid("paths");
        }
        try {
            return "{\"points\":" + points(blended(paths, weights)) + ",\"error\":null}";
        } catch (Throwable t) {
            return "{\"points\":null,\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Walks a legacy {@code trajectories.dat} the way {@code TrajectoryService.loadFromFile} does and makes one
     * generator call against what it holds. The file is a Java serialization of the records, readable only here, so
     * this export stays Java: it feeds the corpus run of the real file.
     *
     * @return the JSON of {@link #generateSeries} for the one call, or {@code {"calls":[],"error":e}} when the file
     * cannot be read
     */
    public static String generateFromLegacyFile(String datPath, int sx, int sy, int ex, int ey, long startMs, long seed,
                                                int[] configInts, double[] configDoubles, String noiseType) {
        List<Integer> counts = new ArrayList<>();
        List<MouseDataPoint> flat = new ArrayList<>();
        try (ObjectInputStream in = new ObjectInputStream(new FileInputStream(datPath))) {
            int count = in.readInt();
            for (int i = 0; i < count; i++) {
                @SuppressWarnings("unchecked")
                List<MouseDataPoint> points = (List<MouseDataPoint>) in.readObject();
                counts.add(points.size());
                flat.addAll(points);
            }
        } catch (IOException | ClassNotFoundException e) {
            return "{\"calls\":[],\"error\":" + errorOf(e) + "}";
        }
        int[] dbCounts = new int[counts.size()];
        int[] xs = new int[flat.size()];
        int[] ys = new int[flat.size()];
        long[] ts = new long[flat.size()];
        for (int i = 0; i < dbCounts.length; i++) {
            dbCounts[i] = counts.get(i);
        }
        for (int i = 0; i < xs.length; i++) {
            xs[i] = flat.get(i).getX();
            ys[i] = flat.get(i).getY();
            ts[i] = flat.get(i).getTimestampMillis();
        }
        return generateSeries(dbCounts, xs, ys, ts, new int[]{sx}, new int[]{sy}, new int[]{ex}, new int[]{ey},
                new long[]{startMs}, new int[0], new int[0], new int[0], new long[0], seed, configInts, configDoubles,
                noiseType);
    }

    /** Records from flat arrays, or null when the arrays do not add up. */
    private static List<List<MouseDataPoint>> records(int[] counts, int[] xs, int[] ys, long[] ts) {
        if (xs.length != ys.length || xs.length != ts.length) {
            return null;
        }
        long total = 0;
        for (int count : counts) {
            if (count < 0) {
                return null;
            }
            total += count;
        }
        if (total != xs.length) {
            return null;
        }
        List<List<MouseDataPoint>> records = new ArrayList<>(counts.length);
        int at = 0;
        for (int count : counts) {
            List<MouseDataPoint> points = new ArrayList<>(count);
            for (int i = 0; i < count; i++, at++) {
                points.add(new MouseDataPoint(xs[at], ys[at], ts[at]));
            }
            records.add(points);
        }
        return records;
    }

    /** A database on its own clock holding the records, or null when the arrays do not add up. */
    private static TrajectoryDatabase database(int[] counts, int[] xs, int[] ys, long[] ts) {
        List<List<MouseDataPoint>> records = records(counts, xs, ys, ts);
        if (records == null) {
            return null;
        }
        long clock = CLOCK_START;
        TrajectoryDatabase database = new TrajectoryDatabase(clock);
        for (List<MouseDataPoint> record : records) {
            database.addTrajectory(record, ++clock);
        }
        return database;
    }

    /** A config that reads its values out of the arrays, in place of {@code ConfigFactory}'s file-backed proxy. */
    private static TrajectoryGeneratorConfig config(int[] ints, double[] doubles, String noiseType) {
        if (ints.length != 11 || doubles.length != 7) {
            return null;
        }
        Map<String, Object> values = new HashMap<>();
        for (int i = 0; i < INT_KEYS.length; i++) {
            values.put(INT_KEYS[i], ints[i]);
        }
        for (int i = 0; i < DOUBLE_KEYS.length; i++) {
            values.put(DOUBLE_KEYS[i], doubles[i]);
        }
        values.put("useAdaptiveProfiling", ints[9] != 0);
        values.put("rapidModeEnabled", ints[10] != 0);
        values.put("noiseType", noiseType);
        return (TrajectoryGeneratorConfig) Proxy.newProxyInstance(TrajectoryGeneratorConfig.class.getClassLoader(),
                new Class<?>[]{TrajectoryGeneratorConfig.class}, (proxy, method, args) -> {
                    ConfigKey key = method.getAnnotation(ConfigKey.class);
                    if (key == null || method.getParameterCount() != 0 || !values.containsKey(key.value())) {
                        throw new UnsupportedOperationException(method.getName());
                    }
                    return values.get(key.value());
                });
    }

    /** {@code DynamicTimeWarping.warp}, a static method the scanner cannot follow into. */
    @SuppressWarnings("unchecked")
    private static List<MouseDataPoint> warped(List<MouseDataPoint> source, int sx, int sy, int ex, int ey, long t0) {
        return (List<MouseDataPoint>) call("DynamicTimeWarping", "warp",
                new Class<?>[]{List.class, int.class, int.class, int.class, int.class, long.class},
                source, sx, sy, ex, ey, t0);
    }

    /** {@code DynamicTimeWarping.blend}. */
    @SuppressWarnings("unchecked")
    private static List<MouseDataPoint> blended(List<List<MouseDataPoint>> paths, double[] weights) {
        return (List<MouseDataPoint>) call("DynamicTimeWarping", "blend", new Class<?>[]{List.class, double[].class},
                paths, weights);
    }

    /** A static method of the trajectory package, with what it throws coming out as it was thrown. */
    private static Object call(String type, String method, Class<?>[] types, Object... args) {
        try {
            return Class.forName(PACKAGE + type).getMethod(method, types).invoke(null, args);
        } catch (InvocationTargetException e) {
            if (e.getCause() instanceof RuntimeException) {
                throw (RuntimeException) e.getCause();
            }
            if (e.getCause() instanceof Error) {
                throw (Error) e.getCause();
            }
            throw new IllegalStateException(e.getCause());
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String points(List<MouseDataPoint> points) {
        StringBuilder json = new StringBuilder("[");
        for (int i = 0; i < points.size(); i++) {
            MouseDataPoint point = points.get(i);
            json.append(i > 0 ? ",[" : "[").append(point.getX()).append(',').append(point.getY()).append(',')
                    .append(point.getTimestampMillis()).append(']');
        }
        return json.append(']').toString();
    }

    /** The lines a call printed, without their terminators. */
    private static String lines(ByteArrayOutputStream captured) {
        String text = new String(captured.toByteArray(), StandardCharsets.UTF_8);
        StringBuilder json = new StringBuilder("[");
        int from = 0;
        boolean first = true;
        while (from < text.length()) {
            int end = text.indexOf('\n', from);
            end = end < 0 ? text.length() : end;
            int stop = end > from && text.charAt(end - 1) == '\r' ? end - 1 : end;
            json.append(first ? "" : ",").append(SeamJson.escapeString(text.substring(from, stop)));
            first = false;
            from = end + 1;
        }
        return json.append(']').toString();
    }

    private static String invalid(String what) {
        return "{\"invalidInput\":" + SeamJson.escapeString(what) + "}";
    }

    /** The JSON of an exception, without the message of an index out of range, which JDK 11 does not keep once C2 compiles the access. */
    private static String errorOf(Throwable t) {
        return t instanceof IndexOutOfBoundsException
                ? "{\"class\":" + SeamJson.escapeString(t.getClass().getName()) + ",\"message\":null}"
                : SeamJson.errorObject(t);
    }
}
