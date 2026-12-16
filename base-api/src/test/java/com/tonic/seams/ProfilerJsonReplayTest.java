package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `profiler-json`'s recording through `ProfilerJsonSeam` with the natives bound. */
final class ProfilerJsonReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        replay("profiler-json-rs");
    }
}
