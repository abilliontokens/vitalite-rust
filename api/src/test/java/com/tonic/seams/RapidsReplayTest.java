package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `rapids`' recording through `RapidsSeam` with the natives bound. */
final class RapidsReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("rapids-rs");
    }
}
