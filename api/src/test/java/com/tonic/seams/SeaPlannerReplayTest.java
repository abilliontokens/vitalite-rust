package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `sea-planner`'s recording through `SeaPlannerSeam` with the natives bound. */
final class SeaPlannerReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("sea-planner-rs");
    }
}
