package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.services.pathfinder.SharedMapFile;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.FileTime;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class SharedMapFileSeam {
    private SharedMapFileSeam() {
    }

    public static String keyFromBytes(String resourceBase64, int format) {
        byte[] raw;
        try {
            raw = Base64.getDecoder().decode(resourceBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }
        long rk = SharedMapFile.resourceKeyBytes(raw);
        String fk = SharedMapFile.fileKey(rk, format);
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("resourceKey", rk);
        out.put("fileKey", fk);
        return SeamJson.toJson(out);
    }

    public static String openInfo(
            String name,
            String keyHex,
            int format,
            String payloadBase64,
            String plantedJson,
            long nowMillis) {
        if (name == null || name.isEmpty() || name.contains("/") || name.contains("\\") || name.contains("..")) {
            return "{\"invalidInput\":\"name\"}";
        }
        if (keyHex == null || keyHex.isEmpty() || keyHex.contains("/") || keyHex.contains("\\") || keyHex.contains("..")) {
            return "{\"invalidInput\":\"key\"}";
        }
        byte[] payload;
        try {
            payload = Base64.getDecoder().decode(payloadBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"payload\"}";
        }
        if ((payload.length & 3) != 0) {
            return "{\"invalidInput\":\"payloadAlign\"}";
        }
        if (!SeamJson.isStrictJson(plantedJson)) {
            return "{\"invalidInput\":\"planted\"}";
        }
        List<Planted> planted = parsePlanted(plantedJson);
        if (planted == null) {
            return "{\"invalidInput\":\"planted\"}";
        }

        Path tmp = null;
        try {
            tmp = Files.createTempDirectory("vitalite-smf-");
            for (Planted p : planted) {
                Path target = tmp.resolve(p.name);
                Files.write(target, p.bytes);
                if (p.mtimeMillis != null) {
                    Files.setLastModifiedTime(target, FileTime.fromMillis(p.mtimeMillis));
                }
            }
            byte[] mapped = SharedMapFile.openInDir(tmp.toString(), name, keyHex, format, nowMillis, payload);
            String fileName = name + "-" + keyHex + ".bin";
            long fileSize = Files.size(tmp.resolve(fileName));
            List<String> remaining = listDirSorted(tmp);

            Map<String, Object> res = new LinkedHashMap<>();
            res.put("keyHex", keyHex);
            res.put("fileName", fileName);
            res.put("fileSize", fileSize);
            res.put("payloadSha256", sha256Hex(mapped));
            res.put("payloadLen", mapped.length);
            res.put("remaining", remaining);
            res.put("error", null);
            return SeamJson.toJson(res);
        } catch (Throwable t) {
            Map<String, Object> res = new LinkedHashMap<>();
            res.put("keyHex", keyHex);
            res.put("fileName", null);
            res.put("fileSize", -1L);
            res.put("payloadSha256", null);
            res.put("payloadLen", -1);
            res.put("remaining", tmp != null ? listDirSorted(tmp) : Collections.emptyList());
            Map<String, Object> err = new LinkedHashMap<>();
            err.put("class", t.getClass().getName());
            err.put("message", t.getMessage());
            res.put("error", err);
            return SeamJson.toJson(res);
        } finally {
            deleteQuietly(tmp);
        }
    }

    public static String sweep(String prefix, String currentName, String plantedJson, long nowMillis) {
        if (prefix == null || prefix.contains("/") || prefix.contains("\\") || prefix.contains("..")) {
            return "{\"invalidInput\":\"prefix\"}";
        }
        if (currentName == null || currentName.contains("/") || currentName.contains("\\") || currentName.contains("..")) {
            return "{\"invalidInput\":\"current\"}";
        }
        if (!SeamJson.isStrictJson(plantedJson)) {
            return "{\"invalidInput\":\"planted\"}";
        }
        List<Planted> planted = parsePlanted(plantedJson);
        if (planted == null) {
            return "{\"invalidInput\":\"planted\"}";
        }

        Path tmp = null;
        try {
            tmp = Files.createTempDirectory("vitalite-smf-sw-");
            for (Planted p : planted) {
                Path target = tmp.resolve(p.name);
                Files.write(target, p.bytes);
                if (p.mtimeMillis != null) {
                    Files.setLastModifiedTime(target, FileTime.fromMillis(p.mtimeMillis));
                }
            }
            SharedMapFile.removeStaleInDir(tmp.toString(), prefix, currentName, nowMillis);
            Map<String, Object> res = new LinkedHashMap<>();
            res.put("remaining", listDirSorted(tmp));
            return SeamJson.toJson(res);
        } catch (IOException e) {
            return "{\"error\":{\"class\":" + SeamJson.escapeString(e.getClass().getName())
                    + ",\"message\":" + SeamJson.escapeString(e.getMessage()) + "}}";
        } finally {
            deleteQuietly(tmp);
        }
    }

    private static final class Planted {
        final String name;
        final byte[] bytes;
        final Long mtimeMillis;

        Planted(String name, byte[] bytes, Long mtimeMillis) {
            this.name = name;
            this.bytes = bytes;
            this.mtimeMillis = mtimeMillis;
        }
    }

    private static List<Planted> parsePlanted(String json) {
        JsonElement el = new JsonParser().parse(json);
        if (!el.isJsonArray()) {
            return null;
        }
        JsonArray arr = el.getAsJsonArray();
        List<Planted> list = new ArrayList<>();
        for (JsonElement item : arr) {
            if (!item.isJsonObject()) return null;
            JsonObject obj = item.getAsJsonObject();
            if (!obj.has("name") || !obj.get("name").isJsonPrimitive() || !obj.get("name").getAsJsonPrimitive().isString()) {
                return null;
            }
            String n = obj.get("name").getAsString();
            if (n.isEmpty() || n.contains("/") || n.contains("\\") || n.contains("..")) {
                return null;
            }
            byte[] data = new byte[0];
            if (obj.has("bodyBase64") && !obj.get("bodyBase64").isJsonNull()) {
                if (!obj.get("bodyBase64").isJsonPrimitive() || !obj.get("bodyBase64").getAsJsonPrimitive().isString()) {
                    return null;
                }
                try {
                    data = Base64.getDecoder().decode(obj.get("bodyBase64").getAsString());
                } catch (IllegalArgumentException e) {
                    return null;
                }
            }
            Long mtime = null;
            if (obj.has("mtimeMillis") && !obj.get("mtimeMillis").isJsonNull()) {
                if (!obj.get("mtimeMillis").isJsonPrimitive() || !obj.get("mtimeMillis").getAsJsonPrimitive().isNumber()) {
                    return null;
                }
                mtime = obj.get("mtimeMillis").getAsLong();
            }
            list.add(new Planted(n, data, mtime));
        }
        return list;
    }

    private static List<String> listDirSorted(Path dir) {
        List<String> names = new ArrayList<>();
        try (var s = Files.list(dir)) {
            s.forEach(p -> names.add(p.getFileName().toString()));
        } catch (IOException ignored) {
        }
        Collections.sort(names);
        return names;
    }

    private static String sha256Hex(byte[] data) throws Exception {
        byte[] d = MessageDigest.getInstance("SHA-256").digest(data);
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[d.length * 2];
        for (int i = 0; i < d.length; i++) {
            int v = d[i] & 0xFF;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0F];
        }
        return new String(out);
    }

    private static void deleteQuietly(Path dir) {
        if (dir == null || !Files.exists(dir)) return;
        try (var s = Files.list(dir)) {
            for (Path p : s.toArray(Path[]::new)) {
                try {
                    Files.deleteIfExists(p);
                } catch (IOException ignored) {
                }
            }
            Files.deleteIfExists(dir);
        } catch (IOException ignored) {
        }
    }
}
