package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `object-map`'s recording through `ObjectMapSeam` with the natives bound. */
final class ObjectMapReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("object-map-rs");
    }
}
