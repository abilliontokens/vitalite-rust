package com.tonic.seams;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.bootstrap.RLUpdater;
import com.tonic.util.HashUtil;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.List;

public final class RLUpdaterSeam {
    private RLUpdaterSeam() {
    }

    public static String platformMatches(String os, String arch, String platformsJson) {
        if (!"NULL".equals(platformsJson)) {
            if (!SeamJson.isStrictJson(platformsJson)) {
                return "{\"invalidInput\":\"platforms\"}";
            }
            JsonElement el = JsonParser.parseString(platformsJson);
            if (!el.isJsonArray()) {
                return "{\"invalidInput\":\"platforms\"}";
            }
            for (JsonElement item : el.getAsJsonArray()) {
                if (!item.isJsonObject()) {
                    return "{\"invalidInput\":\"platforms\"}";
                }
            }
        }
        boolean matched = RLUpdater.platformMatchesJson(os, arch, platformsJson);
        return "{\"matches\":" + matched + "}";
    }

    public static String retarget(String text, String version, String target) {
        return RLUpdater.retarget(text, version, target);
    }

    public static String runScenario(
            String seedFilesJson,
            String launcherVersion,
            String targetOrMode,
            String os,
            String arch,
            String serverScriptJson) {
        if (!SeamJson.isStrictJson(seedFilesJson) || !SeamJson.isStrictJson(serverScriptJson)
                || !SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"json\"}";
        }
        JsonElement seedEl = JsonParser.parseString(seedFilesJson);
        if (!seedEl.isJsonObject()) {
            return "{\"invalidInput\":\"seed\"}";
        }
        JsonObject seed = seedEl.getAsJsonObject();
        boolean dirExists = !seed.has("dirExists")
                || (seed.get("dirExists").isJsonPrimitive() && seed.get("dirExists").getAsJsonPrimitive().isBoolean()
                && seed.get("dirExists").getAsBoolean());
        List<String> seedNames = new ArrayList<>();
        List<byte[]> seedBodies = new ArrayList<>();
        if (seed.has("files")) {
            if (!seed.get("files").isJsonArray()) {
                return "{\"invalidInput\":\"seed\"}";
            }
            for (JsonElement fe : seed.getAsJsonArray("files")) {
                if (!fe.isJsonObject()) return "{\"invalidInput\":\"seed\"}";
                JsonObject fo = fe.getAsJsonObject();
                if (!fo.has("name") || !fo.get("name").isJsonPrimitive() || !fo.get("name").getAsJsonPrimitive().isString()) {
                    return "{\"invalidInput\":\"seed\"}";
                }
                String fn = fo.get("name").getAsString();
                if (fn.isEmpty() || fn.contains("/") || fn.contains("\\") || fn.contains("..")) {
                    return "{\"invalidInput\":\"seed\"}";
                }
                byte[] body = new byte[0];
                if (fo.has("bodyBase64") && !fo.get("bodyBase64").isJsonNull()) {
                    if (!fo.get("bodyBase64").isJsonPrimitive() || !fo.get("bodyBase64").getAsJsonPrimitive().isString()) {
                        return "{\"invalidInput\":\"seed\"}";
                    }
                    try {
                        body = Base64.getDecoder().decode(fo.get("bodyBase64").getAsString());
                    } catch (IllegalArgumentException e) {
                        return "{\"invalidInput\":\"base64\"}";
                    }
                }
                seedNames.add(fn);
                seedBodies.add(body);
            }
        }

        ByteArrayOutputStream capOut = new ByteArrayOutputStream();
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevOut = System.out;
        PrintStream prevErr = System.err;
        System.setOut(new PrintStream(capOut, true, StandardCharsets.UTF_8));
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));

        Path tmpRepo = null;
        String baseUrl = null;
        Boolean updated = null;
        String errClass = null;
        String errMsg = null;
        List<String> finalFiles = new ArrayList<>();
        try {
            tmpRepo = Files.createTempDirectory("vitalite-rlu-");
            if (!dirExists) {
                Files.deleteIfExists(tmpRepo);
            } else {
                for (int i = 0; i < seedNames.size(); i++) {
                    Files.write(tmpRepo.resolve(seedNames.get(i)), seedBodies.get(i));
                }
            }
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            String targetArg = "NULL".equals(targetOrMode) ? null : targetOrMode;
            updated = RLUpdater.runFor(
                    tmpRepo.toString(), launcherVersion, targetArg, os, arch, baseUrl + "/bootstrap.json");
        } catch (Throwable t) {
            errClass = t.getClass().getName();
            errMsg = normalizeMsg(t.getMessage(), baseUrl, tmpRepo);
        } finally {
            SeamHttpServer.stopServer(baseUrl);
            System.setOut(prevOut);
            System.setErr(prevErr);
            if (tmpRepo != null && Files.isDirectory(tmpRepo)) {
                try (var s = Files.list(tmpRepo)) {
                    List<Path> sorted = new ArrayList<>();
                    s.forEach(sorted::add);
                    Collections.sort(sorted);
                    for (Path f : sorted) {
                        if (Files.isRegularFile(f)) {
                            finalFiles.add(f.getFileName().toString() + "=" + HashUtil.computeSha256Path(f.toString()));
                        }
                    }
                } catch (Exception ignored) {
                }
            }
            deleteRecursive(tmpRepo);
        }

        StringBuilder sb = new StringBuilder();
        sb.append("{\"updated\":").append(updated == null ? "null" : updated.toString());
        sb.append(",\"stdout\":").append(linesJson(normalizeMsg(capOut.toString(StandardCharsets.UTF_8), baseUrl, tmpRepo)));
        sb.append(",\"stderr\":").append(linesJson(normalizeMsg(capErr.toString(StandardCharsets.UTF_8), baseUrl, tmpRepo)));
        sb.append(",\"files\":{");
        for (int i = 0; i < finalFiles.size(); i++) {
            if (i > 0) sb.append(',');
            int eq = finalFiles.get(i).indexOf('=');
            sb.append(SeamJson.escapeString(finalFiles.get(i).substring(0, eq)))
                    .append(':')
                    .append(SeamJson.escapeString(finalFiles.get(i).substring(eq + 1)));
        }
        sb.append("},\"error\":");
        if (errClass == null) {
            sb.append("null");
        } else {
            sb.append("{\"class\":").append(SeamJson.escapeString(errClass))
                    .append(",\"message\":").append(SeamJson.escapeString(errMsg)).append('}');
        }
        sb.append('}');
        return sb.toString();
    }

    private static String normalizeMsg(String s, String baseUrl, Path tmpRepo) {
        if (s == null) return null;
        String out = s;
        if (baseUrl != null) {
            out = out.replace(baseUrl, "http://127.0.0.1:<PORT>");
        }
        if (tmpRepo != null) {
            out = out.replace(tmpRepo.toString(), "<REPO>");
        }
        return out;
    }

    private static void deleteRecursive(Path p) {
        if (p == null || !Files.exists(p)) return;
        try {
            if (Files.isDirectory(p)) {
                try (var s = Files.list(p)) {
                    for (Path child : s.toArray(Path[]::new)) deleteRecursive(child);
                }
            }
            Files.deleteIfExists(p);
        } catch (Exception ignored) {
        }
    }

    private static String linesJson(String raw) {
        StringBuilder sb = new StringBuilder("[");
        if (raw != null && !raw.isEmpty()) {
            String[] parts = raw.split("\\r?\\n", -1);
            int end = parts.length;
            if (end > 0 && parts[end - 1].isEmpty()) end--;
            for (int i = 0; i < end; i++) {
                if (i > 0) sb.append(',');
                sb.append(SeamJson.escapeString(parts[i]));
            }
        }
        sb.append(']');
        return sb.toString();
    }
}
