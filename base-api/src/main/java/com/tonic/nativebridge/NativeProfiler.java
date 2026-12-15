package com.tonic.nativebridge;

/**
 * The profiler units of Phase 6: GC pause statistics, frame statistics, the heap
 * snapshot diff and the diagnostic-command parsers. One crossing per statistics
 * call, per {@code GET /profiler/frames}, per heap capture or diff and per
 * command output (ADR-023); results cross as parallel primitive and
 * {@code String} arrays, never as JSON.
 *
 * <p>{@code stack-analyzer} and {@code profiler-json} will join this class
 * additively in a later wiring.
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
}
