package com.tonic.nativebridge;

/**
 * The profiler units of Phase 6: GC pause statistics, frame statistics, the heap
 * snapshot diff, the diagnostic-command parsers, the stack analyzer and the
 * profiler JSON renderers. One crossing per statistics call, per
 * {@code GET /profiler/frames}, per heap capture or diff, per command output, per
 * recording analysis and per HTTP request (ADR-023). Inputs cross as parallel
 * primitive and {@code String} arrays; the stack analyzer and the renderers
 * answer with one JSON document each, which Java rebuilds the results from.
 */
public final class NativeProfiler {
    private NativeProfiler() {
    }

    /**
     * Summarises GC pause durations, as {@code GCPauseAnalyzer.statisticsOf}
     * does: {@code {count, total, average, p95, p99, longestIndex}} as a
     * {@code long[]}, the longest index -1 with none.
     *
     * @param durationsMs the pause durations in milliseconds
     * @return the statistics
     */
    public static native long[] gcStatistics(long[] durationsMs);

    /**
     * Summarises a window of frame stamps, as {@code FrameStats.frameTimes}
     * does: {@code {lastSecondFps}} with fewer than two stamps, else
     * {@code {lastSecondFps, avg, p50, p90, p95, p99, max, onePercentLowFps}}
     * in milliseconds.
     *
     * @param window the frame stamps, oldest first
     * @param now the current time in nanoseconds
     * @return the frame-time statistics
     */
    public static native double[] frameTimes(long[] window, long now);

    /**
     * Parses {@code GC.class_histogram} output, as {@code HeapSnapshot.parse}
     * does.
     *
     * @param text the command's output
     * @param time when the snapshot was taken, in epoch milliseconds
     * @return {@code Object[] {String[] names, String[] modules, long[] instances,
     * long[] bytes, long[] {totalInstances, totalBytes}}} in row order
     */
    public static native Object[] heapParse(String text, long time);

    /**
     * Compares two class lists, as {@code HeapDiff.diffOf} does. The four
     * {@code before} arrays are all {@code null} together for no earlier heap,
     * as a {@code null} list is.
     *
     * @param beforeNames the earlier classes' JVM names, or {@code null}
     * @param beforeModules the earlier classes' modules, or {@code null}
     * @param beforeInstances the earlier classes' instance counts, or {@code null}
     * @param beforeBytes the earlier classes' byte counts, or {@code null}
     * @param afterNames the later classes' JVM names
     * @param afterModules the later classes' modules
     * @param afterInstances the later classes' instance counts
     * @param afterBytes the later classes' byte counts
     * @return {@code Object[] {String[] names, String[] modules, long[] instancesBefore,
     * long[] instancesAfter, long[] bytesBefore, long[] bytesAfter}}, largest byte
     * growth first
     */
    public static native Object[] heapDiff(String[] beforeNames, String[] beforeModules, long[] beforeInstances, long[] beforeBytes,
            String[] afterNames, String[] afterModules, long[] afterInstances, long[] afterBytes);

    /**
     * Turns a JVM class name into the form source code uses, as
     * {@code HeapSnapshot.readable} does.
     *
     * @param jvmName a name such as {@code java.lang.String}, {@code [B} or
     * {@code [[Ljava.lang.Object;}
     * @return the readable name
     */
    public static native String readableClassName(String jvmName);

    /**
     * Parses every method line of a {@code Compiler.codelist} output, as
     * {@code CodeList.parse} does.
     *
     * @param output the command's output
     * @return {@code Object[] {int[] compileIds, int[] tiers, int[] states,
     * String[] names, String[] signatures, long[] codeSizes}} in output order
     */
    public static native Object[] parseCodeList(String output);

    /**
     * Parses a {@code Compiler.codecache} output, as {@code CodeCache.parse} does.
     *
     * @param output the command's output
     * @return {@code Object[] {String[] names, long[] kb, int[] counts, String compilation}}:
     * {@code kb} holds size, used, max-used and free per segment in segment order,
     * {@code counts} is {@code {blobs, nmethods, adapters}}
     */
    public static native Object[] parseCodeCache(String output);

    /**
     * Parses every flag line of a {@code VM.flags -all} output, as
     * {@code VmFlags.parse} does.
     *
     * @param output the command's output
     * @return {@code Object[] {String[] types, String[] names, String[] values,
     * String[] kinds, String[] origins}} in output order
     */
    public static native Object[] parseVmFlags(String output);

    /**
     * Analyzes one recording's decoded events, as {@code StackAnalyzer}'s
     * aggregation does. Events cross as parallel arrays: {@code eventKinds} is
     * 0 CPU, 1 native, 2 allocation, 3 lock wait; {@code eventValues} holds the
     * allocation bytes or the lock-wait nanos; {@code eventObjectClasses},
     * {@code eventThreads} and {@code eventLocks} hold nulls outside their kinds;
     * frame {@code i} of event {@code e} spans
     * {@code frameStarts[e]..frameStarts[e+1]} in {@code frameClasses} and
     * {@code frameMethods}, innermost first. {@code filterMode} is
     * {@code JFRMethodRecorder.FilterMode}'s ordinal and {@code filter} the
     * package or class filter text.
     *
     * @return one JSON document with the results' totals, sorted method views,
     * flame graph, call trees, method nodes, allocations and lock waits, in the
     * order the Java getters emit them
     */
    public static native String analyzeAll(int[] eventKinds, boolean[] eventTruncated, String[] eventObjectClasses,
            long[] eventValues, String[] eventThreads, String[] eventLocks, int[] frameStarts,
            String[] frameClasses, String[] frameMethods, int filterMode, String filter, int samplePeriodMs,
            long startMs, long endMs, boolean allocationsRecorded, boolean locksRecorded);

    /**
     * Renders a whole methods body, as {@code /jfr}, {@code /hotspots} and
     * {@code /native} do. Rows arrive pre-sorted as the handlers' getters return
     * them; {@code methodCount} of -1 leaves the key out (the hotspots shape).
     *
     * @return the response body as one JSON document
     */
    public static native String renderMethodsJson(String[] keys, String[] classes, String[] methods, long[] selfs, long[] totals,
            long totalSamples, long periodMs, boolean nativeMode, long recordingDurationMs, int truncatedSamples,
            int nativeSamples, int methodCount, String rowsKey);

    /**
     * Renders allocation rows, as {@code allocationRows} does: the rows arrive in
     * {@code HashMap} iteration order and are stable-sorted by bytes descending.
     *
     * @return the rows as one JSON array document
     */
    public static native String renderAllocRowsJson(String[] names, long[] bytes, long[] events, long totalBytes, long top,
            boolean useReadable, String nameKey);

    /**
     * Renders lock-wait rows, as {@code /locks} does: keys arrive in
     * {@code HashMap} iteration order with {@code totals} flattened as
     * (total nanos, count, max nanos) per key, stable-sorted by total nanos
     * descending, then thread-filtered.
     *
     * @return the rows as one JSON array document
     */
    public static native String renderLockRowsJson(String[] keys, long[] totals, int top, String threadFilter);

    /**
     * Renders the {@code /exact} body, rows in the order given.
     *
     * @return the response body as one JSON document
     */
    public static native String renderExactJson(String[] labels, long[] calls, double[] totalMs, double[] avgMs, double[] minMs,
            double[] maxMs, long timestampMs, boolean enabled);

    /**
     * Renders the found case of the {@code /method} body; callers and callees
     * arrive in the order {@code getCallersSorted} and {@code getCalleesSorted}
     * give. The not-found body stays Java.
     *
     * @return the response body as one JSON document
     */
    public static native String renderMethodJson(String methodKey, String className, String methodName, int selfSamples,
            int nodeTotalSamples, int totalSamples, String[] callerKeys, int[] callerCounts, String[] calleeKeys, int[] calleeCounts);
}
