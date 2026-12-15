package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Seam for the profiler-json unit: builds the rows of one endpoint body from the
 * scenario JSON, renders it through the real {@code ProfilerServer} helpers (reached
 * by reflection) and the server's own Gson, and returns the body text. Sorted views
 * keep the Java HashMap tie order; generator cases avoid ties so both sides agree.
 * The {@code /method} not-found body stays Java and is not exercised here.
 */
public final class ProfilerJsonSeam {
    private static final Method RECORDING_SUMMARY;
    private static final Method METHODS;
    private static final Method ALLOCATION_ROWS;
    private static final Method ROUND;
    private static final Method PERCENT;
    private static final Method ALLOCATIONS_SORTED;
    private static final Method LOCK_PARTS;
    private static final Constructor<?> METHOD_STATS;
    private static final Constructor<?> CALL_TREE_NODE;
    private static final Constructor<?> RESULTS;
    private static final Method INC_SELF;
    private static final Method INC_TOTAL;
    private static final Method ADD_SELF;
    private static final Method ADD_TOTAL;
    private static final Method ADD_CALLER;
    private static final Method ADD_CALLEE;

    static {
        try {
            Class<?> serverClass = Class.forName("com.tonic.services.profiler.server.ProfilerServer");
            Class<?> resultsClass = Class.forName("com.tonic.services.profiler.recording.MethodTimingResults");
            Class<?> statsClass = Class.forName("com.tonic.services.profiler.recording.MethodStats");
            Class<?> nodeClass = Class.forName("com.tonic.services.profiler.recording.CallTreeNode");
            Class<?> flameClass = Class.forName("com.tonic.services.profiler.visualization.FlameGraphNode");
            Class<?> allocClass = Class.forName("com.tonic.services.profiler.recording.MethodTimingResults$Allocations");
            Class<?> waitsClass = Class.forName("com.tonic.services.profiler.recording.MethodTimingResults$LockWaits");
            java.lang.reflect.Field gsonField = serverClass.getDeclaredField("GSON");
            gsonField.setAccessible(true);
            Object gson = gsonField.get(null);
            RECORDING_SUMMARY = serverClass.getDeclaredMethod("recordingSummary", resultsClass);
            RECORDING_SUMMARY.setAccessible(true);
            METHODS = serverClass.getDeclaredMethod("methods", List.class, resultsClass);
            METHODS.setAccessible(true);
            ALLOCATION_ROWS = serverClass.getDeclaredMethod("allocationRows", Map.class, long.class, int.class, String.class, boolean.class);
            ALLOCATION_ROWS.setAccessible(true);
            ROUND = serverClass.getDeclaredMethod("round", double.class, int.class);
            ROUND.setAccessible(true);
            PERCENT = serverClass.getDeclaredMethod("percent", long.class, long.class);
            PERCENT.setAccessible(true);
            ALLOCATIONS_SORTED = allocClass.getMethod("sorted", Map.class);
            LOCK_PARTS = waitsClass.getMethod("parts", String.class);
            METHOD_STATS = statsClass.getConstructor(String.class);
            CALL_TREE_NODE = nodeClass.getConstructor(String.class, String.class, String.class, String.class);
            RESULTS = resultsClass.getConstructor(Map.class, int.class, int.class, int.class, long.class, long.class,
                    flameClass, nodeClass, nodeClass, Map.class, Map.class, int.class, allocClass, waitsClass);
            INC_SELF = statsClass.getMethod("incrementSelfSamples");
            INC_TOTAL = statsClass.getMethod("incrementTotalSamples");
            ADD_SELF = nodeClass.getMethod("addSelfSample");
            ADD_TOTAL = nodeClass.getMethod("addTotalSample");
            ADD_CALLER = nodeClass.getMethod("addCaller", String.class);
            ADD_CALLEE = nodeClass.getMethod("addCallee", String.class);
            GSON = (com.google.gson.Gson) gson;
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static final com.google.gson.Gson GSON;

    private ProfilerJsonSeam() {
    }

    public static String renderScenario(String scenarioJson) {
        JsonObject root = JsonParser.parseString(scenarioJson).getAsJsonObject();
        String kind = root.get("kind").getAsString();
        Map<String, Object> body;
        if ("methods".equals(kind) || "hotspots".equals(kind)) {
            body = methodsBody(root, kind.equals("hotspots"));
        } else if ("native".equals(kind)) {
            body = nativeBody(root);
        } else if ("allocations".equals(kind)) {
            body = allocationsBody(root);
        } else if ("locks".equals(kind)) {
            body = locksBody(root);
        } else if ("exact".equals(kind)) {
            body = exactBody(root);
        } else {
            body = methodBody(root);
        }
        return GSON.toJson(body);
    }

    private static Map<String, Object> methodsBody(JsonObject root, boolean hotspots) {
        Map<String, Object> stats = new HashMap<>();
        for (JsonElement element : root.getAsJsonArray("rows")) {
            JsonObject row = element.getAsJsonObject();
            String key = row.get("key").getAsString();
            Object method = newInstance(METHOD_STATS, key);
            long self = row.get("self").getAsLong();
            long total = row.get("total").getAsLong();
            for (long i = 0; i < self; i++) {
                invoke(INC_SELF, method);
            }
            for (long i = 0; i < total; i++) {
                invoke(INC_TOTAL, method);
            }
            stats.put(key, method);
        }
        long duration = root.get("recordingDurationMs").getAsLong();
        Object results = newInstance(RESULTS, stats,
                root.get("totalSamples").getAsInt(),
                root.get("truncatedSamples").getAsInt(),
                root.get("samplePeriodMs").getAsInt(),
                0L, duration, null, null, null, new HashMap<>(), new HashMap<>(), root.get("nativeSamples").getAsInt(), null, null);
        Map<String, Object> body = summary(results);
        List<?> listed;
        if (hotspots) {
            int top = root.get("top").getAsInt();
            listed = (List<?>) invokeOn(results, "getTopMethodsBySelfTime", top);
            body.put("hotspots", invoke(METHODS, null, listed, results));
        } else {
            listed = (List<?>) invokeOn(results, "getAllMethodsBySelfTime");
            body.put("methodCount", invokeOn(results, "getMethodCount"));
            body.put("methods", invoke(METHODS, null, listed, results));
        }
        return body;
    }

    private static Map<String, Object> nativeBody(JsonObject root) {
        Map<String, Object> stats = new HashMap<>();
        for (JsonElement element : root.getAsJsonArray("rows")) {
            JsonObject row = element.getAsJsonObject();
            Object method = newInstance(METHOD_STATS, row.get("key").getAsString());
            for (long i = 0; i < row.get("self").getAsLong(); i++) {
                invoke(INC_SELF, method);
            }
            for (long i = 0; i < row.get("total").getAsLong(); i++) {
                invoke(INC_TOTAL, method);
            }
            stats.put(row.get("key").getAsString(), method);
        }
        int nativeSamples = root.get("nativeSamples").getAsInt();
        Object results = newInstance(RESULTS, new HashMap<>(), 0, 0,
                root.get("samplePeriodMs").getAsInt(), 0L, 0L, null, null, null, new HashMap<>(), stats, nativeSamples, null, null);
        int top = Math.max(0, root.get("top").getAsInt());
        List<Object> methods = new ArrayList<>();
        for (Object method : limit((List<?>) invokeOn(results, "getNativeMethodsBySelfTime"), top)) {
            long self = (Integer) invokeOn(method, "getSelfSamples");
            long total = (Integer) invokeOn(method, "getTotalSamples");
            Map<String, Object> row = new LinkedHashMap<>();
            row.put("method", field(method, "methodKey"));
            row.put("selfSamples", (int) self);
            row.put("sharePercent", round(percent(self, nativeSamples), 2));
            row.put("totalSamples", (int) total);
            methods.add(row);
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("hasResults", true);
        body.put("nativeSamples", nativeSamples);
        body.put("note", "Threads inside native code, mostly waiting on I/O, locks, the window system or the GPU; not CPU use");
        body.put("methods", methods);
        return body;
    }

    private static Map<String, Object> allocationsBody(JsonObject root) {
        long totalBytes = root.get("totalBytes").getAsLong();
        int top = root.get("top").getAsInt();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("hasResults", true);
        body.put("totalBytes", totalBytes);
        body.put("note", "JFR samples allocations by TLAB, so bytes are estimates");
        body.put("byClass", invoke(ALLOCATION_ROWS, null, totals(root.getAsJsonArray("byClass")), totalBytes, top, "className", true));
        body.put("byMethod", invoke(ALLOCATION_ROWS, null, totals(root.getAsJsonArray("bySite")), totalBytes, top, "method", false));
        return body;
    }

    private static Map<String, long[]> totals(JsonArray rows) {
        Map<String, long[]> totals = new HashMap<>();
        for (JsonElement element : rows) {
            JsonObject row = element.getAsJsonObject();
            totals.put(row.get("name").getAsString(), new long[]{row.get("bytes").getAsLong(), row.get("events").getAsLong()});
        }
        return totals;
    }

    private static Map<String, Object> locksBody(JsonObject root) {
        Map<String, long[]> waits = new HashMap<>();
        for (JsonElement element : root.getAsJsonArray("waits")) {
            JsonObject row = element.getAsJsonObject();
            waits.put(row.get("key").getAsString(), new long[]{row.get("total").getAsLong(), row.get("count").getAsLong(), row.get("max").getAsLong()});
        }
        int top = Math.max(0, root.get("top").getAsInt());
        String thread = root.get("thread").getAsString();
        List<Object> rows = new ArrayList<>();
        for (Object entry : (List<?>) invoke(ALLOCATIONS_SORTED, null, waits)) {
            if (rows.size() == top) {
                break;
            }
            Map.Entry<?, ?> pair = (Map.Entry<?, ?>) entry;
            String[] parts = (String[]) invoke(LOCK_PARTS, null, pair.getKey());
            if (!parts[0].contains(thread)) {
                continue;
            }
            long[] total = (long[]) pair.getValue();
            Map<String, Object> row = new LinkedHashMap<>();
            row.put("thread", parts[0]);
            row.put("lock", parts[1]);
            row.put("where", parts[2]);
            row.put("totalMs", round(total[0] / 1e6, 2));
            row.put("count", total[1]);
            row.put("maxMs", round(total[2] / 1e6, 2));
            rows.add(row);
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("hasResults", true);
        body.put("note", "Waits of 1 ms or more to park or enter a monitor; idle pool threads park too, so filter with ?thread=");
        body.put("waits", rows);
        return body;
    }

    private static Map<String, Object> exactBody(JsonObject root) {
        List<Object> methods = new ArrayList<>();
        for (JsonElement element : root.getAsJsonArray("rows")) {
            JsonObject row = element.getAsJsonObject();
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("label", row.get("label").getAsString());
            entry.put("calls", row.get("calls").getAsLong());
            entry.put("totalMs", round(row.get("totalMs").getAsDouble(), 3));
            entry.put("avgMs", round(row.get("avgMs").getAsDouble(), 6));
            entry.put("minMs", round(row.get("minMs").getAsDouble(), 6));
            entry.put("maxMs", round(row.get("maxMs").getAsDouble(), 6));
            methods.add(entry);
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("timestamp", root.get("timestamp").getAsLong());
        body.put("enabled", root.get("enabled").getAsBoolean());
        body.put("methods", methods);
        return body;
    }

    private static Map<String, Object> methodBody(JsonObject root) {
        Object node = newInstance(CALL_TREE_NODE,
                root.get("key").getAsString(),
                root.get("className").getAsString(),
                root.get("methodName").getAsString(),
                root.get("packageName").getAsString());
        for (long i = 0; i < root.get("self").getAsLong(); i++) {
            invoke(ADD_SELF, node);
        }
        for (long i = 0; i < root.get("nodeTotal").getAsLong(); i++) {
            invoke(ADD_TOTAL, node);
        }
        for (JsonElement element : root.getAsJsonArray("callers")) {
            JsonArray pair = element.getAsJsonArray();
            for (long i = 0; i < pair.get(1).getAsLong(); i++) {
                invoke(ADD_CALLER, node, pair.get(0).getAsString());
            }
        }
        for (JsonElement element : root.getAsJsonArray("callees")) {
            JsonArray pair = element.getAsJsonArray();
            for (long i = 0; i < pair.get(1).getAsLong(); i++) {
                invoke(ADD_CALLEE, node, pair.get(0).getAsString());
            }
        }
        int totalSamples = root.get("totalSamples").getAsInt();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("found", true);
        body.put("method", invokeOn(node, "getMethodKey"));
        body.put("className", invokeOn(node, "getClassName"));
        body.put("methodName", invokeOn(node, "getMethodName"));
        body.put("selfSamples", invokeOn(node, "getSelfSamples"));
        body.put("totalSamples", invokeOn(node, "getTotalSamples"));
        body.put("selfPercent", round((Double) invokeOn(node, "getSelfPercent", totalSamples), 2));
        body.put("totalPercent", round((Double) invokeOn(node, "getTotalPercent", totalSamples), 2));
        body.put("callers", pairMaps(invokeOn(node, "getCallersSorted")));
        body.put("callees", pairMaps(invokeOn(node, "getCalleesSorted")));
        return body;
    }

    private static List<Object> pairMaps(Object entries) {
        List<Object> out = new ArrayList<>();
        for (Object entry : (List<?>) entries) {
            Map.Entry<?, ?> pair = (Map.Entry<?, ?>) entry;
            Map<String, Object> row = new LinkedHashMap<>();
            row.put("method", pair.getKey());
            row.put("count", pair.getValue());
            out.add(row);
        }
        return out;
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> summary(Object results) {
        return (Map<String, Object>) invoke(RECORDING_SUMMARY, serverInstance(), results);
    }

    private static Object serverInstance() {
        try {
            return Class.forName("com.tonic.services.profiler.server.ProfilerServer").getMethod("getInstance").invoke(null);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static double round(double value, int places) {
        return (Double) invoke(ROUND, null, value, places);
    }

    private static double percent(long part, long total) {
        return (Double) invoke(PERCENT, null, part, total);
    }

    private static List<?> limit(List<?> list, int top) {
        return list.subList(0, Math.max(0, Math.min(top, list.size())));
    }

    private static Object invoke(Method method, Object target, Object... arguments) {
        try {
            return method.invoke(target, arguments);
        } catch (InvocationTargetException e) {
            Throwable cause = e.getCause();
            if (cause instanceof RuntimeException) {
                throw (RuntimeException) cause;
            }
            if (cause instanceof Error) {
                throw (Error) cause;
            }
            throw new IllegalStateException(cause);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static Object newInstance(Constructor<?> constructor, Object... arguments) {
        try {
            return constructor.newInstance(arguments);
        } catch (InvocationTargetException e) {
            Throwable cause = e.getCause();
            if (cause instanceof RuntimeException) {
                throw (RuntimeException) cause;
            }
            if (cause instanceof Error) {
                throw (Error) cause;
            }
            throw new IllegalStateException(cause);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static Object invokeOn(Object target, String method, Object... arguments) {
        try {
            Class<?>[] types = new Class<?>[arguments.length];
            for (int i = 0; i < arguments.length; i++) {
                types[i] = arguments[i] instanceof Integer ? int.class : long.class;
            }
            return target.getClass().getMethod(method, types).invoke(target, arguments);
        } catch (InvocationTargetException e) {
            Throwable cause = e.getCause();
            if (cause instanceof RuntimeException) {
                throw (RuntimeException) cause;
            }
            if (cause instanceof Error) {
                throw (Error) cause;
            }
            throw new IllegalStateException(cause);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static Object field(Object target, String name) {
        try {
            return target.getClass().getField(name).get(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

}
