package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `frame-stats`' recording through `FrameStatsSeam` with the natives bound. */
final class FrameStatsReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("frame-stats-rs");
    }
}
