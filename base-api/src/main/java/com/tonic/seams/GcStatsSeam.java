package com.tonic.seams;

import com.tonic.services.profiler.gc.GCPauseAnalyzer;

public final class GcStatsSeam {
    private GcStatsSeam() {
    }

    public static long[] statsScenario(long[] durationsMs) {
        return GCPauseAnalyzer.statisticsOf(durationsMs);
    }
}
