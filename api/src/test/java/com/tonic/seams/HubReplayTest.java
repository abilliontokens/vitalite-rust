package com.tonic.seams;

import org.junit.jupiter.api.Test;

import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.util.HashMap;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** `hub`'s recording through `HubSeam` with the natives bound. */
final class HubReplayTest extends NativeReplayTest {
    /** A repository on this machine, with its port where the URL names one. */
    private static final Pattern LOOPBACK_URL =
            Pattern.compile("https?://(?:127\\.0\\.0\\.1|localhost)(?::(\\d+))?");

    private static final Map<Integer, Boolean> ANSWERS = new HashMap<>();

    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // hub's requests and state files still run on Java, and its recorded answers are the
        // JDK's on Windows: 152 of 2,680 differ on Linux alone, in path separators, in the wording
        // of a refused connection and in the exception a path with an authority raises.
        assumeWindows("152 recorded answers differ on Linux alone");
        // Two more record a refused connection to a repository on port 80, where nothing listened
        // when this was recorded. A system with a listener there (GitHub's Windows runner has one)
        // gets its answer instead.
        replay("hub-rs", HubReplayTest::refusedToAPortThatAnswersNow);
    }

    /** The recorded answer is a refused connection to a port with a listener on this system. */
    private static boolean refusedToAPortThatAnswersNow(FacadeReplay.Case recorded) {
        if (recorded.expected == null || !recorded.expected.contains("Connection refused")) {
            return false;
        }
        for (Object arg : recorded.args) {
            Matcher url = LOOPBACK_URL.matcher(String.valueOf(arg));
            while (url.find()) {
                int port = url.group(1) != null ? Integer.parseInt(url.group(1))
                        : url.group().startsWith("https:") ? 443 : 80;
                if (port > 0 && ANSWERS.computeIfAbsent(port, HubReplayTest::answers)) {
                    return true;
                }
            }
        }
        return false;
    }

    private static boolean answers(int port) {
        try (Socket probe = new Socket()) {
            probe.connect(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port), 1000);
            return true;
        } catch (Exception e) {
            return false;
        }
    }
}
