package com.tonic.nativebridge;

/**
 * The mouse trajectory generator in Rust (unit {@code trajectory}): the database of recorded movements, the dynamic time
 * warping and the generator, behind handles. Rust keeps the records, the adaptive profile, the random source and the two
 * clocks the generator kept in fields; Java keeps the public classes ({@code TrajectoryDatabase},
 * {@code TrajectoryGenerator}, {@code DynamicTimeWarping}, {@code TrajectoryService}) as façades over them.
 *
 * <p>A path crosses as three parallel arrays, the x, y and time of its points, and the records of a database as the
 * number of points of each and three flat arrays, one record after the other. Every call is one batch: a path in, a
 * path out. The strings that cross are the path of a file to load or save, the noise type of a config, and, for a
 * movement, the lines it prints and the exception it ends in; nothing is called in Java on the way.
 *
 * <p>A {@code handle} that is not open is a bug of the caller, {@link IllegalStateException}; {@code closeDatabase} and
 * {@code closeGenerator} ignore one. A null array is {@link NullPointerException}.
 *
 * <p>A generator holds a share of the database it was made over, so a database handle may be closed while generators
 * over it are open; its records go when the last of them is closed.
 */
public final class NativeTrajectory {
    private NativeTrajectory() {
    }

    /**
     * Opens an empty database whose update time starts at {@code nowMillis}.
     *
     * @return a handle for the {@code database*} methods and {@link #createGenerator}, freed by {@link #closeDatabase}
     */
    public static native long createDatabase(long nowMillis);

    /** Frees a database. A handle that is not open is ignored. */
    public static native void closeDatabase(long handle);

    /** How many records the database holds. */
    public static native int databaseCount(long handle);

    /** When the database last changed: what it was opened with, or the time of the last record added or clear. */
    public static native long databaseLastUpdate(long handle);

    /**
     * {@code addTrajectory(points, nowMillis)}: adds the path {@code (xs[i], ys[i], ts[i])} as a record and stamps it
     * and the database with {@code nowMillis}. A path of fewer than two points is dropped and leaves the update time
     * alone. The shortest of the three arrays sets how many points there are.
     */
    public static native void databaseAdd(long handle, int[] xs, int[] ys, long[] ts, long nowMillis);

    /** {@code clear(nowMillis)}: removes every record and stamps the database with {@code nowMillis}. */
    public static native void databaseClear(long handle, long nowMillis);

    /**
     * {@code TrajectoryStatistics}: the means over the records, summed in record order as the original sums them.
     *
     * @return {@code {total, avgDistance, avgDuration, avgPoints}}, the total as a double that is exact; all zero for a
     *     database with no records
     */
    public static native double[] databaseStatistics(long handle);

    /**
     * Every record of the database, in the order they were added.
     *
     * @return {@code {int[] counts, int[] xs, int[] ys, long[] ts, long[] recordedTimes}}: how many points each record has,
     *     then the x, y and time of every point of every record one record after the other, and the time each record was
     *     stamped with when it was added (what {@code Trajectory.getRecordedTime()} answers)
     */
    public static native Object[] databaseSnapshot(long handle);

    /**
     * {@code findSimilar(TrajectoryMetadata.create(startX, startY, endX, endY, duration), limit)}: the records most like
     * a movement that has not been made yet (so with no curvature), best first.
     *
     * @return the indices in the order of {@link #databaseSnapshot} of up to {@code limit} records that score above 0.3,
     *     best first and, among equal scores, oldest first
     * @throws IllegalArgumentException with the limit as its message, for a negative limit, once the database holds a
     *     record (as {@code Stream.limit} throws it)
     */
    public static native int[] databaseFindSimilar(long handle, int startX, int startY, int endX, int endY, long duration,
                                                   int limit);

    /**
     * Reads a {@code .vt2} file into the database, as {@code TrajectoryService.loadFromFile} reads the legacy file: once
     * the header is right the database is emptied and stamped {@code nowMillis} and the file's records are added in
     * order, each stamped {@code nowMillis}; one of fewer than two points is dropped. Bytes after the last record are
     * ignored. A file that ends inside a record leaves the complete records before it in the database.
     *
     * @return {@code {int[] {status, count}, String error}}: status 0 and the number of records the header names, with a
     *     null error, or status 1, count 0 and the message of what went wrong (a file that is missing or cannot be read, a
     *     wrong magic or version, a file that ends early). A bad header leaves the database as it was
     */
    public static native Object[] databaseLoad(long handle, String path, long nowMillis);

    /**
     * Writes the database as a {@code .vt2} file: the folders of {@code path} are made, the file is written to
     * {@code path + ".tmp"}, flushed to disk and renamed over {@code path}, so a reader sees the old file or the new one.
     *
     * @return {@code {int[] {status, count}, String error}}: status 0 and the number of records written, with a null
     *     error, or status 1, count 0 and the message of what went wrong; nothing is left beside the file
     */
    public static native Object[] databaseSave(long handle, String path);

    /**
     * {@code DynamicTimeWarping.warp}: the path scaled and turned to run from {@code (startX, startY)} to
     * {@code (endX, endY)} beginning at {@code startTime}, its last point exactly on the target. Fewer than two points
     * give a straight path of 100 ms.
     *
     * @return {@code {int[] xs, int[] ys, long[] ts}}
     */
    public static native Object[] dtwWarp(int[] xs, int[] ys, long[] ts, int startX, int startY, int endX, int endY,
                                          long startTime);

    /**
     * {@code DynamicTimeWarping.blend} of at least two paths: resampled to the longest and averaged point by point with
     * {@code weights}.
     *
     * @param counts how many points each path has
     * @return {@code {int[] xs, int[] ys, long[] ts}}
     * @throws IndexOutOfBoundsException with no message, for a path with no points
     * @throws ArrayIndexOutOfBoundsException with no message, for fewer weights than paths
     * @throws IllegalArgumentException for arrays that do not add up to the counts, which a façade never sends
     */
    public static native Object[] dtwBlend(int[] counts, int[] xs, int[] ys, long[] ts, double[] weights);

    /**
     * Makes a generator over a database and its first adaptive profile, as the constructor of the original does.
     *
     * @param seed48         the 48-bit state of the {@code java.util.Random} the generator draws from: the {@code seed} of a
     *                       {@code Random}, which is {@code (seed ^ 0x5DEECE66DL) & ((1L << 48) - 1)} for one made by
     *                       {@code new Random(seed)}
     * @param hasGaussian    that {@code Random}'s {@code haveNextNextGaussian}
     * @param cachedGaussian its {@code nextNextGaussian}
     * @param configInts     {@code retrievalCount, variationAnalysisCount, maxSamplesPerMovement, movementDurationMs,
     *                       minDistanceForTrajectory, maxDistanceForInstantJump, rapidModeThresholdMs,
     *                       rapidModeShortDistanceThreshold, rapidModeMediumDistanceThreshold, useAdaptiveProfiling,
     *                       rapidModeEnabled} (the last two are 1 for on and 0 for off), eleven in all
     * @param configDoubles  {@code whiteNoiseSigma, correlatedNoiseSigma, correlatedNoiseCorrelation, blendRandomness,
     *                       instantJumpChance, rapidModeSampleReduction, rapidModeRandomChance}, seven in all
     * @param noiseType      {@code noiseType}; null reads as the empty text
     * @return a handle for the {@code generator*} methods, freed by {@link #closeGenerator}
     * @throws IllegalStateException    for a database handle that is not open
     * @throws IllegalArgumentException for arrays of the wrong length
     */
    public static native long createGenerator(long dbHandle, long seed48, boolean hasGaussian, double cachedGaussian,
                                              int[] configInts, double[] configDoubles, String noiseType);

    /** Frees a generator. A handle that is not open is ignored. */
    public static native void closeGenerator(long handle);

    /** {@code Random.setSeed(seed)} of the generator's random source, which also forgets a cached Gaussian. */
    public static native void generatorSetSeed(long handle, long seed);

    /** {@code adaptiveProfile != null && adaptiveProfile.hasData()}. */
    public static native boolean generatorHasAdaptiveData(long handle);

    /**
     * {@code TrajectoryGenerator.generate}: one movement over the generator's database as it is now, under the config
     * the arrays hold, which are what the generator reads off its live config for each call (indices as in
     * {@link #createGenerator}).
     *
     * @return {@code {int[] xs, int[] ys, long[] ts, String[] logLines, String errorClass, String errorMessage}}: the
     *     points of the movement and the lines the original prints for it, in order, which the façade prints. When the
     *     movement ends in an exception the arrays of points are empty, the lines are those printed before it, and
     *     {@code errorClass} is the name of the exception's class (for example
     *     {@code java.lang.IllegalArgumentException}) with {@code errorMessage} its message or null; otherwise both are
     *     null
     */
    public static native Object[] generatorGenerate(long handle, int startX, int startY, int endX, int endY,
                                                    long startTimeMs, int[] configInts, double[] configDoubles,
                                                    String noiseType);
}
