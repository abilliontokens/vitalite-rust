package com.tonic.seams;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.util.ArtifactReader;
import com.tonic.util.RuneliteConfigUtil;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;

public final class ArtifactLoaderSeam {
    private ArtifactLoaderSeam() {
    }

    public static String loadScenario(
            String seedJarsJson,
            String forcedVersionOrEmpty,
            String gamepackScriptJson) {
        if (!SeamJson.isStrictJson(seedJarsJson) || !SeamJson.isStrictJson(gamepackScriptJson)
                || !SeamHttpServer.isValidScript(gamepackScriptJson)) {
            return "{\"invalidInput\":\"json\"}";
        }
        JsonElement seedEl = JsonParser.parseString(seedJarsJson);
        if (!seedEl.isJsonObject()) {
            return "{\"invalidInput\":\"seed\"}";
        }
        JsonObject seed = seedEl.getAsJsonObject();
        boolean dirExists = !seed.has("dirExists")
                || (seed.get("dirExists").isJsonPrimitive() && seed.get("dirExists").getAsJsonPrimitive().isBoolean()
                && seed.get("dirExists").getAsBoolean());
        List<String> jarNames = new ArrayList<>();
        List<byte[]> jarBodies = new ArrayList<>();
        if (seed.has("jars")) {
            if (!seed.get("jars").isJsonArray()) return "{\"invalidInput\":\"seed\"}";
            for (JsonElement je : seed.getAsJsonArray("jars")) {
                if (!je.isJsonObject()) return "{\"invalidInput\":\"seed\"}";
                JsonObject jo = je.getAsJsonObject();
                if (!jo.has("name") || !jo.get("name").isJsonPrimitive() || !jo.get("name").getAsJsonPrimitive().isString()) {
                    return "{\"invalidInput\":\"seed\"}";
                }
                String jn = jo.get("name").getAsString();
                if (jn.isEmpty() || jn.contains("/") || jn.contains("\\") || jn.contains("..")) {
                    return "{\"invalidInput\":\"seed\"}";
                }
                byte[] body = new byte[0];
                if (jo.has("bodyBase64") && !jo.get("bodyBase64").isJsonNull()) {
                    if (!jo.get("bodyBase64").isJsonPrimitive() || !jo.get("bodyBase64").getAsJsonPrimitive().isString()) {
                        return "{\"invalidInput\":\"seed\"}";
                    }
                    try {
                        body = Base64.getDecoder().decode(jo.get("bodyBase64").getAsString());
                    } catch (IllegalArgumentException e) {
                        return "{\"invalidInput\":\"base64\"}";
                    }
                }
                jarNames.add(jn);
                jarBodies.add(body);
            }
        }

        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevErr = System.err;
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));

        Path tmpRepo = null;
        String baseUrl = null;
        String[] flat = null;
        String errClass = null;
        String errMsg = null;
        String repoUrlPrefix = null;
        try {
            tmpRepo = Files.createTempDirectory("vitalite-al-");
            repoUrlPrefix = tmpRepo.toFile().toURI().toURL().toString();
            if (!dirExists) {
                Files.deleteIfExists(tmpRepo);
            } else {
                for (int i = 0; i < jarNames.size(); i++) {
                    Files.write(tmpRepo.resolve(jarNames.get(i)), jarBodies.get(i));
                }
            }
            baseUrl = SeamHttpServer.startServer(gamepackScriptJson);
            String forcedArg = forcedVersionOrEmpty.isEmpty() ? null : forcedVersionOrEmpty;
            String ver = RuneliteConfigUtil.getRuneLiteVersion(forcedArg, baseUrl + "/bootstrap.json");
            String gpUrl = baseUrl + "/net/runelite/injected-client/" + ver + "/injected-client-" + ver + ".jar";
            flat = ArtifactReader.readRepoAndGamepackFlat(tmpRepo.toString(), gpUrl);
        } catch (Throwable t) {
            errClass = t.getClass().getName();
            errMsg = normalize(t.getMessage(), baseUrl, repoUrlPrefix, tmpRepo);
        } finally {
            SeamHttpServer.stopServer(baseUrl);
            System.setErr(prevErr);
            deleteRecursive(tmpRepo);
        }

        StringBuilder sb = new StringBuilder("{");
        if (errClass == null && flat != null) {
            List<String> jars = new ArrayList<>();
            List<String> rl = new ArrayList<>();
            List<String> other = new ArrayList<>();
            List<String> gp = new ArrayList<>();
            List<String> certs = new ArrayList<>();
            for (String item : flat) {
                if (item.startsWith("JAR:")) jars.add(item.substring(4));
                else if (item.startsWith("RL:")) rl.add(item.substring(3));
                else if (item.startsWith("OTHER:")) other.add(item.substring(6));
                else if (item.startsWith("GP:")) gp.add(item.substring(3));
                else if (item.startsWith("CERT:")) certs.add(item.substring(5));
            }
            sb.append("\"jarNames\":[");
            for (int i = 0; i < jars.size(); i++) {
                if (i > 0) sb.append(',');
                sb.append(SeamJson.escapeString(jars.get(i)));
            }
            sb.append("],\"runelite\":").append(kvMapJson(rl));
            sb.append(",\"other\":").append(kvMapJson(other));
            sb.append(",\"gamepack\":").append(kvMapJson(gp));
            sb.append(",\"certs\":[");
            for (int i = 0; i < certs.size(); i++) {
                if (i > 0) sb.append(',');
                String[] parts = certs.get(i).split("\\|", -1);
                String cls = parts[0];
                String urlNorm = parts[1].isEmpty() ? null : normalize(parts[1], baseUrl, repoUrlPrefix, tmpRepo);
                sb.append("{\"class\":").append(SeamJson.escapeString(cls));
                sb.append(",\"jarUrl\":").append(SeamJson.escapeString(urlNorm));
                sb.append(",\"derSha256\":[");
                if (!parts[2].isEmpty()) {
                    String[] ds = parts[2].split(",");
                    for (int j = 0; j < ds.length; j++) {
                        if (j > 0) sb.append(',');
                        sb.append(SeamJson.escapeString(ds[j]));
                    }
                }
                sb.append("]}");
            }
            sb.append(']');
        } else {
            sb.append("\"jarNames\":null,\"runelite\":null,\"other\":null,\"gamepack\":null,\"certs\":null");
        }
        sb.append(",\"hadJarReadErr\":")
                .append(capErr.toString(StandardCharsets.UTF_8).contains("Error reading JAR from URL:"));
        sb.append(",\"error\":");
        if (errClass == null) {
            sb.append("null");
        } else {
            sb.append("{\"class\":").append(SeamJson.escapeString(errClass))
                    .append(",\"message\":").append(SeamJson.escapeString(errMsg)).append('}');
        }
        sb.append('}');
        return sb.toString();
    }

    private static String kvMapJson(List<String> items) {
        StringBuilder sb = new StringBuilder("{");
        for (int i = 0; i < items.size(); i++) {
            if (i > 0) sb.append(',');
            int eq = items.get(i).indexOf('=');
            sb.append(SeamJson.escapeString(items.get(i).substring(0, eq)))
                    .append(':')
                    .append(SeamJson.escapeString(items.get(i).substring(eq + 1)));
        }
        sb.append('}');
        return sb.toString();
    }

    private static String normalize(String s, String baseUrl, String repoUrlPrefix, Path tmpRepo) {
        if (s == null) return null;
        String out = s;
        if (baseUrl != null) out = out.replace(baseUrl, "http://127.0.0.1:<PORT>");
        if (repoUrlPrefix != null) out = out.replace(repoUrlPrefix, "file:/<REPO>/");
        if (tmpRepo != null) out = out.replace(tmpRepo.toString(), "<REPO>");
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
}
