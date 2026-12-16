package com.tonic.seams;

import org.junit.jupiter.api.Test;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // Any user may bind a port below 1024 on Windows, where this was recorded; elsewhere only
        // root may, so a sign-in on such a port answers PORT_IN_USE where Windows waited it out.
        replay("jagex-auth-rs", offWindows(JagexAuthReplayTest::privilegedPort));
    }

    private static boolean privilegedPort(FacadeReplay.Case recorded) {
        return "loginScenario".equals(recorded.fn) && recorded.args.length > 0
                && recorded.args[0] instanceof Number
                && ((Number) recorded.args[0]).longValue() >= 0
                && ((Number) recorded.args[0]).longValue() < 1024;
    }
}
