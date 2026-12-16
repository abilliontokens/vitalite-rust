package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;
import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import com.tonic.plugins.profiles.jagex.JagexAuthClient;
import com.tonic.plugins.profiles.jagex.JagexAuthException;
import com.tonic.plugins.profiles.jagex.JagexLogin;
import com.tonic.plugins.profiles.jagex.JagexLoginException;
import com.tonic.plugins.profiles.jagex.model.JagCharacter;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executors;

/**
 * The Jagex auth service calls and the loopback browser sign-in as one seam.
 *
 * <p>The auth scenarios take a strict-JSON script {@code {"refuse":true|"routes":[{"path","status",
 * "headers","body"|"bodyBase64"}]}}: a script that is not a JSON object reports {@code INVALID}; an
 * unmatched path answers 404 "not found"; the first route of a path wins; a header value or a body
 * may hold {@code {BASE}} for the server's URL; {@code refuse} closes the listener first so the
 * connect is refused. Every request is recorded as {@code {"method","path","query","headers","body"}}
 * with the server's URL and port written {@code {BASE}}.
 *
 * <p>The login scenario plays the browser against the sign-in's loopback: each element of
 * requestsJson is a request line, or an object {@code {"request","delayMs","cancel","empty"}} acted
 * on at that point ({@code cancel} ends the sign-in, {@code empty} connects and closes without a
 * request); {@code {state}} and {@code {nonce}} in a line are the sign-in's real values. A first
 * object may hold {@code {"occupyPort":true}} to hold the port before the sign-in binds it.
 * {@code requestsServed} names the requests the sign-in served, in that order.
 */
public final class JagexAuthSeam {
    private static final ConcurrentHashMap<HttpServer, List<String>> REQUESTS = new ConcurrentHashMap<>();

    private JagexAuthSeam() {
    }

    public static String sessionScenario(String scriptJson, String idToken) {
        String value = "";
        String kind = "";
        String detail = "";
        List<String> requests = new ArrayList<>();
        HttpServer server = null;
        try {
            JsonObject script = parseScript(scriptJson);
            if (script == null) {
                return scenarioJson("", "INVALID", "script", requests);
            }
            String[] url = new String[1];
            List<String> log = new ArrayList<>();
            server = startServer(script, log, url);
            if (server == null) {
                return scenarioJson("", "", "", requests);
            }
            JagexAuthClient client = new JagexAuthClient(url[0]);
            value = client.createSession(idToken);
        } catch (JagexAuthException e) {
            kind = kind(e);
            detail = e.getHttpStatus() + " " + e.getMessage();
        } catch (Throwable t) {
            kind = "THROW";
            detail = t.getClass().getName() + ": " + t.getMessage();
        } finally {
            requests.addAll(stopServer(server));
        }
        return scenarioJson(value, kind, detail, requests);
    }

    public static String charactersScenario(String scriptJson, String sessionId) {
        String value = "";
        String kind = "";
        String detail = "";
        List<String> requests = new ArrayList<>();
        HttpServer server = null;
        try {
            JsonObject script = parseScript(scriptJson);
            if (script == null) {
                return scenarioJson("", "INVALID", "script", requests);
            }
            String[] url = new String[1];
            List<String> log = new ArrayList<>();
            server = startServer(script, log, url);
            if (server == null) {
                return scenarioJson("", "", "", requests);
            }
            JagexAuthClient client = new JagexAuthClient(url[0]);
            try {
                client.createSession("seed");
            } catch (JagexAuthException ignored) {
                // the cookies the seed reply set are all this scenario wants from it
            }
            List<JagCharacter> characters = client.listCharacters(sessionId);
            value = charactersJson(characters);
        } catch (JagexAuthException e) {
            kind = kind(e);
            detail = e.getHttpStatus() + " " + e.getMessage();
        } catch (Throwable t) {
            kind = "THROW";
            detail = t.getClass().getName() + ": " + t.getMessage();
        } finally {
            requests.addAll(stopServer(server));
        }
        return scenarioJson(value, kind, detail, requests);
    }

    public static String challengeScenario(int status, String cfMitigatedOrNull, String body) {
        boolean challenge = JagexAuthClient.isChallenge(status, Optional.ofNullable(cfMitigatedOrNull), body);
        return "{\"challenge\":" + challenge + "}";
    }

    public static String loginScenario(int port, long timeoutMs, String requestsJson) {
        JsonArray requests = parseRequests(requestsJson);
        boolean occupyPort = false;
        if (requests.size() > 0 && requests.get(0).isJsonObject()) {
            JsonObject first = requests.get(0).getAsJsonObject();
            occupyPort = first.has("occupyPort") && first.get("occupyPort").getAsBoolean();
        }
        ServerSocket held = null;
        if (occupyPort) {
            try {
                held = new ServerSocket(port);
            } catch (IOException ignored) {
                held = null;
            }
        }
        List<String> served = new ArrayList<>();
        java.util.concurrent.atomic.AtomicBoolean running = new java.util.concurrent.atomic.AtomicBoolean(true);
        JagexLogin login = new JagexLogin(port);
        String realAuthorizeUrl = login.getAuthorizeUrl();
        Thread browser = new Thread(
                () -> browse(port, requests, login, realAuthorizeUrl, served, running), "JagexAuthSeamBrowser");
        browser.setDaemon(true);
        browser.start();
        String idToken = "";
        JagexLoginException.Kind kind = null;
        Throwable other = null;
        try {
            idToken = login.await(url -> {
            }, Duration.ofMillis(timeoutMs));
        } catch (JagexLoginException e) {
            kind = e.getKind();
        } catch (Throwable t) {
            other = t;
        }
        login.cancel();
        // The scripted browser must never outlive its scenario: a late connect would land on the
        // next scenario's loopback port and answer it with a stale sign-in attempt. So it is
        // stopped before it is joined: it then ends after at most one connect attempt, and the
        // join keeps the scenario from returning while one is still in flight.
        running.set(false);
        try {
            browser.join(2000);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        if (held != null) {
            try {
                held.close();
            } catch (IOException ignored) {
                // best effort
            }
        }
        Throwable failure = kind != null ? new JagexLoginException(kind) : other;
        return loginJson(normalizeTokens(realAuthorizeUrl), idToken, kind == null ? "" : kind.name(), served, failure);
    }

    private static void browse(int port, JsonArray requests, JagexLogin login, String authorizeUrl,
                               List<String> served, java.util.concurrent.atomic.AtomicBoolean running) {
        Map<String, String> tokens = new TreeMap<>();
        int stateAt = authorizeUrl.indexOf("state=");
        if (stateAt >= 0) {
            String rest = authorizeUrl.substring(stateAt + "state=".length());
            int end = rest.indexOf('&');
            tokens.put("state", decode(rest.substring(0, end < 0 ? rest.length() : end)));
        }
        int nonceAt = authorizeUrl.indexOf("nonce=");
        if (nonceAt >= 0) {
            String rest = authorizeUrl.substring(nonceAt + "nonce=".length());
            int end = rest.indexOf('&');
            tokens.put("nonce", decode(rest.substring(0, end < 0 ? rest.length() : end)));
        }
        for (JsonElement element : requests) {
            String request = "GET /";
            long delayMs = 0;
            boolean cancel = false;
            boolean empty = false;
            if (element.isJsonObject()) {
                JsonObject o = element.getAsJsonObject();
                if (o.has("occupyPort")) {
                    continue;
                }
                if (o.has("request") && !o.get("request").isJsonNull()) {
                    request = o.get("request").getAsString();
                }
                if (o.has("delayMs")) {
                    delayMs = o.get("delayMs").getAsLong();
                }
                cancel = o.has("cancel") && o.get("cancel").getAsBoolean();
                empty = o.has("empty") && o.get("empty").getAsBoolean();
            } else if (element.isJsonPrimitive()) {
                request = element.getAsString();
            }
            for (Map.Entry<String, String> token : tokens.entrySet()) {
                request = request.replace("{" + token.getKey() + "}", token.getValue());
            }
            if (delayMs > 0) {
                try {
                    Thread.sleep(delayMs);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return;
                }
            }
            if (cancel) {
                login.cancel();
                return;
            }
            Socket connection = connect(port, running);
            if (connection == null) {
                return;
            }
            String[] lines = request.trim().split(" ");
            String target = lines.length > 1 ? lines[1] : "/";
            String path = target.indexOf('?') < 0 ? target : target.substring(0, target.indexOf('?'));
            // The sign-in served what it accepted, so a request counts as the sign-in serves it,
            // not as it connects: one more connect can succeed in the instant between the
            // sign-in's last connection and the closing of its listener, and that connection is
            // reset unserved. A request with a line counts when its reply begins. An `empty`
            // request, which gets none, counts when the sign-in closes its connection.
            try (Socket socket = connection) {
                InputStream reply = socket.getInputStream();
                if (empty) {
                    readAll(reply);
                    served.add(path);
                } else {
                    socket.getOutputStream().write((request + "\r\n\r\n").getBytes(StandardCharsets.ISO_8859_1));
                    socket.getOutputStream().flush();
                    socket.shutdownOutput();
                    if (reply.read() >= 0) {
                        served.add(path);
                    }
                    readAll(reply);
                }
            } catch (IOException ignored) {
                // the sign-in closed the connection, or reset one it never accepted
            }
            if (cancel) {
                login.cancel();
                return;
            }
        }
    }

    private static Socket connect(int port, java.util.concurrent.atomic.AtomicBoolean running) {
        if (port < 0 || port > 0xFFFF) {
            // as the JDK's `new Socket(host, port)` does: this ends the browser thread
            throw new IllegalArgumentException("port out of range:" + port);
        }
        InetSocketAddress address = new InetSocketAddress("127.0.0.1", port);
        long deadline = System.nanoTime() + 5_000_000_000L;
        while (running.get() && System.nanoTime() < deadline) {
            Socket socket = new Socket();
            // Bounded: a refused connect takes this stack two seconds to report, which would keep
            // the browser in a scenario that has ended until the next one on the same port.
            try {
                socket.connect(address, 50);
                return socket;
            } catch (IOException e) {
                try {
                    socket.close();
                } catch (IOException ignored) {
                    // best effort
                }
                try {
                    Thread.sleep(10);
                } catch (InterruptedException interrupted) {
                    Thread.currentThread().interrupt();
                    return null;
                }
            }
        }
        return null;
    }

    private static HttpServer startServer(JsonObject script, List<String> log, String[] url) throws IOException {
        boolean refuse = script.has("refuse") && script.get("refuse").isJsonPrimitive()
                && script.get("refuse").getAsJsonPrimitive().isBoolean() && script.get("refuse").getAsBoolean();
        if (refuse) {
            try (ServerSocket probe = new ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))) {
                url[0] = "http://127.0.0.1:" + probe.getLocalPort();
            }
            return null;
        }
        List<Route> routes = routes(script);
        HttpServer server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        url[0] = "http://127.0.0.1:" + server.getAddress().getPort();
        REQUESTS.put(server, log);
        server.createContext("/", exchange -> handle(exchange, url[0], routes, log));
        server.setExecutor(Executors.newCachedThreadPool(r -> {
            Thread t = new Thread(r, "JagexAuthSeamServer");
            t.setDaemon(true);
            return t;
        }));
        server.start();
        return server;
    }

    private static List<String> stopServer(HttpServer server) {
        if (server == null) {
            return new ArrayList<>();
        }
        List<String> log = REQUESTS.remove(server);
        server.stop(0);
        List<String> out = new ArrayList<>();
        if (log != null) {
            synchronized (log) {
                for (String line : log) {
                    out.add(normalizePort(line, server.getAddress().getPort()));
                }
            }
        }
        return out;
    }

    private static String normalizePort(String text, int port) {
        return text.replace(":" + port, ":{port}").replace("127.0.0.1:{port}", "{BASE}");
    }

    private static JsonObject parseScript(String scriptJson) {
        if (scriptJson == null || scriptJson.isEmpty()) {
            return null;
        }
        try {
            JsonReader reader = new JsonReader(new StringReader(scriptJson));
            reader.setLenient(false);
            JsonElement element = new JsonParser().parse(reader);
            if (reader.peek() != JsonToken.END_DOCUMENT || !element.isJsonObject()) {
                return null;
            }
            return element.getAsJsonObject();
        } catch (Exception e) {
            return null;
        }
    }

    private static JsonArray parseRequests(String requestsJson) {
        if (requestsJson == null || requestsJson.isEmpty()) {
            return new JsonArray();
        }
        try {
            JsonElement parsed = new JsonParser().parse(requestsJson);
            if (parsed.isJsonArray()) {
                return parsed.getAsJsonArray();
            }
        } catch (RuntimeException ignored) {
            // an unreadable script plays nothing
        }
        return new JsonArray();
    }

    private static final class Route {
        final String path;
        final int status;
        final Map<String, String> headers;
        final byte[] body;
        final long delayMs;

        Route(String path, int status, Map<String, String> headers, byte[] body, long delayMs) {
            this.path = path;
            this.status = status;
            this.headers = headers;
            this.body = body;
            this.delayMs = delayMs;
        }
    }

    private static List<Route> routes(JsonObject script) {
        List<Route> routes = new ArrayList<>();
        if (!script.has("routes") || !script.get("routes").isJsonArray()) {
            return routes;
        }
        for (JsonElement element : script.getAsJsonArray("routes")) {
            JsonObject o = element.getAsJsonObject();
            String path = o.has("path") ? o.get("path").getAsString() : "/";
            int status = o.has("status") ? o.get("status").getAsInt() : 200;
            // The scripted server answers with a status line: a status it could not write is an
            // invalid script, refused before any request is made.
            if (status < 100 || status > 999) {
                throw new IllegalArgumentException("route status out of range: " + status);
            }
            long delayMs = o.has("delayMs") ? o.get("delayMs").getAsLong() : 0;
            Map<String, String> headers = new TreeMap<>();
            if (o.has("headers") && o.get("headers").isJsonObject()) {
                for (Map.Entry<String, JsonElement> h : o.getAsJsonObject("headers").entrySet()) {
                    headers.put(h.getKey(), h.getValue().getAsString());
                }
            }
            byte[] body;
            if (o.has("bodyBase64") && !o.get("bodyBase64").isJsonNull()) {
                body = Base64.getDecoder().decode(o.get("bodyBase64").getAsString());
            } else if (o.has("body") && !o.get("body").isJsonNull()) {
                body = o.get("body").getAsString().getBytes(StandardCharsets.UTF_8);
            } else {
                body = new byte[0];
            }
            routes.add(new Route(path, status, headers, body, delayMs));
        }
        return routes;
    }

    private static void handle(HttpExchange exchange, String base, List<Route> routes, List<String> log)
            throws IOException {
        byte[] requestBody = readAllBytes(exchange.getRequestBody());
        StringBuilder record = new StringBuilder("{\"method\":");
        record.append(SeamJson.escapeString(exchange.getRequestMethod()));
        record.append(",\"path\":").append(SeamJson.escapeString(exchange.getRequestURI().getRawPath()));
        record.append(",\"query\":").append(SeamJson.escapeString(exchange.getRequestURI().getRawQuery()));
        record.append(",\"headers\":{");
        TreeMap<String, List<String>> sorted = new TreeMap<>();
        for (Map.Entry<String, List<String>> h : exchange.getRequestHeaders().entrySet()) {
            sorted.put(h.getKey().toLowerCase(Locale.ROOT), h.getValue());
        }
        boolean first = true;
        for (Map.Entry<String, List<String>> h : sorted.entrySet()) {
            if (!first) {
                record.append(',');
            }
            first = false;
            record.append(SeamJson.escapeString(h.getKey())).append(':')
                    .append(SeamJson.escapeString(String.join(",", h.getValue())));
        }
        record.append("},\"body\":").append(SeamJson.escapeString(new String(requestBody, StandardCharsets.UTF_8)));
        record.append('}');
        synchronized (log) {
            log.add(record.toString());
        }
        Route matched = null;
        for (Route route : routes) {
            if (route.path.equals(exchange.getRequestURI().getRawPath())) {
                matched = route;
                break;
            }
        }
        if (matched == null) {
            byte[] notFound = "not found".getBytes(StandardCharsets.UTF_8);
            exchange.sendResponseHeaders(404, notFound.length);
            try (OutputStream out = exchange.getResponseBody()) {
                out.write(notFound);
            }
            return;
        }
        if (matched.delayMs > 0) {
            try {
                Thread.sleep(matched.delayMs);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }
        for (Map.Entry<String, String> h : matched.headers.entrySet()) {
            exchange.getResponseHeaders().add(h.getKey(), h.getValue().replace("{BASE}", base));
        }
        String bodyText = new String(matched.body, StandardCharsets.UTF_8).replace("{BASE}", base);
        byte[] payload = bodyText.getBytes(StandardCharsets.UTF_8);
        if (payload.length == 0 && (matched.status == 204 || matched.status == 304)) {
            exchange.sendResponseHeaders(matched.status, -1);
            exchange.close();
        } else {
            exchange.sendResponseHeaders(matched.status, payload.length);
            try (OutputStream out = exchange.getResponseBody()) {
                out.write(payload);
            }
        }
    }

    private static byte[] readAllBytes(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[8192];
        int n;
        while ((n = in.read(buffer)) >= 0) {
            out.write(buffer, 0, n);
        }
        return out.toByteArray();
    }

    private static void readAll(InputStream in) throws IOException {
        byte[] buffer = new byte[4096];
        while (in.read(buffer) >= 0) {
            // drain the reply
        }
    }

    private static String kind(JagexAuthException e) {
        if (e.isCloudflare()) {
            return "CLOUDFLARE";
        }
        return e.getHttpStatus() == 0 ? "UNREACHABLE" : "REJECTED";
    }

    private static String charactersJson(List<JagCharacter> characters) {
        StringBuilder sb = new StringBuilder("[");
        for (int i = 0; i < characters.size(); i++) {
            if (i > 0) {
                sb.append(',');
            }
            JagCharacter c = characters.get(i);
            sb.append('[').append(SeamJson.escapeString(c.getDisplayName())).append(',')
                    .append(SeamJson.escapeString(c.getAccountId())).append(']');
        }
        return sb.append(']').toString();
    }

    private static String decode(String text) {
        try {
            return URLDecoder.decode(text, StandardCharsets.UTF_8.name());
        } catch (Exception e) {
            return text;
        }
    }

    /** Replaces the sign-in's random nonce and state values with {@code <rand>}. */
    private static String normalizeTokens(String url) {
        String out = url;
        for (String key : new String[]{"nonce=", "state="}) {
            int at = out.indexOf(key);
            if (at < 0) {
                continue;
            }
            int start = at + key.length();
            int end = out.indexOf('&', start);
            if (end < 0) {
                end = out.length();
            }
            out = out.substring(0, start) + "<rand>" + out.substring(end);
        }
        return out;
    }

    private static String scenarioJson(String value, String kind, String detail, List<String> requests) {
        return "{\"value\":" + SeamJson.escapeString(value)
                + ",\"kind\":" + SeamJson.escapeString(kind)
                + ",\"detail\":" + SeamJson.escapeString(detail)
                + ",\"requests\":" + SeamJson.toJson(requests) + "}";
    }

    private static String loginJson(String authorizeUrl, String idToken, String kind, List<String> served,
                                    Throwable failure) {
        return "{\"authorizeUrl\":" + SeamJson.escapeString(authorizeUrl)
                + ",\"idToken\":" + SeamJson.escapeString(idToken)
                + ",\"errorKind\":" + SeamJson.escapeString(kind)
                + ",\"requestsServed\":" + SeamJson.toJson(served)
                + ",\"exceptionClass\":" + SeamJson.escapeString(failure == null ? null : failure.getClass().getName())
                + ",\"exceptionMessage\":" + SeamJson.escapeString(failure == null ? null : failure.getMessage()) + "}";
    }
}
