package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `collision-map`'s recording through `CollisionMapSeam` with the natives bound. */
final class CollisionMapReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("collision-map-rs");
    }
}
