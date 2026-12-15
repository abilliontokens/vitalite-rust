package com.tonic.seams;

import com.tonic.services.profiler.frames.FrameStats;

public final class FrameStatsSeam {
    private FrameStatsSeam() {
    }

    public static long[] frameTimes(long[] window, long now) {
        double[] stats = FrameStats.frameTimes(window, now);
        long[] bits = new long[stats.length];
        for (int i = 0; i < stats.length; i++) {
            bits[i] = Double.doubleToRawLongBits(stats[i]);
        }
        return bits;
    }
}
