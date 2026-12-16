package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `totp`'s recording through `TotpSeam` with the natives bound. */
final class TotpReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("totp-rs");
    }
}
