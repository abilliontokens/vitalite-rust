package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `dcmd-parsers`'s recording through `DcmdParsersSeam` with the natives bound. */
final class DcmdParsersReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("dcmd-parsers-rs");
    }
}
