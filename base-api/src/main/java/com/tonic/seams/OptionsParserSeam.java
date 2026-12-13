package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonParser;
import com.google.gson.stream.JsonReader;
import com.google.gson.stream.JsonToken;
import com.tonic.VitaLiteOptions;
import com.tonic.util.optionsparser.OptionsParser;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.io.StringReader;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;

public final class OptionsParserSeam {
    private OptionsParserSeam() {
    }

    public static String parse(String argsJson) {
        String[] args = tryParseStringArray(argsJson);
        if (args == null) {
            return "{\"invalidInput\":\"args\"}";
        }
        VitaLiteOptions opts = new VitaLiteOptions();
        ByteArrayOutputStream capOut = new ByteArrayOutputStream();
        ByteArrayOutputStream capErr = new ByteArrayOutputStream();
        PrintStream prevOut = System.out;
        PrintStream prevErr = System.err;
        System.setOut(new PrintStream(capOut, true, StandardCharsets.UTF_8));
        System.setErr(new PrintStream(capErr, true, StandardCharsets.UTF_8));
        OptionsParser.setCaptureExit(true);
        String[] passthru = null;
        Integer exitCode = null;
        try {
            passthru = opts.parse(args);
        } catch (OptionsParser.ExitCapturedException ex) {
            exitCode = ex.code;
        } finally {
            OptionsParser.setCaptureExit(false);
            System.setOut(prevOut);
            System.setErr(prevErr);
        }

        boolean incognito = false;
        try {
            Field f = VitaLiteOptions.class.getDeclaredField("incognito");
            f.setAccessible(true);
            incognito = f.getBoolean(opts);
        } catch (Exception ignored) {
        }

        StringBuilder sb = new StringBuilder();
        sb.append("{\"fields\":{");
        sb.append("\"rsdump\":").append(SeamJson.escapeString(opts.getRsdump()));
        sb.append(",\"noPlugins\":").append(opts.isNoPlugins());
        sb.append(",\"incognito\":").append(incognito);
        sb.append(",\"safeLaunch\":").append(opts.isSafeLaunch());
        sb.append(",\"min\":").append(opts.isMin());
        sb.append(",\"noMusic\":").append(opts.isNoMusic());
        sb.append(",\"proxy\":").append(SeamJson.escapeString(opts.getProxy()));
        sb.append(",\"port\":").append(SeamJson.escapeString(opts.getPort()));
        sb.append(",\"disableMouseHook\":").append(opts.isDisableMouseHook());
        sb.append(",\"legacyLogin\":").append(SeamJson.escapeString(opts.getLegacyLogin()));
        sb.append(",\"jagexLogin\":").append(SeamJson.escapeString(opts.getJagexLogin()));
        sb.append(",\"runInjector\":").append(opts.isRunInjector());
        sb.append(",\"targetBootstrap\":").append(SeamJson.escapeString(opts.getTargetBootstrap()));
        sb.append(",\"world\":").append(opts.getWorld());
        sb.append(",\"autoEnterGame\":").append(opts.isAutoEnterGame());
        sb.append("},\"passthru\":");
        if (passthru == null) {
            sb.append("null");
        } else {
            sb.append('[');
            for (int i = 0; i < passthru.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(SeamJson.escapeString(passthru[i]));
            }
            sb.append(']');
        }
        sb.append(",\"stdout\":").append(linesJson(capOut.toString(StandardCharsets.UTF_8)));
        sb.append(",\"stderr\":").append(linesJson(capErr.toString(StandardCharsets.UTF_8)));
        sb.append(",\"exitCode\":").append(exitCode == null ? "null" : exitCode.toString());
        sb.append('}');
        return sb.toString();
    }

    private static String[] tryParseStringArray(String json) {
        if (json == null || json.isEmpty()) {
            return null;
        }
        try {
            JsonReader reader = new JsonReader(new StringReader(json));
            reader.setLenient(false);
            JsonElement el = JsonParser.parseReader(reader);
            if (reader.peek() != JsonToken.END_DOCUMENT || !el.isJsonArray()) {
                return null;
            }
            JsonArray arr = el.getAsJsonArray();
            String[] out = new String[arr.size()];
            for (int i = 0; i < arr.size(); i++) {
                JsonElement item = arr.get(i);
                if (!item.isJsonPrimitive() || !item.getAsJsonPrimitive().isString()) {
                    return null;
                }
                out[i] = item.getAsString();
            }
            return out;
        } catch (Exception e) {
            return null;
        }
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
                if (i > 0) sb.append(',');
                sb.append(SeamJson.escapeString(parts[i]));
            }
        }
        sb.append(']');
        return sb.toString();
    }
}
