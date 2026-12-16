package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `sea-map`'s recording through `SeaMapSeam` with the natives bound. */
final class SeaMapReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("sea-map-rs");
    }
}
