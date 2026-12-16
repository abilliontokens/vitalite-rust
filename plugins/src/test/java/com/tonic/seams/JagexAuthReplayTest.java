package com.tonic.seams;

import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import org.junit.jupiter.api.Test;

import java.net.InetAddress;
import java.net.ServerSocket;
import java.util.HashMap;
import java.util.Map;

import static com.tonic.seams.NativeReplayTest.jdkWordingOfWindows;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    private static final Map<Integer, Boolean> BINDS = new HashMap<>();

    /** What the port and the original answer on a port the scenario holds, measured on first use. */
    private static HeldPort heldPort;

    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // Windows let any user bind the low ports this was recorded on. Where only root may bind
        // below 1024, a sign-in on such a port answers PORT_IN_USE where the recording waited it
        // out. One recorded answer also holds the JDK's Windows wording of a refused connection,
        // on a path that still runs on Java. Two more answer PORT_IN_USE because the scenario
        // holds the port; whether that answer holds here is measured, for the port and for the
        // original alike (HeldPort).
        replay("jagex-auth-rs", recorded -> onAPortThisProcessCannotBind(recorded)
                || portHeldWhereBothBindAnyway(recorded)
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

    /**
     * The scenario holds the port and the recording answered PORT_IN_USE. It is left out only
     * where the original binds beside the held port on this system too, which is then this
     * system's answer and not the port's difference. Where the port answers what the recording
     * has, the case is replayed. Where the two differ, or where a held port answers differently
     * right after a sign-in used it, the test fails and says what each answered.
     */
    private static boolean portHeldWhereBothBindAnyway(FacadeReplay.Case recorded) {
        if (!"loginScenario".equals(recorded.fn) || recorded.args.length <= 2
                || recorded.expected == null
                || !recorded.expected.contains("\"errorKind\":\"PORT_IN_USE\"")
                || !holdsThePort(recorded.args[2])) {
            return false;
        }
        if (heldPort == null) {
            heldPort = HeldPort.measure();
        }
        return heldPort.leftOut();
    }

    /** A first request {@code {"occupyPort":true}}, read as the scenario reads it. */
    private static boolean holdsThePort(Object requestsJson) {
        if (!(requestsJson instanceof String)) {
            return false;
        }
        try {
            JsonElement first = new JsonParser().parse((String) requestsJson).getAsJsonArray().get(0);
            return first.isJsonObject() && first.getAsJsonObject().has("occupyPort")
                    && first.getAsJsonObject().get("occupyPort").getAsJsonPrimitive().isBoolean()
                    && first.getAsJsonObject().get("occupyPort").getAsBoolean();
        } catch (RuntimeException unreadable) {
            return false;
        }
    }

    private static boolean binds(int port) {
        try (ServerSocket probe = new ServerSocket(port, 1, InetAddress.getByName("127.0.0.1"))) {
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    /** Three answers of one sign-in on a held port: {@code PORT_IN_USE}, {@code LOOPBACK_TIMEOUT} or a throw. */
    private static final class HeldPort {
        private static final String PORT_IN_USE = "PORT_IN_USE";
        private static final String LOOPBACK_TIMEOUT = "LOOPBACK_TIMEOUT";
        private static final String HOLDS = "[{\"occupyPort\":true}]";
        private static final String UNIT = "vitalite.unit.jagex-auth";

        private final String port;
        private final String original;
        private final String portAfterASignIn;

        private HeldPort(String port, String original, String portAfterASignIn) {
            this.port = port;
            this.original = original;
            this.portAfterASignIn = portAfterASignIn;
        }

        /** Runs the scenario through the port and through the original's own Java route. */
        static HeldPort measure() {
            String saved = System.getProperty(UNIT);
            try {
                int fresh = freePort();
                String port = answer(false, fresh, HOLDS);
                String original = answer(true, freePort(), HOLDS);
                int used = freePort();
                answer(false, used, "[{\"occupyPort\":false}]");
                String after = answer(false, used, HOLDS);
                return new HeldPort(port, original, after);
            } finally {
                if (saved == null) {
                    System.clearProperty(UNIT);
                } else {
                    System.setProperty(UNIT, saved);
                }
            }
        }

        /** The only answer that leaves a case out is one the original gives here as well. */
        boolean leftOut() {
            if (LOOPBACK_TIMEOUT.equals(original)) {
                if (!original.equals(port)) {
                    throw differ();
                }
                return true;
            }
            // The original answers PORT_IN_USE here, as the recording has it.
            if (!PORT_IN_USE.equals(port) || !PORT_IN_USE.equals(portAfterASignIn)) {
                throw differ();
            }
            return false;
        }

        private AssertionError differ() {
            return new AssertionError("a sign-in on a port the scenario holds answers differently on "
                    + System.getProperty("os.name") + ": the port " + port + " on a fresh port and "
                    + portAfterASignIn + " right after a sign-in used it; the original " + original
                    + ". A recorded PORT_IN_USE (jagex-auth-rs lines 1222 and 1518) is neither"
                    + " replayed nor left out until the port and the original agree.");
        }

        /** One scenario of 1 ms on {@code port}: through the original's Java route when {@code original}. */
        private static String answer(boolean original, int port, String requests) {
            String saved = System.getProperty(UNIT);
            try {
                if (original) {
                    System.setProperty(UNIT, "java");
                } else {
                    System.clearProperty(UNIT);
                }
                String json = JagexAuthSeam.loginScenario(port, 1L, requests);
                JsonElement kind = JsonParser.parseString(json).getAsJsonObject().get("errorKind");
                return kind == null || kind.isJsonNull() ? json : kind.getAsString();
            } catch (Exception e) {
                return "threw " + e;
            } finally {
                if (saved == null) {
                    System.clearProperty(UNIT);
                } else {
                    System.setProperty(UNIT, saved);
                }
            }
        }

        private static int freePort() {
            try (ServerSocket probe = new ServerSocket(0)) {
                return probe.getLocalPort();
            } catch (Exception e) {
                throw new IllegalStateException("no free loopback port", e);
            }
        }
    }
}
