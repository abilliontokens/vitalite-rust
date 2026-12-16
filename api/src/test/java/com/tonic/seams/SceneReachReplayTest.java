package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `scene-reach`'s recording through `SceneReachSeam` with the natives bound. */
final class SceneReachReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("scene-reach-rs");
    }
}
