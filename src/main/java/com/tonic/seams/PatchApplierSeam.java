package com.tonic.seams;

import com.tonic.patch.PatchApplier;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Base64;

public final class PatchApplierSeam {
    private PatchApplierSeam() {
    }

    public static String applyScenario(
            String patchesZipBase64,
            String repoClientJarsCsv,
            String[] names,
            String[] originalsBase64) {
        if (names == null || originalsBase64 == null || names.length != originalsBase64.length) {
            return "{\"invalidInput\":\"arrays\"}";
        }
        boolean hasZip = !"NULL".equals(patchesZipBase64);
        byte[] zipBytes = new byte[0];
        if (hasZip) {
            try {
                zipBytes = Base64.getDecoder().decode(patchesZipBase64);
            } catch (IllegalArgumentException e) {
                return "{\"invalidInput\":\"zipBase64\"}";
            }
        }
        for (int i = 0; i < names.length; i++) {
            if (names[i] == null || originalsBase64[i] == null) {
                return "{\"invalidInput\":\"arrays\"}";
            }
            if (!names[i].startsWith("gamepack:") && !names[i].startsWith("runelite:")) {
                return "{\"invalidInput\":\"namePrefix\"}";
            }
            try {
                Base64.getDecoder().decode(originalsBase64[i]);
            } catch (IllegalArgumentException e) {
                return "{\"invalidInput\":\"origBase64\"}";
            }
        }

        ByteArrayOutputStream capOut = new ByteArrayOutputStream();
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevOut = System.out;
        PrintStream prevErr = System.err;
        System.setOut(new PrintStream(capOut, true, StandardCharsets.UTF_8));
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));

        Path tmpRepo = null;
        String[] result = null;
        String errClass = null;
        String errMsg = null;
        try {
            tmpRepo = Files.createTempDirectory("vitalite-pa-");
            if (repoClientJarsCsv != null && !repoClientJarsCsv.isEmpty()) {
                if ("MISSING_DIR".equals(repoClientJarsCsv)) {
                    Files.deleteIfExists(tmpRepo);
                } else {
                    for (String jarName : repoClientJarsCsv.split(",")) {
                        String trimmed = jarName.trim();
                        if (!trimmed.isEmpty() && !trimmed.contains("/") && !trimmed.contains("\\") && !trimmed.contains("..")) {
                            Files.write(tmpRepo.resolve(trimmed), new byte[0]);
                        }
                    }
                }
            }
            result = PatchApplier.applyPatchesScenario(hasZip, zipBytes, tmpRepo.toString(), names, originalsBase64);
        } catch (Throwable t) {
            errClass = t.getClass().getName();
            errMsg = t.getMessage();
            if (tmpRepo != null && errMsg != null) {
                errMsg = errMsg.replace(tmpRepo.toString(), "<REPO>");
            }
        } finally {
            System.setOut(prevOut);
            System.setErr(prevErr);
            deleteRecursive(tmpRepo);
        }

        StringBuilder sb = new StringBuilder("{");
        if (result != null) {
            sb.append("\"gpApplied\":").append(result[0]);
            sb.append(",\"rlApplied\":").append(result[1]);
            sb.append(",\"sha256\":{");
            for (int i = 2; i < result.length; i++) {
                if (i > 2) sb.append(',');
                int eq = result[i].indexOf('=');
                sb.append(SeamJson.escapeString(result[i].substring(0, eq)))
                        .append(':')
                        .append(SeamJson.escapeString(result[i].substring(eq + 1)));
            }
            sb.append('}');
        } else {
            sb.append("\"gpApplied\":null,\"rlApplied\":null,\"sha256\":null");
        }
        sb.append(",\"stdout\":").append(linesJson(capOut.toString(StandardCharsets.UTF_8)));
        sb.append(",\"stderr\":").append(linesJson(capErr.toString(StandardCharsets.UTF_8)));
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

    private static void deleteRecursive(Path p) {
        if (p == null || !Files.exists(p)) return;
        try {
            if (Files.isDirectory(p)) {
                try (var s = Files.list(p)) {
                    for (Path child : s.toArray(Path[]::new)) {
                        deleteRecursive(child);
                    }
                }
            }
            Files.deleteIfExists(p);
        } catch (Exception ignored) {
        }
    }

    private static String linesJson(String raw) {
        StringBuilder sb = new StringBuilder("[");
        if (!raw.isEmpty()) {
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
