package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `trajectory`'s recording through `TrajectorySeam` with the natives bound. */
final class TrajectoryReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("trajectory-rs");
    }
}
