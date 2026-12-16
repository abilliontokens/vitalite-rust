package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `gc-pause-stats`' recording through `GcStatsSeam` with the natives bound. */
final class GcPauseStatsReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("gc-pause-stats-rs");
    }
}
