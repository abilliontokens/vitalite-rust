package com.tonic.services.hub;

import com.google.gson.Gson;
import com.tonic.Logger;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeHub;
import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.net.Proxy;
import java.net.ProxySelector;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.time.Duration;
import java.lang.reflect.Constructor;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Pattern;

/**
 * Downloads repositories' manifests and plugin jars. The official manifest must carry a valid signature and a sequence no
 * older than the newest seen before; every manifest that passes is cached, so the Hub still lists plugins offline.
 */
public final class HubFetcher {
    private static final Path CACHE = HubState.DIR.resolve("cache");
    private static final Gson GSON = new Gson();
    private static final Pattern FILE_NAME_SAFE = Pattern.compile("[A-Za-z0-9._-]+");
    private static final HttpClient HTTP = HttpClient.newBuilder()
            .connectTimeout(Duration.ofSeconds(15))
            .followRedirects(HttpClient.Redirect.NORMAL)
            .build();

    /** A repository's manifest as fetched, or why it could not be. */
    public static final class Result {
        public final HubRepo repo;
        public final HubManifest manifest;
        public final String error;
        public final boolean cached;

        Result(HubRepo repo, HubManifest manifest, String error, boolean cached) {
            this.repo = repo;
            this.manifest = manifest;
            this.error = error;
            this.cached = cached;
        }
    }

    private HubFetcher() {
    }

    /**
     * @param repo a repository
     * @return its manifest, freshly fetched or, when that fails, the last good copy with the reason it was not refreshed
     */
    public static Result fetch(HubRepo repo) {
        return fetch(repo, CACHE, null);
    }

    /**
     * @param repo      a repository
     * @param cacheDir  the directory manifest copies are cached in
     * @param state     the state whose sequences guard the official repository, or null for the shared state
     * @return its manifest, freshly fetched or, when that fails, the last good copy with the reason it was not refreshed
     */
    public static Result fetch(HubRepo repo, Path cacheDir, HubState state) {
        return fetch(repo, cacheDir, state, Duration.ofSeconds(60));
    }

    /**
     * @param repo      a repository
     * @param cacheDir  the directory manifest copies are cached in
     * @param state     the state whose sequences guard the official repository, or null for the shared state
     * @param timeout   the per-request timeout (response headers)
     * @return its manifest, freshly fetched or, when that fails, the last good copy with the reason it was not refreshed
     */
    public static Result fetch(HubRepo repo, Path cacheDir, HubState state, Duration timeout) {
        if (NativeBridge.use("hub")) {
            Result nativeResult = fetchNative(repo, cacheDir, state, timeout);
            if (nativeResult != null) {
                return nativeResult;
            }
        }
        String failure;
        try {
            byte[] bytes = download(repo.url, timeout);
            String signature = repo.official ? new String(download(repo.url + ".sig", timeout), StandardCharsets.US_ASCII) : null;
            HubManifest manifest = check(repo, bytes, signature, true, state);
            cache(repo, bytes, signature, cacheDir);
            return new Result(repo, manifest, null, false);
        } catch (IOException | InterruptedException e) {
            failure = describe(e);
            if (e instanceof InterruptedException) {
                Thread.currentThread().interrupt();
            }
        } catch (IllegalStateException e) {
            failure = e.getMessage();
        }
        try {
            Path file = cacheFile(repo, ".json", cacheDir);
            if (Files.isRegularFile(file)) {
                Path signatureFile = cacheFile(repo, ".sig", cacheDir);
                String signature = Files.isRegularFile(signatureFile) ? Files.readString(signatureFile, StandardCharsets.US_ASCII) : null;
                HubManifest manifest = check(repo, Files.readAllBytes(file), signature, false, state);
                return new Result(repo, manifest, failure + " (showing the last good copy)", true);
            }
        } catch (IOException | IllegalStateException ignored) {
        }
        return new Result(repo, null, failure, false);
    }

    private static String describe(Exception e) {
        String message = e.getMessage();
        if (message != null && message.startsWith("HTTP 404")) {
            return "no plugins.json there (HTTP 404)";
        }
        if (message != null && message.startsWith("HTTP ")) {
            return "the server answered " + message;
        }
        return "couldn't connect" + (message == null || message.isEmpty() ? "" : " (" + message + ")");
    }

    private static HubManifest check(HubRepo repo, byte[] bytes, String signature, boolean fresh, HubState state) {
        if (repo.official && !HubSignature.official(bytes, signature)) {
            throw new IllegalStateException("the official manifest's signature is not valid; it was not used");
        }
        HubManifest manifest;
        try {
            manifest = GSON.fromJson(new String(bytes, StandardCharsets.UTF_8), HubManifest.class);
        } catch (RuntimeException e) {
            throw new IllegalStateException("plugins.json is not valid: " + e.getMessage());
        }
        if (manifest == null || manifest.plugins == null) {
            throw new IllegalStateException("plugins.json lists no plugins");
        }
        manifest.plugins.removeIf(plugin -> plugin == null || plugin.id == null || plugin.url == null || plugin.sha256 == null || plugin.version == null || !FILE_NAME_SAFE.matcher(plugin.id).matches() || !FILE_NAME_SAFE.matcher(plugin.version).matches());
        if (repo.official) {
            HubState actualState = state != null ? state : HubState.get();
            synchronized (actualState) {
                long newest = actualState.sequences.getOrDefault(repo.url, 0L);
                if (manifest.sequence < newest) {
                    throw new IllegalStateException("the official manifest is older than one already seen; it was not used");
                }
                if (fresh && manifest.sequence > newest) {
                    actualState.sequences.put(repo.url, manifest.sequence);
                    actualState.save();
                }
            }
        }
        return manifest;
    }

    /**
     * @param url  an https or file address
     * @param file where to write what it holds
     * @throws IOException          if it cannot be downloaded or written
     * @throws InterruptedException if the download is interrupted
     */
    public static void download(String url, Path file) throws IOException, InterruptedException {
        download(url, file, Duration.ofSeconds(60));
    }

    /**
     * @param url     an https or file address
     * @param file    where to write what it holds
     * @param timeout the per-request timeout (response headers)
     * @throws IOException          if it cannot be downloaded or written
     * @throws InterruptedException if the download is interrupted
     */
    public static void download(String url, Path file, Duration timeout) throws IOException, InterruptedException {
        if (NativeBridge.use("hub") && direct(url)) {
            Object[] result = NativeHub.downloadToFile(HubState.chars(url), file.toString(),
                    timeoutSeconds(url, timeout));
            if ("ok".equals(result[0])) {
                return;
            }
            throwReconstructed((String) result[1], (String) result[2]);
        }
        Files.createDirectories(file.toAbsolutePath().getParent());
        if (url.startsWith("file:")) {
            Files.copy(Paths.get(URI.create(url)), file, StandardCopyOption.REPLACE_EXISTING);
            return;
        }
        HttpResponse<InputStream> response = HTTP.send(request(url, timeout), HttpResponse.BodyHandlers.ofInputStream());
        if (response.statusCode() != 200) {
            response.body().close();
            throw new IOException("HTTP " + response.statusCode());
        }
        try (InputStream in = response.body()) {
            Files.copy(in, file, StandardCopyOption.REPLACE_EXISTING);
        }
    }

    private static byte[] download(String url, Duration timeout) throws IOException, InterruptedException {
        if (url.startsWith("file:")) {
            return Files.readAllBytes(Paths.get(URI.create(url)));
        }
        HttpResponse<byte[]> response = HTTP.send(request(url, timeout), HttpResponse.BodyHandlers.ofByteArray());
        if (response.statusCode() != 200) {
            throw new IOException("HTTP " + response.statusCode());
        }
        return response.body();
    }

    private static HttpRequest request(String url, Duration timeout) {
        return HttpRequest.newBuilder(URI.create(url))
                .timeout(timeout)
                .header("User-Agent", "VitaLite-Hub")
                .header("Cache-Control", "no-cache")
                .build();
    }

    private static void cache(HubRepo repo, byte[] bytes, String signature) {
        cache(repo, bytes, signature, CACHE);
    }

    private static void cache(HubRepo repo, byte[] bytes, String signature, Path cacheDir) {
        try {
            Files.createDirectories(cacheDir);
            Files.write(cacheFile(repo, ".json", cacheDir), bytes);
            if (signature != null) {
                Files.writeString(cacheFile(repo, ".sig", cacheDir), signature, StandardCharsets.US_ASCII);
            }
        } catch (IOException ignored) {
        }
    }

    private static Path cacheFile(HubRepo repo, String extension) {
        return cacheFile(repo, extension, CACHE);
    }

    private static Path cacheFile(HubRepo repo, String extension, Path cacheDir) {
        return cacheDir.resolve(sha256(repo.url.getBytes(StandardCharsets.UTF_8)).substring(0, 16) + extension);
    }

    /**
     * @param file a file
     * @return its SHA-256, lowercase hex
     * @throws IOException if it cannot be read
     */
    public static String sha256(Path file) throws IOException {
        if (NativeBridge.use("hub")) {
            Object[] result = NativeHub.sha256File(file == null ? null : file.toString());
            if (result[0] != null) {
                return (String) result[0];
            }
            throwIo((String) result[1], (String) result[2]);
        }
        MessageDigest digest = digest();
        try (InputStream in = Files.newInputStream(file)) {
            byte[] buffer = new byte[65536];
            for (int read = in.read(buffer); read > 0; read = in.read(buffer)) {
                digest.update(buffer, 0, read);
            }
        }
        return hex(digest.digest());
    }

    /**
     * Whether this call may go native: the JVM's default proxy selection for the address is not
     * an HTTP proxy. The port connects directly; a SOCKS selection is one the JDK HttpClient
     * itself ignores, so it goes native too. The selector runs once per user request and is
     * copied onto redirected requests, so this once-per-call decision matches the original on
     * every hop. A selection that throws (an out-of-range proxy port) goes Java, which
     * reproduces the throw.
     */
    private static boolean direct(String url) {
        if (url.startsWith("file:")) {
            return true;
        }
        try {
            List<Proxy> selection = ProxySelector.getDefault().select(URI.create(url));
            return !selection.isEmpty() && selection.get(0).type() != Proxy.Type.HTTP;
        } catch (IllegalArgumentException e) {
            return false;
        }
    }

    private static long timeoutSeconds(String url, Duration timeout) {
        if (timeout != null) {
            return timeout.getSeconds();
        }
        if (url != null && url.startsWith("file:")) {
            return 60;
        }
        throw new NullPointerException();
    }

    /**
     * The native fetch, or null when the proxy selection is an HTTP proxy and this call stays
     * on the Java path. The binding has already saved the state file when a sequence advanced,
     * as {@code check} does; only the mirror's sequence entry is synced here.
     */
    private static Result fetchNative(HubRepo repo, Path cacheDir, HubState state, Duration timeout) {
        if (repo == null || repo.url == null || cacheDir == null || timeout == null) {
            throw new NullPointerException();
        }
        if (!direct(repo.url)) {
            return null;
        }
        HubState actual = state != null ? state : HubState.get();
        Object[] snapshot;
        synchronized (actual) {
            snapshot = HubState.snapshot(actual);
        }
        Object[] result = NativeHub.fetchManifest(HubState.chars(repo.url), repo.official, cacheDir.toString(),
                actual.directory().toString(), timeout.getSeconds(), snapshot);
        for (char[] line : (char[][]) result[5]) {
            Logger.error(new String(line));
        }
        if (result[6] != null) {
            throw uncheckedThrowable((String) result[6], (String) result[7]);
        }
        boolean[] flags = (boolean[]) result[3];
        if (flags[1]) {
            synchronized (actual) {
                actual.sequences.put(repo.url, ((long[]) result[4])[0]);
            }
        }
        return new Result(repo, manifestFrom((Object[]) result[1]), HubState.string((char[]) result[2]), flags[0]);
    }

    private static HubManifest manifestFrom(Object[] snap) {
        if (snap == null) {
            return null;
        }
        HubManifest manifest = new HubManifest();
        manifest.name = HubState.string((char[]) snap[0]);
        manifest.sequence = ((long[]) snap[1])[0];
        if (((boolean[]) snap[2])[0]) {
            manifest.plugins = null;
            return manifest;
        }
        manifest.plugins = new ArrayList<>();
        int count = ((int[]) snap[3])[0];
        for (int index = 0; index < count; index++) {
            int base = 4 + index * 15;
            HubPlugin plugin = new HubPlugin();
            plugin.id = HubState.string((char[]) snap[base]);
            plugin.name = HubState.string((char[]) snap[base + 1]);
            plugin.author = HubState.string((char[]) snap[base + 2]);
            plugin.description = HubState.string((char[]) snap[base + 3]);
            char[][] tags = (char[][]) snap[base + 4];
            plugin.tags = tags == null ? null : stringList(tags);
            plugin.version = HubState.string((char[]) snap[base + 5]);
            plugin.minVita = HubState.string((char[]) snap[base + 6]);
            char[][] requires = (char[][]) snap[base + 7];
            plugin.requires = requires == null ? null : stringList(requires);
            plugin.url = HubState.string((char[]) snap[base + 8]);
            plugin.sha256 = HubState.string((char[]) snap[base + 9]);
            plugin.size = ((long[]) snap[base + 10])[0];
            plugin.source = HubState.string((char[]) snap[base + 11]);
            plugin.readme = HubState.string((char[]) snap[base + 12]);
            plugin.icon = HubState.string((char[]) snap[base + 13]);
            plugin.iconSha256 = HubState.string((char[]) snap[base + 14]);
            manifest.plugins.add(plugin);
        }
        return manifest;
    }

    private static List<String> stringList(char[][] rows) {
        List<String> out = new ArrayList<>();
        for (char[] row : rows) {
            out.add(HubState.string(row));
        }
        return out;
    }

    /** The exception the port reports, rebuilt with its original class and message. */
    private static Throwable reconstruct(String className, String message) {
        try {
            Class<?> type = Class.forName(className);
            if ("java.nio.file.InvalidPathException".equals(className) && message != null) {
                int at = message.indexOf("at index ");
                int sep = at < 0 ? -1 : message.indexOf(": ", at);
                if (sep >= 0) {
                    Constructor<?> constructor = type.getConstructor(String.class, String.class);
                    return (Throwable) constructor.newInstance(message.substring(sep + 2), message.substring(0, sep));
                }
            }
            if (message == null) {
                try {
                    return (Throwable) type.getConstructor().newInstance();
                } catch (NoSuchMethodException ignored) {
                }
            } else {
                try {
                    return (Throwable) type.getConstructor(String.class).newInstance(message);
                } catch (NoSuchMethodException ignored) {
                    int sep = message.indexOf(": ");
                    Constructor<?> constructor = type.getConstructor(String.class, String.class);
                    constructor.setAccessible(true);
                    return (Throwable) constructor.newInstance(
                            sep < 0 ? message : message.substring(0, sep),
                            sep < 0 ? null : message.substring(sep + 2));
                }
            }
        } catch (Throwable ignored) {
        }
        return new RuntimeException(className + (message == null ? "" : ": " + message));
    }

    private static RuntimeException uncheckedThrowable(String className, String message) {
        Throwable thrown = reconstruct(className, message);
        if (thrown instanceof Error) {
            throw (Error) thrown;
        }
        if (thrown instanceof RuntimeException) {
            return (RuntimeException) thrown;
        }
        return new RuntimeException(className + (message == null ? "" : ": " + message));
    }

    private static void throwReconstructed(String className, String message) throws IOException, InterruptedException {
        Throwable thrown = reconstruct(className, message);
        if (thrown instanceof IOException) {
            throw (IOException) thrown;
        }
        if (thrown instanceof InterruptedException) {
            throw (InterruptedException) thrown;
        }
        if (thrown instanceof RuntimeException) {
            throw (RuntimeException) thrown;
        }
        if (thrown instanceof Error) {
            throw (Error) thrown;
        }
        throw new RuntimeException(thrown);
    }

    private static void throwIo(String className, String message) throws IOException {
        Throwable thrown = reconstruct(className, message);
        if (thrown instanceof IOException) {
            throw (IOException) thrown;
        }
        if (thrown instanceof RuntimeException) {
            throw (RuntimeException) thrown;
        }
        if (thrown instanceof Error) {
            throw (Error) thrown;
        }
        throw new IOException(className + (message == null ? "" : ": " + message));
    }

    private static String sha256(byte[] data) {
        return hex(digest().digest(data));
    }

    private static MessageDigest digest() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String hex(byte[] bytes) {
        StringBuilder hex = new StringBuilder();
        for (byte b : bytes) {
            hex.append(String.format("%02x", b));
        }
        return hex.toString();
    }
}
