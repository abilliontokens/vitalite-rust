package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `cache-client`'s recording through `CacheClientSeam` with the natives bound. */
final class CacheClientReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("cache-client-rs");
    }
}
