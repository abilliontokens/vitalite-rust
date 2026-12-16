package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `hub`'s recording through `HubSeam` with the natives bound. */
final class HubReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // hub's requests and state files still run on Java, and its recorded answers are the
        // JDK's on Windows: 152 of 2,680 differ on Linux alone, in path separators, in the wording
        // of a refused connection and in the exception a path with an authority raises.
        assumeWindows("152 recorded answers differ on Linux alone");
        replay("hub-rs");
    }
}
