package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `pathfinder`'s recording through `PathfinderSeam` with the natives bound. */
final class PathfinderReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("pathfinder-rs");
    }
}
