package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Base64;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;

/**
 * Deterministic loopback HTTP server for ADR-018 HTTP unit seams.
 * Uses strict RFC 8259 JSON parsing for scriptJson so Java and Rust serde_json agree on
 * valid vs invalid synthetic seam inputs.
 */
public final class SeamHttpServer {
    private static final ConcurrentHashMap<String, HttpServer> SERVERS = new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<String, ServerSocket> RAW_SERVERS = new ConcurrentHashMap<>();
    private static final ConcurrentHashMap<String, List<String>> REQUESTS = new ConcurrentHashMap<>();

    static {
        // The plain HttpServer logs a timestamped WARNING whenever it forces
        // contentLen = -1 (204/304/1xx responses); scenario stderr must stay deterministic.
        java.util.logging.Logger.getLogger("com.sun.net.httpserver")
                .setLevel(java.util.logging.Level.OFF);
    }

    private SeamHttpServer() {
    }

    public static boolean isValidScript(String scriptJson) {
        if (scriptJson == null || scriptJson.isEmpty()) {
            return false;
        }
        try {
            JsonObject obj = parseStrictObject(scriptJson);
            if (obj == null) {
                return false;
            }
            if (obj.has("refuse") && (!obj.get("refuse").isJsonPrimitive() || !obj.get("refuse").getAsJsonPrimitive().isBoolean())) {
                return false;
            }
            if (obj.has("routes")) {
                if (!obj.get("routes").isJsonArray()) {
                    return false;
                }
                for (JsonElement el : obj.getAsJsonArray("routes")) {
                    if (!el.isJsonObject()) {
                        return false;
                    }
                    JsonObject r = el.getAsJsonObject();
                    if (r.has("path") && (!r.get("path").isJsonPrimitive() || !r.get("path").getAsJsonPrimitive().isString())) {
                        return false;
                    }
                    if (r.has("status") && (!r.get("status").isJsonPrimitive() || !r.get("status").getAsJsonPrimitive().isNumber())) {
                        return false;
                    }
                    if (r.has("headers")) {
                        if (!r.get("headers").isJsonObject()) {
                            return false;
                        }
                        for (Map.Entry<String, JsonElement> h : r.getAsJsonObject("headers").entrySet()) {
                            if (!h.getValue().isJsonPrimitive() || !h.getValue().getAsJsonPrimitive().isString()) {
                                return false;
                            }
                        }
                    }
                    if (r.has("bodyBase64") && !r.get("bodyBase64").isJsonNull()) {
                        if (!r.get("bodyBase64").isJsonPrimitive() || !r.get("bodyBase64").getAsJsonPrimitive().isString()) {
                            return false;
                        }
                        Base64.getDecoder().decode(r.get("bodyBase64").getAsString());
                    }
                    if (r.has("body") && !r.get("body").isJsonNull()) {
                        if (!r.get("body").isJsonPrimitive() || !r.get("body").getAsJsonPrimitive().isString()) {
                            return false;
                        }
                    }
                    if (r.has("rawBase64") && !r.get("rawBase64").isJsonNull()) {
                        if (!r.get("rawBase64").isJsonPrimitive() || !r.get("rawBase64").getAsJsonPrimitive().isString()) {
                            return false;
                        }
                        Base64.getDecoder().decode(r.get("rawBase64").getAsString());
                    }
                    for (String numField : new String[]{"delayMs", "splitAt", "splitDelayMs"}) {
                        if (r.has(numField) && (!r.get(numField).isJsonPrimitive() || !r.get(numField).getAsJsonPrimitive().isNumber())) {
                            return false;
                        }
                    }
                }
            }
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    private static JsonObject parseStrictObject(String json) throws IOException {
        JsonReader reader = new JsonReader(new StringReader(json));
        reader.setLenient(false);
        JsonElement el = JsonParser.parseReader(reader);
        if (reader.peek() != JsonToken.END_DOCUMENT) {
            return null;
        }
        return el.isJsonObject() ? el.getAsJsonObject() : null;
    }

    public static String startServer(String scriptJson) throws IOException {
        JsonObject root = parseStrictObject(scriptJson);
        if (root == null) {
            throw new IllegalArgumentException("invalid server script");
        }

        boolean refuse = root.has("refuse") && root.get("refuse").getAsBoolean();
        if (refuse) {
            int port;
            try (ServerSocket ss = new ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))) {
                port = ss.getLocalPort();
            }
            return "http://127.0.0.1:" + port;
        }

        List<Route> routes = new ArrayList<>();
        if (root.has("routes") && root.get("routes").isJsonArray()) {
            JsonArray arr = root.getAsJsonArray("routes");
            for (JsonElement el : arr) {
                JsonObject obj = el.getAsJsonObject();
                String path = obj.has("path") ? obj.get("path").getAsString() : "/";
                int status = obj.has("status") ? obj.get("status").getAsInt() : 200;
                Map<String, String> headers = new LinkedHashMap<>();
                if (obj.has("headers") && obj.get("headers").isJsonObject()) {
                    for (Map.Entry<String, JsonElement> h : obj.getAsJsonObject("headers").entrySet()) {
                        headers.put(h.getKey(), h.getValue().getAsString());
                    }
                }
                byte[] bodyBytes = null;
                String bodyStr = null;
                byte[] rawBytes = null;
                if (obj.has("rawBase64") && !obj.get("rawBase64").isJsonNull()) {
                    rawBytes = Base64.getDecoder().decode(obj.get("rawBase64").getAsString());
                } else if (obj.has("bodyBase64") && !obj.get("bodyBase64").isJsonNull()) {
                    bodyBytes = Base64.getDecoder().decode(obj.get("bodyBase64").getAsString());
                } else if (obj.has("body") && !obj.get("body").isJsonNull()) {
                    bodyStr = obj.get("body").getAsString();
                } else {
                    bodyBytes = new byte[0];
                }
                long delayMs = obj.has("delayMs") ? obj.get("delayMs").getAsLong() : 0;
                long splitAt = obj.has("splitAt") ? obj.get("splitAt").getAsLong() : -1;
                long splitDelayMs = obj.has("splitDelayMs") ? obj.get("splitDelayMs").getAsLong() : 0;
                routes.add(new Route(path, status, headers, bodyBytes, bodyStr, rawBytes, delayMs, splitAt, splitDelayMs));
            }
        }

        boolean needsRaw = routes.stream().anyMatch(r -> r.rawBytes != null || r.delayMs != 0 || r.splitAt >= 0);
        if (needsRaw) {
            return startRawServer(routes);
        }

        java.util.logging.Logger.getLogger("com.sun.net.httpserver")
                .setLevel(java.util.logging.Level.OFF);
        HttpServer http = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        String base = "http://127.0.0.1:" + http.getAddress().getPort();
        List<String> reqLog = new ArrayList<>();
        SERVERS.put(base, http);
        REQUESTS.put(base, reqLog);

        http.createContext("/", exchange -> handle(exchange, base, routes, reqLog));
        http.setExecutor(Executors.newCachedThreadPool(r -> {
            Thread t = new Thread(r, "SeamHttpServer");
            t.setDaemon(true);
            return t;
        }));
        http.start();
        return base;
    }

    public static boolean stopServer(String baseUrl) {
        if (baseUrl == null) {
            return false;
        }
        REQUESTS.remove(baseUrl);
        ServerSocket raw = RAW_SERVERS.remove(baseUrl);
        if (raw != null) {
            try {
                raw.close();
            } catch (IOException ignored) {
            }
            return true;
        }
        HttpServer srv = SERVERS.remove(baseUrl);
        if (srv != null) {
            srv.stop(0);
            return true;
        }
        return false;
    }

    public static String[] recordedRequests(String baseUrl) {
        List<String> list = REQUESTS.get(baseUrl);
        if (list == null) {
            return new String[0];
        }
        synchronized (list) {
            return list.toArray(new String[0]);
        }
    }

    // Raw-socket server used when a route carries rawBase64/delayMs/splitAt: the JDK HttpServer
    // cannot emit byte-exact or split responses. Normal routes are framed manually to match handle().
    private static String startRawServer(List<Route> routes) throws IOException {
        ServerSocket ss = new ServerSocket(0, 50, java.net.InetAddress.getByName("127.0.0.1"));
        String base = "http://127.0.0.1:" + ss.getLocalPort();
        List<String> reqLog = new ArrayList<>();
        RAW_SERVERS.put(base, ss);
        REQUESTS.put(base, reqLog);
        Thread acceptor = new Thread(() -> {
            while (!ss.isClosed()) {
                try {
                    Socket conn = ss.accept();
                    Thread t = new Thread(() -> handleRaw(conn, base, routes, reqLog), "SeamHttpServerRaw");
                    t.setDaemon(true);
                    t.start();
                } catch (IOException e) {
                    return;
                }
            }
        }, "SeamHttpServerRawAccept");
        acceptor.setDaemon(true);
        acceptor.start();
        return base;
    }

    private static void handleRaw(Socket conn, String baseUrl, List<Route> routes, List<String> reqLog) {
        try {
            conn.setSoTimeout(10000);
            ByteArrayOutputStream buf = new ByteArrayOutputStream();
            byte[] tmp = new byte[4096];
            boolean done = false;
            while (!done) {
                int n = conn.getInputStream().read(tmp);
                if (n < 0) {
                    break;
                }
                buf.write(tmp, 0, n);
                String soFar = buf.toString(StandardCharsets.ISO_8859_1);
                if (soFar.contains("\r\n\r\n") || soFar.contains("\n\n")) {
                    done = true;
                }
                if (buf.size() > 65536) {
                    break;
                }
            }
            String head = buf.toString(StandardCharsets.ISO_8859_1);
            String firstLine = head.lines().findFirst().orElse("");
            String[] parts = firstLine.split(" ");
            String method = parts.length > 0 ? parts[0] : "";
            String target = parts.length > 1 ? parts[1] : "/";
            String reqPath = target.split("\\?", 2)[0];
            synchronized (reqLog) {
                reqLog.add(method + " " + reqPath);
            }
            Route matched = null;
            for (Route r : routes) {
                if (r.path.equals(reqPath)) {
                    matched = r;
                    break;
                }
            }
            byte[] response;
            long delayMs = 0;
            long splitAt = -1;
            long splitDelayMs = 0;
            if (matched == null) {
                response = framedResponse(404, Map.of(), "not found".getBytes(StandardCharsets.UTF_8), baseUrl);
            } else {
                delayMs = matched.delayMs;
                splitAt = matched.splitAt;
                splitDelayMs = matched.splitDelayMs;
                if (matched.rawBytes != null) {
                    response = replaceBaseBytes(matched.rawBytes, baseUrl.getBytes(StandardCharsets.UTF_8));
                } else {
                    byte[] payload = matched.bodyBytes != null ? matched.bodyBytes
                            : matched.bodyStr.replace("{BASE}", baseUrl).getBytes(StandardCharsets.UTF_8);
                    response = framedResponse(matched.status, matched.headers, payload, baseUrl);
                }
            }
            if (delayMs > 0) {
                Thread.sleep(delayMs);
            }
            OutputStream out = conn.getOutputStream();
            if (splitAt >= 0 && splitAt < response.length) {
                out.write(response, 0, (int) splitAt);
                out.flush();
                if (splitDelayMs > 0) {
                    Thread.sleep(splitDelayMs);
                }
                out.write(response, (int) splitAt, response.length - (int) splitAt);
            } else {
                out.write(response);
            }
            out.flush();
            conn.shutdownOutput();
            conn.setSoTimeout(100);
            try {
                byte[] sink = new byte[1024];
                while (conn.getInputStream().read(sink) >= 0) {
                    // drain
                }
            } catch (IOException ignored) {
            }
        } catch (Exception ignored) {
        } finally {
            try {
                conn.close();
            } catch (IOException ignored) {
            }
        }
    }

    private static byte[] framedResponse(int status, Map<String, String> headers, byte[] payload, String baseUrl) {
        StringBuilder head = new StringBuilder();
        head.append("HTTP/1.1 ").append(status).append(' ').append(reasonPhrase(status)).append("\r\n");
        for (Map.Entry<String, String> h : headers.entrySet()) {
            head.append(h.getKey()).append(": ").append(h.getValue().replace("{BASE}", baseUrl)).append("\r\n");
        }
        boolean noBody = payload.length == 0 && (status == 204 || status == 304);
        if (!noBody) {
            head.append("Content-Length: ").append(payload.length).append("\r\n");
        }
        head.append("\r\n");
        byte[] headBytes = head.toString().getBytes(StandardCharsets.ISO_8859_1);
        if (noBody) {
            return headBytes;
        }
        byte[] out = new byte[headBytes.length + payload.length];
        System.arraycopy(headBytes, 0, out, 0, headBytes.length);
        System.arraycopy(payload, 0, out, headBytes.length, payload.length);
        return out;
    }

    private static byte[] replaceBaseBytes(byte[] data, byte[] base) {
        byte[] needle = "{BASE}".getBytes(StandardCharsets.US_ASCII);
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        int i = 0;
        while (i < data.length) {
            boolean matches = i + needle.length <= data.length;
            if (matches) {
                for (int j = 0; j < needle.length; j++) {
                    if (data[i + j] != needle[j]) {
                        matches = false;
                        break;
                    }
                }
            }
            if (matches) {
                out.write(base, 0, base.length);
                i += needle.length;
            } else {
                out.write(data[i]);
                i++;
            }
        }
        return out.toByteArray();
    }

    private static String reasonPhrase(int status) {
        switch (status) {
            case 200:
                return "OK";
            case 201:
                return "Created";
            case 204:
                return "No Content";
            case 301:
                return "Moved Permanently";
            case 302:
                return "Found";
            case 303:
                return "See Other";
            case 304:
                return "Not Modified";
            case 307:
                return "Temporary Redirect";
            case 308:
                return "Permanent Redirect";
            case 400:
                return "Bad Request";
            case 401:
                return "Unauthorized";
            case 403:
                return "Forbidden";
            case 404:
                return "Not Found";
            case 409:
                return "Conflict";
            case 429:
                return "Too Many Requests";
            case 500:
                return "Internal Server Error";
            case 502:
                return "Bad Gateway";
            case 503:
                return "Service Unavailable";
            default:
                return "";
        }
    }

    private static void handle(HttpExchange ex, String baseUrl, List<Route> routes, List<String> reqLog) throws IOException {
        String reqPath = ex.getRequestURI().getRawPath();
        synchronized (reqLog) {
            reqLog.add(ex.getRequestMethod() + " " + reqPath);
        }
        Route matched = null;
        for (Route r : routes) {
            if (r.path.equals(reqPath)) {
                matched = r;
                break;
            }
        }
        if (matched == null) {
            byte[] notFound = "not found".getBytes(StandardCharsets.UTF_8);
            ex.sendResponseHeaders(404, notFound.length);
            try (OutputStream os = ex.getResponseBody()) {
                os.write(notFound);
            }
            return;
        }
        for (Map.Entry<String, String> h : matched.headers.entrySet()) {
            ex.getResponseHeaders().add(h.getKey(), h.getValue().replace("{BASE}", baseUrl));
        }
        byte[] payload;
        if (matched.bodyBytes != null) {
            payload = matched.bodyBytes;
        } else {
            payload = matched.bodyStr.replace("{BASE}", baseUrl).getBytes(StandardCharsets.UTF_8);
        }
        if (payload.length == 0 && (matched.status == 204 || matched.status == 304)) {
            ex.sendResponseHeaders(matched.status, -1);
            ex.close();
        } else {
            ex.sendResponseHeaders(matched.status, payload.length);
            try (OutputStream os = ex.getResponseBody()) {
                os.write(payload);
            }
        }
    }

    private static final class Route {
        final String path;
        final int status;
        final Map<String, String> headers;
        final byte[] bodyBytes;
        final String bodyStr;
        final byte[] rawBytes;
        final long delayMs;
        final long splitAt;
        final long splitDelayMs;

        Route(String path, int status, Map<String, String> headers, byte[] bodyBytes, String bodyStr,
              byte[] rawBytes, long delayMs, long splitAt, long splitDelayMs) {
            this.path = path;
            this.status = status;
            this.headers = headers;
            this.bodyBytes = bodyBytes;
            this.bodyStr = bodyStr;
            this.rawBytes = rawBytes;
            this.delayMs = delayMs;
            this.splitAt = splitAt;
            this.splitDelayMs = splitDelayMs;
        }
    }
}
