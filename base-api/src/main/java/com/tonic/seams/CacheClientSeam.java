package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.util.jagex.CacheClient;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.util.Base64;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.logging.Handler;
import java.util.logging.Level;
import java.util.logging.LogRecord;
import java.util.logging.Logger;

public final class CacheClientSeam {
    private CacheClientSeam() {
    }

    public static String fetch(String serverScriptJson, int revision, int[] keys, int timeoutSeconds) {
        if (!SeamJson.isStrictJson(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        if (keys == null || keys.length > 32 || timeoutSeconds < 0 || timeoutSeconds > 5) {
            return "{\"invalidInput\":\"bounds\"}";
        }
        JsonObject root;
        try {
            JsonElement el = JsonParser.parseString(serverScriptJson);
            if (!el.isJsonObject()) {
                return "{\"invalidInput\":\"script\"}";
            }
            root = el.getAsJsonObject();
        } catch (Exception e) {
            return "{\"invalidInput\":\"script\"}";
        }

        boolean refuse = root.has("refuse") && root.get("refuse").isJsonPrimitive()
                && root.get("refuse").getAsJsonPrimitive().isBoolean()
                && root.get("refuse").getAsBoolean();
        Integer portOverride = null;
        if (root.has("portOverride") && root.get("portOverride").isJsonPrimitive()
                && root.get("portOverride").getAsJsonPrimitive().isNumber()) {
            portOverride = root.get("portOverride").getAsInt();
        }
        JsonArray steps = new JsonArray();
        if (root.has("steps")) {
            if (!root.get("steps").isJsonArray()) {
                return "{\"invalidInput\":\"script\"}";
            }
            steps = root.getAsJsonArray("steps");
            for (JsonElement stepEl : steps) {
                if (!stepEl.isJsonObject()) {
                    return "{\"invalidInput\":\"script\"}";
                }
                JsonObject st = stepEl.getAsJsonObject();
                if (st.has("refuse") && st.get("refuse").isJsonPrimitive()
                        && st.get("refuse").getAsJsonPrimitive().isBoolean()
                        && st.get("refuse").getAsBoolean()) {
                    refuse = true;
                }
                if (st.has("write")) {
                    if (!st.get("write").isJsonPrimitive() || !st.get("write").getAsJsonPrimitive().isString()) {
                        return "{\"invalidInput\":\"script\"}";
                    }
                    if (tryHex(st.get("write").getAsString()) == null) {
                        return "{\"invalidInput\":\"hex\"}";
                    }
                }
                if (st.has("sleepMs")) {
                    if (!st.get("sleepMs").isJsonPrimitive() || !st.get("sleepMs").getAsJsonPrimitive().isNumber()) {
                        return "{\"invalidInput\":\"script\"}";
                    }
                    int ms = st.get("sleepMs").getAsInt();
                    if (ms < 0 || ms > 4000) {
                        return "{\"invalidInput\":\"sleep\"}";
                    }
                }
            }
        }

        Logger logger = Logger.getLogger(CacheClient.class.getName());
        boolean prevUseParent = logger.getUseParentHandlers();
        AtomicBoolean sawSevere = new AtomicBoolean(false);
        Handler captureHandler = new Handler() {
            @Override
            public void publish(LogRecord record) {
                if (record != null && record.getLevel() == Level.SEVERE
                        && "Error fetching master index".equals(record.getMessage())) {
                    sawSevere.set(true);
                }
            }
            @Override public void flush() {}
            @Override public void close() {}
        };
        logger.setUseParentHandlers(false);
        logger.addHandler(captureHandler);

        ByteArrayOutputStream received = new ByteArrayOutputStream();
        ServerSocket server = null;
        Thread serverThread = null;
        int port;
        byte[] index = null;
        try {
            if (portOverride != null) {
                port = portOverride;
            } else if (refuse) {
                try (ServerSocket tmp = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) {
                    port = tmp.getLocalPort();
                }
            } else {
                server = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"));
                server.setSoTimeout(3000);
                port = server.getLocalPort();
                final ServerSocket ss = server;
                final JsonArray finalSteps = steps;
                serverThread = new Thread(() -> runScript(ss, finalSteps, received), "CacheClientSeamSrv");
                serverThread.setDaemon(true);
                serverThread.start();
            }
            index = CacheClient.fetchMasterIndex("127.0.0.1", port, revision, keys, timeoutSeconds);
        } catch (Throwable t) {
            sawSevere.set(true);
        } finally {
            if (serverThread != null) {
                try {
                    serverThread.join(2500);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                }
            }
            if (server != null) {
                try {
                    server.close();
                } catch (Exception ignored) {
                }
            }
            logger.removeHandler(captureHandler);
            logger.setUseParentHandlers(prevUseParent);
        }

        String idxB64 = index == null ? null : Base64.getEncoder().encodeToString(index);
        String recvHex = toHex(received.toByteArray());
        return "{\"index\":" + SeamJson.escapeString(idxB64)
                + ",\"severe\":" + sawSevere.get()
                + ",\"received\":" + SeamJson.escapeString(recvHex) + "}";
    }

    private static void runScript(ServerSocket ss, JsonArray steps, ByteArrayOutputStream received) {
        Socket sock = null;
        boolean read = false;
        try {
            sock = ss.accept();
            sock.setSoTimeout(3000);
            sock.setTcpNoDelay(true);
            InputStream in = sock.getInputStream();
            OutputStream out = sock.getOutputStream();
            for (JsonElement el : steps) {
                JsonObject st = el.getAsJsonObject();
                if (st.has("read")) {
                    int n = st.get("read").getAsInt();
                    read = true;
                    byte[] buf = new byte[Math.max(0, n)];
                    int off = 0;
                    while (off < buf.length) {
                        int r = in.read(buf, off, buf.length - off);
                        if (r < 0) break;
                        off += r;
                    }
                    synchronized (received) {
                        received.write(buf, 0, off);
                    }
                }
                if (st.has("write")) {
                    byte[] data = tryHex(st.get("write").getAsString());
                    if (data != null && data.length > 0) {
                        out.write(data);
                        out.flush();
                    }
                }
                if (st.has("sleepMs")) {
                    int ms = st.get("sleepMs").getAsInt();
                    if (ms > 0) {
                        Thread.sleep(ms);
                    }
                }
                if (st.has("close") && st.get("close").getAsBoolean()) {
                    return;
                }
            }
        } catch (Exception ignored) {
        } finally {
            if (sock != null) {
                if (!read) {
                    endWithoutReading(sock);
                }
                try {
                    sock.close();
                } catch (java.io.IOException ignored) {
                }
            }
        }
    }

    /**
     * Ends a script that read nothing as one whose close came before the request, whatever the
     * timing: the FIN goes first and what the client sends is then read and dropped, so the
     * client's connect and request always land on an open socket and it reads an end of stream,
     * as the recording has it. A close the moment the connection is accepted can reach the client
     * as a failed connect instead. The script reads nothing, so nothing is logged.
     */
    private static void endWithoutReading(Socket sock) {
        try {
            sock.shutdownOutput();
            InputStream in = sock.getInputStream();
            byte[] sink = new byte[4096];
            while (in.read(sink) >= 0) {
                // dropped
            }
        } catch (java.io.IOException ended) {
            // the client went first, or the read ran out of its 3 s
        }
    }

    private static byte[] tryHex(String hex) {
        if (hex == null || (hex.length() & 1) != 0) return null;
        byte[] out = new byte[hex.length() / 2];
        for (int i = 0; i < hex.length(); i += 2) {
            int hi = Character.digit(hex.charAt(i), 16);
            int lo = Character.digit(hex.charAt(i + 1), 16);
            if (hi < 0 || lo < 0) return null;
            out[i / 2] = (byte) ((hi << 4) | lo);
        }
        return out;
    }

    private static String toHex(byte[] bytes) {
        char[] chars = new char[bytes.length * 2];
        final char[] lut = "0123456789abcdef".toCharArray();
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xFF;
            chars[i * 2] = lut[v >>> 4];
            chars[i * 2 + 1] = lut[v & 0x0F];
        }
        return new String(chars);
    }
}
