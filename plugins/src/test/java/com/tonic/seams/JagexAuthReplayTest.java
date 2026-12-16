package com.tonic.seams;

import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import org.junit.jupiter.api.Test;

import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.util.HashMap;
import java.util.Map;

import static com.tonic.seams.NativeReplayTest.jdkWordingOfWindows;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    private static final Map<Integer, Boolean> BINDS = new HashMap<>();

    /**
     * Whether a second listener binds {@code 127.0.0.1:port} while one already listens there, as
     * the scenario's and the sign-in's do: both set SO_REUSEADDR off Windows, which macOS lets
     * bind beside its twin while Linux refuses it.
     */
    private static final boolean A_SECOND_LISTENER_BINDS = aSecondListenerBinds();

    @Test
    void recordingReplaysThroughTheNatives() throws Exception {
        // Windows let any user bind the low ports this was recorded on. Where only root may bind
        // below 1024, a sign-in on such a port answers PORT_IN_USE where the recording waited it
        // out. One recorded answer also holds the JDK's Windows wording of a refused connection,
        // on a path that still runs on Java. Two more answer PORT_IN_USE because the scenario
        // holds the port, which macOS lets the sign-in bind beside.
        replay("jagex-auth-rs", recorded -> onAPortThisProcessCannotBind(recorded)
                || portHeldWhereTheSignInBindsAnyway(recorded)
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

    /** The scenario holds the port and the recording answered PORT_IN_USE, as this system does not. */
    private static boolean portHeldWhereTheSignInBindsAnyway(FacadeReplay.Case recorded) {
        return A_SECOND_LISTENER_BINDS
                && "loginScenario".equals(recorded.fn) && recorded.args.length > 2
                && recorded.expected != null
                && recorded.expected.contains("\"errorKind\":\"PORT_IN_USE\"")
                && holdsThePort(recorded.args[2]);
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

    /** Binds the loopback address twice with listeners made as the scenario's and the sign-in's are. */
    private static boolean aSecondListenerBinds() {
        try (ServerSocket held = newListener()) {
            held.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0));
            try (ServerSocket signIn = newListener()) {
                signIn.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),
                        held.getLocalPort()));
                return true;
            } catch (IOException e) {
                return false;
            }
        } catch (IOException e) {
            return false;
        }
    }

    /** An unbound listener with the options `TcpListener::bind` sets: SO_REUSEADDR off Windows. */
    private static ServerSocket newListener() throws IOException {
        ServerSocket socket = new ServerSocket();
        if (!System.getProperty("os.name", "").startsWith("Windows")) {
            socket.setReuseAddress(true);
        }
        return socket;
    }
}
