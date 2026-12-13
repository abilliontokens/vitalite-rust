package com.tonic.bootstrap;

import com.google.gson.Gson;
import com.tonic.Static;
import com.tonic.bootstrap.beans.Artifact;
import com.tonic.bootstrap.beans.Bootstrap;
import com.tonic.bootstrap.beans.Platform;
import com.tonic.util.HashUtil;
import com.tonic.util.LauncherVersionUtil;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.NoSuchAlgorithmException;
import java.time.Duration;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.stream.Collectors;
import java.util.stream.Stream;

import static com.tonic.vitalite.Main.REPOSITORY_DIR;

public class RLUpdater
{
    private static Map<String, String> properties;
    private static HttpClient httpClient;
    private static final Duration CONNECT_TIMEOUT = Duration.ofSeconds(15);
    private static final Duration REQUEST_TIMEOUT = Duration.ofSeconds(30);

    public static void main(String[] args) throws Exception
    {
        run();
    }

    public static void run() throws IOException, InterruptedException, NoSuchAlgorithmException
    {
        runFor(
                REPOSITORY_DIR.toString(),
                LauncherVersionUtil.getLauncherVersion(),
                Static.getCliArgs().getTargetBootstrap(),
                System.getProperty("os.name"),
                System.getProperty("os.arch"),
                "https://static.runelite.net/bootstrap.json"
        );
    }

    public static boolean runFor(
            String repoDirPath,
            String launcherVersion,
            String forcedVersion,
            String osName,
            String osArch,
            String bootstrapUrl
    ) throws IOException, InterruptedException, NoSuchAlgorithmException
    {
        Path repoDir = Path.of(repoDirPath);
        HttpClient client = HttpClient.newBuilder()
                .followRedirects(HttpClient.Redirect.ALWAYS)
                .connectTimeout(CONNECT_TIMEOUT)
                .build();

        Bootstrap bootstrap;
        try {
            HttpRequest bootstrapReq = HttpRequest.newBuilder()
                    .uri(URI.create(bootstrapUrl))
                    .header("User-Agent", "RuneLite/" + launcherVersion)
                    .timeout(REQUEST_TIMEOUT)
                    .GET()
                    .build();
            HttpResponse<String> bootstrapRes = client.send(bootstrapReq, HttpResponse.BodyHandlers.ofString());
            if (bootstrapRes.statusCode() != 200) {
                throw new IOException("Failed to fetch bootstrap JSON (status=" + bootstrapRes.statusCode() + ")");
            }
            bootstrap = new Gson().fromJson(bootstrapRes.body(), Bootstrap.class);
        } catch (IOException e) {
            if (!hasJarsAt(repoDirPath)) {
                throw e;
            }
            System.err.println("Warning: Could not check RuneLite for updates (" + e + "). Starting with the files already downloaded.");
            return false;
        }

        if (!Files.exists(repoDir)) {
            Files.createDirectories(repoDir);
        }
        String version = bootstrap.getVersion();
        String target = forcedVersion != null && !forcedVersion.isEmpty() ? forcedVersion : version;

        Map<String, Artifact> expected = new HashMap<>();
        for (Artifact art : bootstrap.getArtifacts()) {
            Platform[] plats = art.getPlatform();
            if (plats != null && plats.length > 0) {
                String curOs = normalizeOS(osName);
                String curArch = normalizeArch(osArch);
                boolean ok = false;
                for (Platform p : plats) {
                    boolean osOk = p.getName() == null || p.getName().equalsIgnoreCase(curOs);
                    boolean archOk = p.getArch() == null || p.getArch().equalsIgnoreCase(curArch);
                    if (osOk && archOk) {
                        ok = true;
                        break;
                    }
                }
                if (!ok) continue;
            }
            Artifact wanted = new Artifact();
            wanted.setName(retarget(art.getName(), version, target));
            wanted.setPath(retarget(art.getPath(), version, target));
            wanted.setHash(wanted.getName().equals(art.getName()) ? art.getHash() : null);
            expected.put(wanted.getName(), wanted);
        }

        boolean updated = false;
        List<Path> files;
        try (Stream<Path> listing = Files.list(repoDir))
        {
            files = listing.collect(Collectors.toList());
        }
        for (Path file : files)
        {
            Artifact art = expected.get(file.getFileName().toString());
            if (art == null || (art.getHash() != null && !art.getHash().equalsIgnoreCase(HashUtil.computeSha256Path(file.toString()))))
            {
                deleteFile(file.toString());
                updated = true;
            }
        }

        for (Artifact art : expected.values()) {
            Path localFile = repoDir.resolve(art.getName());
            if (Files.exists(localFile)) {
                continue;
            }

            System.out.println("Downloading " + art.getName());
            Path part = repoDir.resolve(art.getName() + ".part");
            HttpRequest dlReq = HttpRequest.newBuilder()
                    .uri(URI.create(art.getPath()))
                    .header("User-Agent", "RuneLite/" + launcherVersion)
                    .timeout(REQUEST_TIMEOUT)
                    .GET()
                    .build();
            HttpResponse<InputStream> dlRes = client.send(dlReq, HttpResponse.BodyHandlers.ofInputStream());
            if (dlRes.statusCode() != 200) {
                throw new IOException("Failed to download " + art.getPath() + " (status=" + dlRes.statusCode() + ")");
            }
            try (InputStream in = dlRes.body();
                 OutputStream out = Files.newOutputStream(part)) {
                in.transferTo(out);
            }

            String downloadedHash = HashUtil.computeSha256Path(part.toString());
            if (art.getHash() != null && !downloadedHash.equalsIgnoreCase(art.getHash())) {
                Files.delete(part);
                throw new IOException("Hash mismatch for " + art.getName()
                        + " (expected " + art.getHash()
                        + ", got " + downloadedHash + ")");
            }
            Files.move(part, localFile, StandardCopyOption.REPLACE_EXISTING);
            updated = true;
        }

        System.out.println(updated ? "Repository updated to RuneLite " + target + "!" : "Repository is up to date!");
        return updated;
    }

    private static boolean hasJarsAt(String repoDirPath) throws IOException
    {
        Path repoDir = Path.of(repoDirPath);
        if (!Files.isDirectory(repoDir)) {
            return false;
        }
        try (Stream<Path> listing = Files.list(repoDir))
        {
            return listing.anyMatch(file -> file.getFileName().toString().endsWith(".jar"));
        }
    }

    public static String retarget(String text, String version, String target)
    {
        return text.replaceAll("(?<=[-/])" + Pattern.quote(version) + "(?=[-./])", Matcher.quoteReplacement(target));
    }

    private static void deleteFile(String filePath) throws IOException
    {
        Path file = Path.of(filePath);
        try
        {
            Files.delete(file);
            System.out.println("Deleted: " + file.getFileName());
        }
        catch (IOException e)
        {
            throw new IOException("Could not delete " + file.getFileName() + " to update RuneLite, as another client still has it open; close every VitaLite client and start again", e);
        }
    }

    private static void downloadFileTo(String url, String destinationPath)
            throws IOException, InterruptedException
    {
        Path destination = Path.of(destinationPath);
        HttpRequest req = HttpRequest.newBuilder()
                .uri(URI.create(url))
                .header("User-Agent", "RuneLite/" + properties.get("runelite.launcher.version"))
                .timeout(REQUEST_TIMEOUT)
                .GET()
                .build();

        HttpResponse<InputStream> res = httpClient.send(req,
                HttpResponse.BodyHandlers.ofInputStream());

        if (res.statusCode() != 200) {
            throw new IOException("Failed to download " + url
                    + " (status=" + res.statusCode() + ")");
        }

        try (InputStream in = res.body();
             OutputStream out = Files.newOutputStream(destination)) {
            in.transferTo(out);
        }
    }

    public static String normalizeOS(String rawOsName)
    {
        String osName = rawOsName.toLowerCase();
        if (osName.contains("win")) {
            return "win";
        } else if (osName.contains("mac")) {
            return "macos";
        } else if (osName.contains("linux")) {
            return "linux";
        }
        return "unknown";
    }

    public static String normalizeArch(String rawOsArch)
    {
        String osArch = rawOsArch.toLowerCase();
        if (osArch.contains("amd64") || osArch.contains("x86_64")) {
            return "x64";
        } else if (osArch.contains("x86")) {
            return "x86";
        } else if (osArch.contains("aarch64") || osArch.contains("arm64")) {
            return "aarch64";
        }
        return "unknown";
    }

    public static boolean platformMatchesJson(String osName, String osArch, String platformsJson)
    {
        Platform[] platforms = "NULL".equals(platformsJson)
                ? null
                : new Gson().fromJson(platformsJson, Platform[].class);
        if (platforms == null || platforms.length == 0) {
            return true;
        }
        String currentOS = normalizeOS(osName);
        String currentArch = normalizeArch(osArch);
        for (Platform platform : platforms) {
            boolean osMatches = platform.getName() == null || platform.getName().equalsIgnoreCase(currentOS);
            boolean archMatches = platform.getArch() == null || platform.getArch().equalsIgnoreCase(currentArch);
            if (osMatches && archMatches) {
                return true;
            }
        }
        return false;
    }
}
