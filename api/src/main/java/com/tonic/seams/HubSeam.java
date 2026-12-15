package com.tonic.seams;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;
import com.tonic.Logger;
import com.tonic.services.hub.HubFetcher;
import com.tonic.services.hub.HubManifest;
import com.tonic.services.hub.HubPlugin;
import com.tonic.services.hub.HubRepo;
import com.tonic.services.hub.HubSignature;
import com.tonic.services.hub.HubState;
import com.tonic.services.hub.HubVersions;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.PrintStream;
import java.io.StringReader;
import java.lang.reflect.Field;
import java.time.Duration;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Base64;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

/**
 * Records the plugin hub's fetch, verify, state-file, version and repository logic for the Rust port.
 *
 * <p>Scenario documents are strict JSON, validated before any request is made. {@code manifestScenario} plants an
 * optional state file and manifest cache copies under a fresh temporary hub directory, optionally starts the
 * scripted loopback server, runs {@link HubFetcher#fetch} against substituted URLs ({@code {BASE}}, {@code {TMP}},
 * {@code {OFFICIAL}}) and reports the result, the state afterwards and the cache contents.
 * {@code downloadScenario} mirrors {@code HubService.fetch}'s gate, download and hash check.
 */
public final class HubSeam {
    private static final Gson PRETTY = new GsonBuilder().setPrettyPrinting().disableHtmlEscaping().create();

    private HubSeam() {
    }

    private static final class Invalid extends Exception {
        final String field;

        Invalid(String field) {
            this.field = field;
        }
    }

    private static final class Capture {
        final ByteArrayOutputStream out = new ByteArrayOutputStream();
        final ByteArrayOutputStream err = new ByteArrayOutputStream();
        final PrintStream prevOut = System.out;
        final PrintStream prevErr = System.err;
        Field loggerField;
        Object savedLogger;

        static Capture start() {
            Capture c = new Capture();
            // With a Logger instance bound, Logger.error writes to the Swing console and is lost;
            // nulling it for the call makes error() print to System.err, which we capture.
            try {
                c.loggerField = Logger.class.getDeclaredField("INSTANCE");
                c.loggerField.setAccessible(true);
                c.savedLogger = c.loggerField.get(null);
                c.loggerField.set(null, null);
            } catch (Exception ignored) {
                c.loggerField = null;
            }
            System.setOut(new PrintStream(c.out, true, StandardCharsets.UTF_8));
            System.setErr(new PrintStream(c.err, true, StandardCharsets.UTF_8));
            return c;
        }

        void restore() {
            System.setOut(prevOut);
            System.setErr(prevErr);
            if (loggerField != null) {
                try {
                    loggerField.set(null, savedLogger);
                } catch (Exception ignored) {
                }
            }
        }

        String outText() {
            return out.toString(StandardCharsets.UTF_8).replace("\r\n", "\n");
        }

        String errText() {
            return err.toString(StandardCharsets.UTF_8).replace("\r\n", "\n");
        }
    }

    // ───────────────────────────────── scenario parsing ─────────────────────────────────

    private static JsonObject parseScenario(String json) throws Invalid {
        if (json == null || !SeamJson.isStrictJson(json)) {
            throw new Invalid("scenario");
        }
        try {
            JsonReader reader = new JsonReader(new StringReader(json));
            reader.setLenient(false);
            JsonElement el = new JsonParser().parse(reader);
            if (reader.peek() != JsonToken.END_DOCUMENT || !el.isJsonObject()) {
                throw new Invalid("scenario");
            }
            return el.getAsJsonObject();
        } catch (Invalid e) {
            throw e;
        } catch (Exception e) {
            throw new Invalid("scenario");
        }
    }

    private static boolean optBool(JsonObject obj, String name) throws Invalid {
        if (!obj.has(name) || obj.get(name).isJsonNull()) {
            return false;
        }
        JsonElement el = obj.get(name);
        if (!el.isJsonPrimitive() || !el.getAsJsonPrimitive().isBoolean()) {
            throw new Invalid(name);
        }
        return el.getAsBoolean();
    }

    private static String optString(JsonObject obj, String name) throws Invalid {
        if (!obj.has(name) || obj.get(name).isJsonNull()) {
            return null;
        }
        JsonElement el = obj.get(name);
        if (!el.isJsonPrimitive() || !el.getAsJsonPrimitive().isString()) {
            throw new Invalid(name);
        }
        return el.getAsString();
    }

    private static long optLong(JsonObject obj, String name) throws Invalid {
        if (!obj.has(name) || obj.get(name).isJsonNull()) {
            return 0;
        }
        JsonElement el = obj.get(name);
        if (!el.isJsonPrimitive() || !el.getAsJsonPrimitive().isNumber()) {
            throw new Invalid(name);
        }
        try {
            return el.getAsLong();
        } catch (RuntimeException e) {
            throw new Invalid(name);
        }
    }

    private static byte[] optBytes(JsonObject obj, String name) throws Invalid {
        String text = optString(obj, name);
        if (text == null) {
            return null;
        }
        try {
            return Base64.getDecoder().decode(text);
        } catch (IllegalArgumentException e) {
            throw new Invalid(name);
        }
    }

    private static String optServerScript(JsonObject obj) throws Invalid {
        if (!obj.has("server") || obj.get("server").isJsonNull()) {
            return null;
        }
        JsonElement el = obj.get("server");
        if (!el.isJsonObject()) {
            throw new Invalid("server");
        }
        String script = el.toString();
        if (!SeamHttpServer.isValidScript(script)) {
            throw new Invalid("server");
        }
        JsonObject root = el.getAsJsonObject();
        if (root.has("routes") && root.get("routes").isJsonArray()) {
            for (JsonElement route : root.getAsJsonArray("routes")) {
                JsonObject r = route.getAsJsonObject();
                int status = r.has("status") && !r.get("status").isJsonNull() ? r.get("status").getAsInt() : 200;
                if (status < 100 || status > 999) {
                    throw new Invalid("server");
                }
            }
        }
        return script;
    }

    private static String substituteUrl(String template, String base, Path tmp) throws Invalid {
        if (template.contains("{BASE}") && base == null) {
            throw new Invalid("url");
        }
        String tmpUri = tmp.toUri().toString();
        if (tmpUri.endsWith("/")) {
            tmpUri = tmpUri.substring(0, tmpUri.length() - 1);
        }
        String url = template.replace("{BASE}", base == null ? "" : base);
        url = url.replace("{TMP}", tmpUri);
        return url.replace("{OFFICIAL}", HubRepo.OFFICIAL_URL);
    }

    private static String norm(String s, String tmpPath, String tmpUri, String base) {
        if (s == null) {
            return null;
        }
        String r = s;
        if (base != null && !base.isEmpty()) {
            r = r.replace(base, "{BASE}");
        }
        if (tmpUri != null) {
            r = r.replace(tmpUri, "{TMP}");
        }
        if (tmpPath != null) {
            r = r.replace(tmpPath, "{TMP}");
            r = r.replace(tmpPath.replace('\\', '/'), "{TMP}");
        }
        return r;
    }

    private static byte[] normBytes(byte[] data, String tmpPath, String tmpUri, String base) {
        byte[] outBytes = data;
        if (base != null && !base.isEmpty()) {
            outBytes = replaceBytes(outBytes, base.getBytes(StandardCharsets.UTF_8),
                    "{BASE}".getBytes(StandardCharsets.US_ASCII));
        }
        if (tmpUri != null) {
            outBytes = replaceBytes(outBytes, tmpUri.getBytes(StandardCharsets.UTF_8),
                    "{TMP}".getBytes(StandardCharsets.US_ASCII));
        }
        if (tmpPath != null) {
            outBytes = replaceBytes(outBytes, tmpPath.getBytes(StandardCharsets.UTF_8),
                    "{TMP}".getBytes(StandardCharsets.US_ASCII));
            outBytes = replaceBytes(outBytes, tmpPath.replace('\\', '/').getBytes(StandardCharsets.UTF_8),
                    "{TMP}".getBytes(StandardCharsets.US_ASCII));
        }
        return outBytes;
    }

    private static String normMessage(Throwable t, Path tmp, String base) {
        if (t.getMessage() == null) {
            return null;
        }
        String tmpUri = tmp.toUri().toString();
        if (tmpUri.endsWith("/")) {
            tmpUri = tmpUri.substring(0, tmpUri.length() - 1);
        }
        return norm(t.getMessage(), tmp.toString(), tmpUri, base);
    }

    private static String invalidJson(String field) {
        return "{\"invalidInput\":" + SeamJson.escapeString(field) + "}";
    }

    private static String finish(Map<String, Object> out, Capture cap) {
        String tmpPath = (String) out.remove("_tmp");
        String tmpUri = (String) out.remove("_tmpuri");
        String base = (String) out.remove("_base");
        out.put("stdout", norm(cap.outText(), tmpPath, tmpUri, base));
        out.put("stderr", norm(cap.errText(), tmpPath, tmpUri, base));
        return SeamJson.toJson(out);
    }

    private static void deleteTree(Path dir) {
        if (dir == null || !Files.exists(dir)) {
            return;
        }
        try (var walk = Files.walk(dir)) {
            walk.sorted(java.util.Comparator.reverseOrder()).forEach(p -> {
                try {
                    Files.deleteIfExists(p);
                } catch (IOException ignored) {
                }
            });
        } catch (IOException ignored) {
        }
    }

    private static String sha256Hex(byte[] data) throws java.security.NoSuchAlgorithmException {
        byte[] d = MessageDigest.getInstance("SHA-256").digest(data);
        StringBuilder sb = new StringBuilder();
        for (byte b : d) {
            sb.append(String.format("%02x", b));
        }
        return sb.toString();
    }

    // Binary-safe placeholder substitution in planted state bytes ({BASE}, {TMPURI}, {OFFICIAL}).
    private static byte[] substituteBytes(byte[] data, String base, String tmpUri) {
        byte[] outBytes = data;
        outBytes = replaceBytes(outBytes, "{TMPURI}".getBytes(StandardCharsets.US_ASCII),
                tmpUri.getBytes(StandardCharsets.UTF_8));
        outBytes = replaceBytes(outBytes, "{OFFICIAL}".getBytes(StandardCharsets.US_ASCII),
                HubRepo.OFFICIAL_URL.getBytes(StandardCharsets.UTF_8));
        if (base != null) {
            outBytes = replaceBytes(outBytes, "{BASE}".getBytes(StandardCharsets.US_ASCII),
                    base.getBytes(StandardCharsets.UTF_8));
        }
        return outBytes;
    }

    private static byte[] replaceBytes(byte[] data, byte[] pattern, byte[] replacement) {
        java.io.ByteArrayOutputStream copy = new java.io.ByteArrayOutputStream();
        int i = 0;
        while (i < data.length) {
            boolean matches = i + pattern.length <= data.length;
            if (matches) {
                for (int j = 0; j < pattern.length; j++) {
                    if (data[i + j] != pattern[j]) {
                        matches = false;
                        break;
                    }
                }
            }
            if (matches) {
                copy.write(replacement, 0, replacement.length);
                i += pattern.length;
            } else {
                copy.write(data[i]);
                i++;
            }
        }
        return copy.toByteArray();
    }

    // ───────────────────────────────── manifestScenario ─────────────────────────────────


    // The JDK HttpServer answers 400 to a "//" request path without invoking the handler;
    // refuse such http(s) URLs up front so both harnesses agree.
    private static void rejectDoubleSlashPath(String url) throws Invalid {
        int schemeEnd = url.indexOf("://");
        if (schemeEnd < 0) {
            return;
        }
        int pathStart = url.indexOf('/', schemeEnd + 3);
        if (pathStart >= 0 && url.startsWith("//", pathStart)) {
            throw new Invalid("url");
        }
    }
    public static String manifestScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        Capture cap = Capture.start();
        String invalid = null;
        try {
            runManifest(scenarioJson, out);
        } catch (Invalid e) {
            invalid = e.field;
        } catch (Throwable t) {
            out.put("threw", t);
        } finally {
            cap.restore();
        }
        if (invalid != null) {
            return invalidJson(invalid);
        }
        return finish(out, cap);
    }

    private static void runManifest(String scenarioJson, Map<String, Object> out) throws Exception {
        JsonObject obj = parseScenario(scenarioJson);
        boolean official = optBool(obj, "official");
        String urlTemplate = optString(obj, "url");
        if (urlTemplate == null) {
            throw new Invalid("url");
        }
        String serverScript = optServerScript(obj);
        byte[] bodyBytes = optBytes(obj, "bodyBase64");
        boolean bodyIsDir = optBool(obj, "bodyIsDir");
        byte[] sigBytes = optBytes(obj, "sigBase64");
        byte[] stateBytes = optBytes(obj, "stateBase64");
        byte[] cacheJsonBytes = optBytes(obj, "cacheJsonBase64");
        byte[] cacheSigBytes = optBytes(obj, "cacheSigBase64");
        long timeoutSeconds = optLong(obj, "timeoutSeconds") == 0 && !obj.has("timeoutSeconds")
                ? 60 : optLong(obj, "timeoutSeconds");

        Path tmp = Files.createTempDirectory("vitalite-hub-");
        out.put("_tmp", tmp.toString());
        String tmpUri = tmp.toUri().toString();
        out.put("_tmpuri", tmpUri.endsWith("/") ? tmpUri.substring(0, tmpUri.length() - 1) : tmpUri);
        String base = null;
        try {
            Path hub = tmp.resolve("hub");
            Path cache = hub.resolve("cache");
            Files.createDirectories(cache);
            if (serverScript != null) {
                base = SeamHttpServer.startServer(serverScript);
            }
            out.put("_base", base == null ? "" : base);
            if (stateBytes != null) {
                Files.write(hub.resolve("state.json"),
                        substituteBytes(stateBytes, base, (String) out.get("_tmpuri")));
            }
            HubState state = HubState.readIn(hub);
            if (bodyIsDir) {
                Path remote = tmp.resolve("remote");
                Files.createDirectories(remote.resolve("plugins.json"));
                if (bodyBytes != null) {
                    Files.write(remote.resolve("plugins.json").resolve("inner.txt"), bodyBytes);
                }
                if (sigBytes != null) {
                    Files.write(remote.resolve("plugins.json.sig"), sigBytes);
                }
            } else if (bodyBytes != null || sigBytes != null) {
                Path remote = tmp.resolve("remote");
                Files.createDirectories(remote);
                if (bodyBytes != null) {
                    Files.write(remote.resolve("plugins.json"), bodyBytes);
                }
                if (sigBytes != null) {
                    Files.write(remote.resolve("plugins.json.sig"), sigBytes);
                }
            }
            String url = substituteUrl(urlTemplate, base, tmp);
            rejectDoubleSlashPath(url);
            String cacheName = sha256Hex(url.getBytes(StandardCharsets.UTF_8)).substring(0, 16);
            if (cacheJsonBytes != null) {
                Files.write(cache.resolve(cacheName + ".json"), cacheJsonBytes);
            }
            if (cacheSigBytes != null) {
                Files.write(cache.resolve(cacheName + ".sig"), cacheSigBytes);
            }
            HubRepo repo = new HubRepo(url, official);
            Object beforeSeq = state.sequences.get(url);
            HubFetcher.Result result = null;
            Throwable threw = null;
            try {
                result = HubFetcher.fetch(repo, cache, state, Duration.ofSeconds(timeoutSeconds));
            } catch (Throwable t) {
                threw = t;
            }
            Object afterSeq = state.sequences.get(url);
            long newSeq = java.util.Objects.equals(beforeSeq, afterSeq) ? -1L
                    : (afterSeq == null ? -1L : ((Number) afterSeq).longValue());
            out.put("manifest", result == null ? null : manifestMap(result.manifest));
            out.put("error", result == null ? null : norm(result.error, tmp.toString(), (String) out.get("_tmpuri"), base));
            out.put("cached", result != null && result.cached);
            out.put("newHighestSequence", newSeq);
            out.put("stateAfter", norm(PRETTY.toJson(state), tmp.toString(), (String) out.get("_tmpuri"), base));
            Path stateFile = hub.resolve("state.json");
            out.put("stateFileBase64", Files.isRegularFile(stateFile)
                    ? Base64.getEncoder().encodeToString(normBytes(Files.readAllBytes(stateFile), tmp.toString(), (String) out.get("_tmpuri"), base)) : null);
            Map<String, String> cacheFiles = new TreeMap<>();
            try (var stream = Files.list(cache)) {
                for (Path p : stream.sorted(java.util.Comparator.comparing(p -> p.getFileName().toString())).toArray(Path[]::new)) {
                    if (Files.isRegularFile(p)) {
                        String fileName = p.getFileName().toString();
                        String shown = fileName.startsWith(cacheName)
                                ? "{URLHASH}" + fileName.substring(cacheName.length()) : fileName;
                        cacheFiles.put(shown, sha256Hex(Files.readAllBytes(p)));
                    }
                }
            }
            out.put("cacheFiles", cacheFiles);
            List<String> requests = new ArrayList<>();
            if (base != null) {
                for (String r : SeamHttpServer.recordedRequests(base)) {
                    requests.add(r);
                }
            }
            out.put("requests", requests);
            if (threw != null) {
                Map<String, Object> err = new LinkedHashMap<>();
                err.put("class", threw.getClass().getName());
                err.put("message", normMessage(threw, tmp, base));
                out.put("threw", err);
            } else {
                out.put("threw", null);
            }
        } finally {
            if (base != null) {
                SeamHttpServer.stopServer(base);
            }
            deleteTree(tmp);
        }
    }

    private static Map<String, Object> manifestMap(HubManifest manifest) {
        if (manifest == null) {
            return null;
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("name", manifest.name);
        out.put("sequence", manifest.sequence);
        List<Object> plugins = new ArrayList<>();
        if (manifest.plugins != null) {
            for (HubPlugin p : manifest.plugins) {
                plugins.add(pluginMap(p));
            }
        }
        out.put("plugins", manifest.plugins == null ? null : plugins);
        return out;
    }

    private static Map<String, Object> pluginMap(HubPlugin p) {
        if (p == null) {
            return null;
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("id", p.id);
        out.put("name", p.name);
        out.put("author", p.author);
        out.put("description", p.description);
        out.put("tags", p.tags == null ? null : new ArrayList<>(p.tags));
        out.put("version", p.version);
        out.put("minVita", p.minVita);
        out.put("requires", p.requires == null ? null : new ArrayList<>(p.requires));
        out.put("url", p.url);
        out.put("sha256", p.sha256);
        out.put("size", p.size);
        out.put("source", p.source);
        out.put("readme", p.readme);
        out.put("icon", p.icon);
        out.put("iconSha256", p.iconSha256);
        return out;
    }

    // ───────────────────────────────── stateScenario ─────────────────────────────────

    public static String stateScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        Capture cap = Capture.start();
        String invalid = null;
        try {
            runState(scenarioJson, out);
        } catch (Invalid e) {
            invalid = e.field;
        } catch (Throwable t) {
            out.put("threw", t);
        } finally {
            cap.restore();
        }
        if (invalid != null) {
            return invalidJson(invalid);
        }
        return finish(out, cap);
    }

    private static void runState(String scenarioJson, Map<String, Object> out) throws Exception {
        JsonObject obj = parseScenario(scenarioJson);
        byte[] stateBytes = optBytes(obj, "stateBase64");
        boolean stateIsDir = optBool(obj, "stateIsDir");

        Path tmp = Files.createTempDirectory("vitalite-hub-state-");
        out.put("_tmp", tmp.toString());
        String tmpUri = tmp.toUri().toString();
        out.put("_tmpuri", tmpUri.endsWith("/") ? tmpUri.substring(0, tmpUri.length() - 1) : tmpUri);
        try {
            Path hub = tmp.resolve("hub");
            if (stateIsDir) {
                Files.createDirectories(hub.resolve("state.json"));
            } else if (stateBytes != null) {
                Files.createDirectories(hub);
                Files.write(hub.resolve("state.json"), stateBytes);
            }
            HubState state = HubState.readIn(hub);
            state.save();
            out.put("state", PRETTY.toJson(state));
            Path stateFile = hub.resolve("state.json");
            out.put("fileBase64", Files.isRegularFile(stateFile)
                    ? Base64.getEncoder().encodeToString(Files.readAllBytes(stateFile)) : null);
            out.put("tmpExists", Files.exists(hub.resolve("state.json.tmp")));
            out.put("threw", null);
        } finally {
            deleteTree(tmp);
        }
    }

    // ───────────────────────────────── downloadScenario ─────────────────────────────────

    public static String downloadScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        Capture cap = Capture.start();
        String invalid = null;
        try {
            runDownload(scenarioJson, out);
        } catch (Invalid e) {
            invalid = e.field;
        } catch (Throwable t) {
            out.put("threw", t);
        } finally {
            cap.restore();
        }
        if (invalid != null) {
            return invalidJson(invalid);
        }
        return finish(out, cap);
    }

    private static void runDownload(String scenarioJson, Map<String, Object> out) throws Exception {
        JsonObject obj = parseScenario(scenarioJson);
        String urlTemplate = optString(obj, "url");
        if (urlTemplate == null) {
            throw new Invalid("url");
        }
        String serverScript = optServerScript(obj);
        byte[] bodyBytes = optBytes(obj, "bodyBase64");
        boolean bodyIsDir = optBool(obj, "bodyIsDir");
        String id = optString(obj, "id");
        if (id == null || id.isEmpty() || id.contains("/") || id.contains("\\") || id.contains("..")
                || id.contains(":") || id.contains("*")) {
            throw new Invalid("id");
        }
        String display = optString(obj, "display");
        if (display == null) {
            throw new Invalid("display");
        }
        String expectedSha = optString(obj, "expectedSha256");
        long size = optLong(obj, "size");
        String minVita = optString(obj, "minVita");
        String running = optString(obj, "running");
        long timeoutSeconds = optLong(obj, "timeoutSeconds") == 0 && !obj.has("timeoutSeconds")
                ? 60 : optLong(obj, "timeoutSeconds");

        Path tmp = Files.createTempDirectory("vitalite-hub-dl-");
        out.put("_tmp", tmp.toString());
        String tmpUri = tmp.toUri().toString();
        out.put("_tmpuri", tmpUri.endsWith("/") ? tmpUri.substring(0, tmpUri.length() - 1) : tmpUri);
        String base = null;
        try {
            if (serverScript != null) {
                base = SeamHttpServer.startServer(serverScript);
            }
            out.put("_base", base == null ? "" : base);
            if (bodyIsDir) {
                Path remoteBin = tmp.resolve("remote.bin");
                Files.createDirectories(remoteBin);
                if (bodyBytes != null) {
                    Files.write(remoteBin.resolve("inner.txt"), bodyBytes);
                }
            } else if (bodyBytes != null) {
                Files.write(tmp.resolve("remote.bin"), bodyBytes);
            }
            String url = substituteUrl(urlTemplate, base, tmp);
            rejectDoubleSlashPath(url);
            Path part = tmp.resolve("download").resolve(id + ".part");
            boolean ok = false;
            Throwable error = null;
            try {
                if (!HubVersions.runsOn(minVita, running)) {
                    throw new IllegalStateException(display + " needs VitaLite " + minVita + " or newer");
                }
                HubFetcher.download(url, part, Duration.ofSeconds(timeoutSeconds));
                long actual = Files.size(part);
                String sha = HubFetcher.sha256(part);
                if ((size > 0 && size != actual) || !sha.equalsIgnoreCase(expectedSha)) {
                    Files.deleteIfExists(part);
                    throw new IllegalStateException(display + " did not match its published hash; nothing was installed");
                }
                ok = true;
            } catch (Throwable t) {
                error = t;
            }
            out.put("ok", ok);
            if (error == null) {
                out.put("error", null);
            } else {
                Map<String, Object> err = new LinkedHashMap<>();
                err.put("class", error.getClass().getName());
                err.put("message", normMessage(error, tmp, base));
                out.put("error", err);
            }
            boolean exists = Files.isRegularFile(part);
            out.put("partExists", exists);
            out.put("partSha256", exists ? HubFetcher.sha256(part) : null);
            out.put("partSize", exists ? Files.size(part) : -1L);
            List<String> requests = new ArrayList<>();
            if (base != null) {
                for (String r : SeamHttpServer.recordedRequests(base)) {
                    requests.add(r);
                }
            }
            out.put("requests", requests);
        } finally {
            if (base != null) {
                SeamHttpServer.stopServer(base);
            }
            deleteTree(tmp);
        }
    }

    // ───────────────────────────────── simple exports ─────────────────────────────────

    public static String verifyScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        try {
            JsonObject obj = parseScenario(scenarioJson);
            byte[] data = optBytes(obj, "dataBase64");
            String sig = optString(obj, "sig");
            String pub = optString(obj, "pub");
            boolean official = optBool(obj, "official");
            try {
                boolean result = verifyProduction(data, sig, official ? HubSignature.OFFICIAL_PUBLIC_KEY : pub);
                out.put("result", result);
                out.put("error", null);
            } catch (Throwable t) {
                out.put("result", null);
                out.put("error", t);
            }
        } catch (Invalid e) {
            return invalidJson(e.field);
        }
        return SeamJson.toJson(out);
    }

    // The bridge scanner traces HubSignature.verify to KeyFactory.getInstance and keeps it in Java, so the
    // production entry is reached reflectively (as ProfilesSeam constructs its store); causes are unwrapped.
    private static boolean verifyProduction(byte[] data, String signature, String publicKey) throws Exception {
        try {
            return (Boolean) HubSignature.class
                    .getMethod("verify", byte[].class, String.class, String.class)
                    .invoke(null, data, signature, publicKey);
        } catch (java.lang.reflect.InvocationTargetException e) {
            Throwable cause = e.getCause();
            if (cause instanceof Exception) {
                throw (Exception) cause;
            }
            if (cause instanceof Error) {
                throw (Error) cause;
            }
            throw e;
        }
    }

    public static String versionsScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        String a;
        String b;
        String min;
        String running;
        try {
            JsonObject obj = parseScenario(scenarioJson);
            a = optString(obj, "a");
            b = optString(obj, "b");
            min = optString(obj, "min");
            running = optString(obj, "running");
        } catch (Invalid e) {
            return invalidJson(e.field);
        }
        try {
            out.put("compare", HubVersions.compare(a, b));
            out.put("compareError", null);
        } catch (Throwable t) {
            out.put("compare", null);
            out.put("compareError", t);
        }
        try {
            out.put("runs", HubVersions.runsOn(min, running));
            out.put("runsError", null);
        } catch (Throwable t) {
            out.put("runs", null);
            out.put("runsError", t);
        }
        return SeamJson.toJson(out);
    }

    public static String repoScenario(String scenarioJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        String input;
        String url;
        try {
            JsonObject obj = parseScenario(scenarioJson);
            input = optString(obj, "input");
            url = optString(obj, "url");
        } catch (Invalid e) {
            return invalidJson(e.field);
        }
        try {
            out.put("resolve", HubRepo.resolve(input));
            out.put("resolveError", null);
        } catch (Throwable t) {
            out.put("resolve", null);
            out.put("resolveError", t);
        }
        out.put("label", new HubRepo(url, false).label());
        return SeamJson.toJson(out);
    }
}
