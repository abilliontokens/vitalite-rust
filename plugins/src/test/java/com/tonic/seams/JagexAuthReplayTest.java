package com.tonic.seams;

import org.junit.jupiter.api.Test;

import java.net.InetAddress;
import java.net.ServerSocket;
import java.util.HashMap;
import java.util.Map;

import static com.tonic.seams.NativeReplayTest.jdkWordingOfWindows;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    private static final Map<Integer, Boolean> BINDS = new HashMap<>();

    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // Windows let any user bind the low ports this was recorded on. Elsewhere only root may
        // bind below 1024, so a sign-in on such a port answers PORT_IN_USE where the recording
        // waited it out. One recorded answer also holds the JDK's Windows wording of a refused
        // connection, on a path that still runs on Java.
        replay("jagex-auth-rs", recorded -> onAPortThisProcessCannotBind(recorded)
                || jdkWordingOfWindows(recorded));
    }

    private static boolean onAPortThisProcessCannotBind(FacadeReplay.Case recorded) {
        if (!"loginScenario".equals(recorded.fn) || recorded.args.length == 0
                || !(recorded.args[0] instanceof Number)) {
            return false;
        }
        int port = ((Number) recorded.args[0]).intValue();
        return port > 0 && port < 1024 && !BINDS.computeIfAbsent(port, JagexAuthReplayTest::binds);
    }

    private static boolean binds(int port) {
        try (ServerSocket probe = new ServerSocket(port, 1, InetAddress.getByName("127.0.0.1"))) {
            return true;
        } catch (Exception e) {
            return false;
        }
    }
}
