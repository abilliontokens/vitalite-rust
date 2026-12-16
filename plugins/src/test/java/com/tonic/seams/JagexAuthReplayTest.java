package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("jagex-auth-rs");
    }
}
