package com.tonic.services.profiler.frames;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeProfiler;
import java.util.Arrays;

/**
 * The frame-time kernel of {@link FrameProfiler}: how many frames landed in the last second and
 * the distribution of frame intervals over a window of frame stamps, in nanoseconds.
 */
public final class FrameStats
{
    private static final long SECOND = 1_000_000_000L;

    private FrameStats()
    {
    }

    /**
     * Summarises a window of frame stamps ending at {@code now}.
     *
     * @param window the frame stamps, oldest first
     * @param now the current time in nanoseconds
     * @return {@code {lastSecondFps}}, or with at least two stamps {@code {lastSecondFps, avg, p50, p90, p95, p99, max, onePercentLowFps}} in milliseconds
     */
    public static double[] frameTimes(long[] window, long now)
    {
        if (NativeBridge.use("frame-stats"))
        {
            return NativeProfiler.frameTimes(window, now);
        }
        double lastSecondFps = lastSecond(window, now);
        if (window.length < 2)
        {
            return new double[]{lastSecondFps};
        }
        long[] intervals = new long[window.length - 1];
        long sum = 0;
        for (int i = 1; i < window.length; i++)
        {
            intervals[i - 1] = window[i] - window[i - 1];
            sum += intervals[i - 1];
        }
        Arrays.sort(intervals);
        int onePercent = Math.max(1, intervals.length / 100);
        long slowest = 0;
        for (int i = intervals.length - onePercent; i < intervals.length; i++)
        {
            slowest += intervals[i];
        }
        return new double[]{lastSecondFps, round(sum / 1e6 / intervals.length), percentile(intervals, 0.50), percentile(intervals, 0.90), percentile(intervals, 0.95), percentile(intervals, 0.99), round(intervals[intervals.length - 1] / 1e6), round(onePercent * 1e9 / slowest)};
    }

    private static double lastSecond(long[] window, long now)
    {
        int frameCount = 0;
        for (int i = window.length - 1; i >= 0 && now - window[i] <= SECOND; i--)
        {
            frameCount++;
        }
        return frameCount;
    }

    private static double percentile(long[] sorted, double fraction)
    {
        int index = (int) Math.min(sorted.length - 1, Math.round(fraction * (sorted.length - 1)));
        return round(sorted[index] / 1e6);
    }

    /**
     * Rounds to two decimal places.
     *
     * @param value the value to round
     * @return the value rounded to two decimal places
     */
    public static double round(double value)
    {
        return Math.round(value * 100) / 100.0;
    }
}
