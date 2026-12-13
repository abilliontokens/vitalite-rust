package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.IOException;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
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
    private static final ConcurrentHashMap<String, List<String>> REQUESTS = new ConcurrentHashMap<>();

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
                if (obj.has("bodyBase64") && !obj.get("bodyBase64").isJsonNull()) {
                    bodyBytes = Base64.getDecoder().decode(obj.get("bodyBase64").getAsString());
                } else if (obj.has("body") && !obj.get("body").isJsonNull()) {
                    bodyStr = obj.get("body").getAsString();
                } else {
                    bodyBytes = new byte[0];
                }
                routes.add(new Route(path, status, headers, bodyBytes, bodyStr));
            }
        }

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

        Route(String path, int status, Map<String, String> headers, byte[] bodyBytes, String bodyStr) {
            this.path = path;
            this.status = status;
            this.headers = headers;
            this.bodyBytes = bodyBytes;
            this.bodyStr = bodyStr;
        }
    }
}
