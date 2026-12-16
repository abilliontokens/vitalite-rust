package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `hub`'s recording through `HubSeam` with the natives bound. */
final class HubReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("hub-rs");
    }
}
