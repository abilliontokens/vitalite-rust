package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `sea-graph`'s recording through `SeaGraphSeam` with the natives bound. */
final class SeaGraphReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("sea-graph-rs");
    }
}
