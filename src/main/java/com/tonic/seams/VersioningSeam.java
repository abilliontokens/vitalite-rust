package com.tonic.seams;

import com.tonic.util.LauncherVersionUtil;
import com.tonic.util.RuneliteConfigUtil;
import com.tonic.vitalite.SelfUpdate;
import com.tonic.vitalite.Versioning;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Base64;

public final class VersioningSeam {
    private VersioningSeam() {
    }

    public static String manifestVersion(String manifestHex, String serverScriptJson) {
        if (!SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        boolean hasManifest = !"NULL".equals(manifestHex);
        byte[] bytes = new byte[0];
        if (hasManifest) {
            bytes = tryHexToBytes(manifestHex);
            if (bytes == null) {
                return "{\"invalidInput\":\"hex\"}";
            }
        }
        ByteArrayOutputStream capOut = new ByteArrayOutputStream();
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevOut = System.out;
        PrintStream prevErr = System.err;
        System.setOut(new PrintStream(capOut, true, StandardCharsets.UTF_8));
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));
        String baseUrl = null;
        String value = null;
        String errClass = null;
        String errMsg = null;
        try {
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            value = Versioning.getVitaLiteVersionFromBytes(hasManifest, bytes, baseUrl + "/bootstrap.json");
        } catch (Throwable t) {
            errClass = t.getClass().getName();
            errMsg = t.getMessage();
        } finally {
            SeamHttpServer.stopServer(baseUrl);
            System.setOut(prevOut);
            System.setErr(prevErr);
        }
        StringBuilder sb = new StringBuilder();
        sb.append("{\"value\":").append(SeamJson.escapeString(value));
        sb.append(",\"stdout\":").append(linesJson(capOut.toString(StandardCharsets.UTF_8)));
        sb.append(",\"hadStderr\":").append(capErr.size() > 0);
        sb.append(",\"error\":");
        if (errClass == null) {
            sb.append("null");
        } else {
            sb.append("{\"class\":").append(SeamJson.escapeString(errClass))
                    .append(",\"message\":").append(SeamJson.escapeString(errMsg)).append("}");
        }
        sb.append("}");
        return sb.toString();
    }

    public static String liveVersion(String forcedOrMode, String serverScriptJson) {
        if (!SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevErr = System.err;
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));
        String baseUrl = null;
        String value = null;
        try {
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            String forcedArg;
            if (forcedOrMode.isEmpty()) {
                forcedArg = null;
            } else if ("EMPTY_PROP".equals(forcedOrMode)) {
                forcedArg = "";
            } else {
                forcedArg = forcedOrMode;
            }
            value = RuneliteConfigUtil.getRuneLiteVersion(forcedArg, baseUrl + "/bootstrap.json");
        } catch (Throwable t) {
            value = null;
        } finally {
            SeamHttpServer.stopServer(baseUrl);
            System.setErr(prevErr);
        }
        return "{\"value\":" + SeamJson.escapeString(value) + ",\"hadStderr\":" + (capErr.size() > 0) + "}";
    }

    public static String latestTag(String serverScriptJson) {
        if (!SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        String baseUrl = null;
        String value = null;
        String errClass = null;
        String errMsg = null;
        try {
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            value = Versioning.getLatestVitaLiteReleaseTag(baseUrl + "/releases/latest");
        } catch (Throwable t) {
            errClass = t.getClass().getName();
            String msg = t.getMessage();
            if (t instanceof java.net.ConnectException || (msg != null && msg.contains("127.0.0.1"))) {
                msg = "<connect-error>";
            } else if (t instanceof com.google.gson.JsonSyntaxException) {
                msg = "<json-syntax-error>";
            }
            errMsg = msg;
        } finally {
            SeamHttpServer.stopServer(baseUrl);
        }
        return "{\"value\":" + SeamJson.escapeString(value)
                + ",\"errorClass\":" + SeamJson.escapeString(errClass)
                + ",\"errorMessage\":" + SeamJson.escapeString(errMsg) + "}";
    }

    public static String releaseExists(String tag, String serverScriptJson) {
        if (!SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        if (!isSafeTag(tag)) {
            return "{\"invalidInput\":\"tag\"}";
        }
        String baseUrl = null;
        Boolean exists = null;
        String errClass = null;
        try {
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            exists = new SelfUpdate().checkIfReleaseExistsForRLVersion(baseUrl + "/releases/tags", tag);
        } catch (Throwable t) {
            errClass = t.getClass().getName();
        } finally {
            SeamHttpServer.stopServer(baseUrl);
        }
        return "{\"exists\":" + (exists == null ? "null" : exists.toString())
                + ",\"errorClass\":" + SeamJson.escapeString(errClass) + "}";
    }

    public static String launcherVersion(
            String osName,
            String localAppData,
            String appData,
            String jarBase64OrMode,
            String serverScriptJson) {
        if (!SeamHttpServer.isValidScript(serverScriptJson)) {
            return "{\"invalidInput\":\"script\"}";
        }
        byte[] jarBytes = null;
        if (!jarBase64OrMode.isEmpty() && !"MISSING".equals(jarBase64OrMode)) {
            try {
                jarBytes = Base64.getDecoder().decode(jarBase64OrMode);
            } catch (IllegalArgumentException e) {
                return "{\"invalidInput\":\"base64\"}";
            }
        }
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevErr = System.err;
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));
        String baseUrl = null;
        String value = null;
        Path tmpJar = null;
        try {
            baseUrl = SeamHttpServer.startServer(serverScriptJson);
            String jarOverride = "";
            if ("MISSING".equals(jarBase64OrMode)) {
                jarOverride = "nonexistent-vitalite-seam-runelite-jar-999999.jar";
            } else if (jarBytes != null) {
                tmpJar = Files.createTempFile("vitalite-rl-", ".jar");
                Files.write(tmpJar, jarBytes);
                jarOverride = tmpJar.toString();
            }
            String localArg = "NULL".equals(localAppData) ? null : localAppData;
            String appArg = "NULL".equals(appData) ? null : appData;
            value = LauncherVersionUtil.getLauncherVersionFor(
                    osName, localArg, appArg,
                    baseUrl + "/bootstrap.json",
                    baseUrl + "/homepage",
                    jarOverride);
        } catch (Throwable t) {
            value = null;
        } finally {
            SeamHttpServer.stopServer(baseUrl);
            System.setErr(prevErr);
            if (tmpJar != null) {
                try {
                    Files.deleteIfExists(tmpJar);
                } catch (Exception ignored) {
                }
            }
        }
        return "{\"value\":" + SeamJson.escapeString(value) + ",\"hadStderr\":" + (capErr.size() > 0) + "}";
    }

    public static boolean isShadedJar(String jarPath, String classpath) {
        return Versioning.isRunningFromShadedJar(jarPath, classpath);
    }

    private static boolean isSafeTag(String tag) {
        if (tag == null || tag.isEmpty()) {
            return false;
        }
        for (int i = 0; i < tag.length(); i++) {
            char c = tag.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z')
                    || (c >= 'A' && c <= 'Z')
                    || (c >= '0' && c <= '9')
                    || c == '.' || c == '_' || c == '-' || c == '+';
            if (!ok) {
                return false;
            }
        }
        return true;
    }

    private static byte[] tryHexToBytes(String hex) {
        int len = hex.length();
        if ((len & 1) != 0) {
            return null;
        }
        byte[] data = new byte[len / 2];
        for (int i = 0; i < len; i += 2) {
            int hi = hexDigit(hex.charAt(i));
            int lo = hexDigit(hex.charAt(i + 1));
            if (hi < 0 || lo < 0) {
                return null;
            }
            data[i / 2] = (byte) ((hi << 4) | lo);
        }
        return data;
    }

    private static int hexDigit(char c) {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    }

    private static String linesJson(String raw) {
        StringBuilder sb = new StringBuilder("[");
        if (!raw.isEmpty()) {
            String[] parts = raw.split("\\r?\\n", -1);
            int end = parts.length;
            if (end > 0 && parts[end - 1].isEmpty()) {
                end--;
            }
            for (int i = 0; i < end; i++) {
                if (i > 0) {
                    sb.append(',');
                }
                sb.append(SeamJson.escapeString(parts[i]));
            }
        }
        sb.append(']');
        return sb.toString();
    }
}
