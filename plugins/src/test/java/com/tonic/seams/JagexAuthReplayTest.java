package com.tonic.seams;

import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import org.junit.jupiter.api.Test;

import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.HashMap;
import java.util.Map;

import static com.tonic.seams.NativeReplayTest.jdkWordingOfWindows;

/** `jagex-auth`'s recording through `JagexAuthSeam` with the natives bound. */
final class JagexAuthReplayTest extends NativeReplayTest {
    private static final Map<Integer, Boolean> BINDS = new HashMap<>();

    /**
     * Whether the sign-in's listener binds on this system while the scenario's holds the port as
     * it holds it when the sign-in binds, with the scripted browser's connection waiting in its
     * backlog. Both are `TcpListener::bind` on `127.0.0.1`, which sets SO_REUSEADDR off Windows;
     * macOS lets the second bind beside the first there, while Windows and Linux refuse it.
     */
    private static final boolean SIGN_IN_BINDS_BESIDE_THE_HELD_PORT = signInBindsBesideTheHeldPort();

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
        return SIGN_IN_BINDS_BESIDE_THE_HELD_PORT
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

    /** The scenario's listener with a connection in its backlog, then the sign-in's beside it. */
    private static boolean signInBindsBesideTheHeldPort() {
        try (ServerSocket held = newListener()) {
            held.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), 0));
            int port = held.getLocalPort();
            try (Socket browser = new Socket(InetAddress.getByName("127.0.0.1"), port);
                 ServerSocket signIn = newListener()) {
                signIn.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port));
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
