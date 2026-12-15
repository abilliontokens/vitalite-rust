package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeProfiler;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Predicate;

/**
 * Seam for the stack-analyzer unit: builds {@code StackAnalyzer.Frame} lists from the
 * scenario JSON, drives the real analyzer (reached by reflection; its result types are
 * not bridgeable signatures for the recorder), and serialises {@code MethodTimingResults}
 * as one compact JSON document. Children keep their Java iteration order (flame lists are
 * insertion-ordered; call-tree children and the sorted views come from the real
 * {@code HashMap}-backed getters, whose tie order is the documented deviation).
 */
public final class StackAnalyzerSeam {
    private static final Constructor<?> ANALYZER;
    private static final Constructor<?> FRAME;
    private static final Method ADD_CPU;
    private static final Method ADD_NATIVE;
    private static final Method ADD_ALLOCATION;
    private static final Method ADD_LOCK_WAIT;
    private static final Method RESULTS;
    private static final Method ALLOCATIONS_SORTED;

    static {
        try {
            Class<?> analyzerClass = Class.forName("com.tonic.services.profiler.recording.StackAnalyzer");
            Class<?> frameClass = Class.forName("com.tonic.services.profiler.recording.StackAnalyzer$Frame");
            Class<?> resultsClass = Class.forName("com.tonic.services.profiler.recording.MethodTimingResults");
            ANALYZER = analyzerClass.getConstructor(Predicate.class);
            FRAME = frameClass.getConstructor(String.class, String.class);
            ADD_CPU = analyzerClass.getMethod("addCpuSample", List.class, boolean.class);
            ADD_NATIVE = analyzerClass.getMethod("addNativeSample", List.class);
            ADD_ALLOCATION = analyzerClass.getMethod("addAllocation", String.class, long.class, List.class);
            ADD_LOCK_WAIT = analyzerClass.getMethod("addLockWait", String.class, String.class, long.class, List.class);
            RESULTS = analyzerClass.getMethod("results", int.class, long.class, long.class, boolean.class, boolean.class);
            ALLOCATIONS_SORTED = Class.forName("com.tonic.services.profiler.recording.MethodTimingResults$Allocations").getMethod("sorted", Map.class);
            resultsClass.getField("totalSamples");
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private StackAnalyzerSeam() {
    }

    public static String scenario(String scenarioJson) {
        JsonObject root = JsonParser.parseString(scenarioJson).getAsJsonObject();
        String mode = root.get("filterMode").getAsString();
        String filter = root.get("filter").getAsString();
        if (NativeBridge.use("stack-analyzer")) {
            return scenarioNative(root);
        }
        Predicate<String> include;
        try {
            Class<?> recorderClass = Class.forName("com.tonic.services.profiler.recording.JFRMethodRecorder");
            Class<?> modeClass = Class.forName("com.tonic.services.profiler.recording.JFRMethodRecorder$FilterMode");
            Object recorder = recorderClass.getConstructor().newInstance();
            recorderClass.getMethod("setFilterMode", modeClass).invoke(recorder, modeClass.getField(mode).get(null));
            recorderClass.getMethod("setPackageFilter", String.class).invoke(recorder, filter);
            recorderClass.getMethod("setClassFilter", String.class).invoke(recorder, filter);
            Method matchesFilter = recorderClass.getDeclaredMethod("matchesFilter", String.class);
            matchesFilter.setAccessible(true);
            include = cls -> {
                try {
                    return (Boolean) matchesFilter.invoke(recorder, cls);
                } catch (ReflectiveOperationException e) {
                    throw new IllegalStateException(e);
                }
            };
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
        List<Object> pool = new ArrayList<>();
        for (JsonElement element : root.getAsJsonArray("framesPool")) {
            JsonArray pair = element.getAsJsonArray();
            pool.add(newInstance(FRAME, pair.get(0).getAsString(), pair.get(1).getAsString()));
        }
        Object analyzer = newInstance(ANALYZER, include);
        for (JsonElement element : root.getAsJsonArray("events")) {
            JsonObject event = element.getAsJsonObject();
            List<Object> frames = new ArrayList<>();
            for (JsonElement index : event.getAsJsonArray("f")) {
                frames.add(pool.get(index.getAsInt()));
            }
            int kind = event.get("k").getAsInt();
            if (kind == 0) {
                invoke(ADD_CPU, analyzer, frames, event.has("t") && event.get("t").getAsBoolean());
            } else if (kind == 1) {
                invoke(ADD_NATIVE, analyzer, frames);
            } else if (kind == 2) {
                invoke(ADD_ALLOCATION, analyzer, event.get("o").getAsString(), event.get("b").getAsLong(), frames);
            } else {
                invoke(ADD_LOCK_WAIT, analyzer, event.get("th").getAsString(), event.get("l").getAsString(), event.get("n").getAsLong(), frames);
            }
        }
        Object results = invoke(RESULTS, analyzer,
                root.get("samplePeriodMs").getAsInt(),
                root.get("startMs").getAsLong(),
                root.get("endMs").getAsLong(),
                root.get("allocationsRecorded").getAsBoolean(),
                root.get("locksRecorded").getAsBoolean());
        return serializeResults(results);
    }

    private static String serializeResults(Object results) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("totalSamples", intField(results, "totalSamples"));
        out.put("truncatedSamples", intField(results, "truncatedSamples"));
        out.put("nativeSamples", intField(results, "nativeSamples"));
        out.put("samplePeriodMs", intField(results, "samplePeriodMs"));
        out.put("start", longField(results, "recordingStartTime"));
        out.put("end", longField(results, "recordingEndTime"));
        out.put("methods", methodStatsList(invokeOn(results, "getAllMethodsBySelfTime")));
        out.put("nativeMethods", methodStatsList(invokeOn(results, "getNativeMethodsBySelfTime")));
        out.put("flame", flameNode(field(results, "flameGraphRoot")));
        out.put("callTree", callTreeNode(field(results, "callTreeRoot")));
        out.put("callersTree", callTreeNode(field(results, "callersRoot")));
        out.put("methodNodes", methodNodes(field(results, "methodNodes")));
        out.put("allocations", allocations(field(results, "allocations")));
        out.put("lockWaits", lockWaits(field(results, "lockWaits")));
        return SeamJson.toJson(out);
    }

    private static String scenarioNative(JsonObject root) {
        JsonArray pool = root.getAsJsonArray("framesPool");
        List<Integer> kinds = new ArrayList<>();
        List<Boolean> truncated = new ArrayList<>();
        List<String> objectClasses = new ArrayList<>();
        List<Long> values = new ArrayList<>();
        List<String> threads = new ArrayList<>();
        List<String> locks = new ArrayList<>();
        List<Integer> frameStarts = new ArrayList<>();
        List<String> frameClasses = new ArrayList<>();
        List<String> frameMethods = new ArrayList<>();
        frameStarts.add(0);
        for (JsonElement element : root.getAsJsonArray("events")) {
            JsonObject event = element.getAsJsonObject();
            for (JsonElement index : event.getAsJsonArray("f")) {
                JsonArray pair = pool.get(index.getAsInt()).getAsJsonArray();
                frameClasses.add(pair.get(0).getAsString());
                frameMethods.add(pair.get(1).getAsString());
            }
            frameStarts.add(frameClasses.size());
            int kind = event.get("k").getAsInt();
            kinds.add(kind);
            truncated.add(kind == 0 && event.has("t") && event.get("t").getAsBoolean());
            objectClasses.add(kind == 2 ? event.get("o").getAsString() : null);
            values.add(kind == 2 ? event.get("b").getAsLong() : kind == 3 ? event.get("n").getAsLong() : 0L);
            threads.add(kind == 3 ? event.get("th").getAsString() : null);
            locks.add(kind == 3 ? event.get("l").getAsString() : null);
        }
        String mode = root.get("filterMode").getAsString();
        int filterMode;
        switch (mode) {
            case "ALL":
                filterMode = 0;
                break;
            case "PACKAGE":
                filterMode = 1;
                break;
            case "CLASS":
                filterMode = 2;
                break;
            default:
                throw new IllegalStateException(new NoSuchFieldException(mode));
        }
        String json = NativeProfiler.analyzeAll(intArray(kinds), boolArray(truncated), objectClasses.toArray(new String[0]),
                longArray(values), threads.toArray(new String[0]), locks.toArray(new String[0]), intArray(frameStarts),
                frameClasses.toArray(new String[0]), frameMethods.toArray(new String[0]), filterMode,
                root.get("filter").getAsString().trim(), root.get("samplePeriodMs").getAsInt(), root.get("startMs").getAsLong(),
                root.get("endMs").getAsLong(), root.get("allocationsRecorded").getAsBoolean(), root.get("locksRecorded").getAsBoolean());
        Method rebuild;
        try {
            rebuild = Class.forName("com.tonic.services.profiler.recording.JFRMethodRecorder").getDeclaredMethod("rebuildNativeResults", String.class);
            rebuild.setAccessible(true);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
        return serializeResults(invoke(rebuild, null, json));
    }

    private static int[] intArray(List<Integer> values) {
        int[] out = new int[values.size()];
        for (int index = 0; index < out.length; index++) {
            out[index] = values.get(index);
        }
        return out;
    }

    private static boolean[] boolArray(List<Boolean> values) {
        boolean[] out = new boolean[values.size()];
        for (int index = 0; index < out.length; index++) {
            out[index] = values.get(index);
        }
        return out;
    }

    private static long[] longArray(List<Long> values) {
        long[] out = new long[values.size()];
        for (int index = 0; index < out.length; index++) {
            out[index] = values.get(index);
        }
        return out;
    }

    private static List<Object> methodStatsList(Object stats) {
        List<Object> out = new ArrayList<>();
        for (Object method : (List<?>) stats) {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("key", stringField(method, "methodKey"));
            entry.put("self", intGetter(method, "getSelfSamples"));
            entry.put("total", intGetter(method, "getTotalSamples"));
            out.add(entry);
        }
        return out;
    }

    private static Map<String, Object> flameNode(Object node) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("method", invokeOn(node, "getMethodName"));
        out.put("className", invokeOn(node, "getClassName"));
        out.put("package", invokeOn(node, "getPackageName"));
        out.put("samples", longGetter(node, "getSamples"));
        List<Object> children = new ArrayList<>();
        for (Object child : (List<?>) invokeOn(node, "getChildren")) {
            children.add(flameNode(child));
        }
        out.put("children", children);
        return out;
    }

    private static Map<String, Object> callTreeNode(Object node) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("method", invokeOn(node, "getMethodName"));
        out.put("className", invokeOn(node, "getClassName"));
        out.put("package", invokeOn(node, "getPackageName"));
        out.put("total", intGetter(node, "getTotalSamples"));
        out.put("self", intGetter(node, "getSelfSamples"));
        List<Object> children = new ArrayList<>();
        for (Object child : (List<?>) invokeOn(node, "getChildren")) {
            children.add(callTreeNode(child));
        }
        out.put("children", children);
        return out;
    }

    private static List<Object> methodNodes(Object nodes) {
        List<Object> out = new ArrayList<>();
        for (Object node : ((Map<?, ?>) nodes).values()) {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("key", invokeOn(node, "getMethodKey"));
            entry.put("className", invokeOn(node, "getClassName"));
            entry.put("methodName", invokeOn(node, "getMethodName"));
            entry.put("packageName", invokeOn(node, "getPackageName"));
            entry.put("self", intGetter(node, "getSelfSamples"));
            entry.put("total", intGetter(node, "getTotalSamples"));
            entry.put("callers", pairs(invokeOn(node, "getCallersSorted")));
            entry.put("callees", pairs(invokeOn(node, "getCalleesSorted")));
            out.add(entry);
        }
        return out;
    }

    private static List<Object> pairs(Object entries) {
        List<Object> out = new ArrayList<>();
        for (Object entry : (List<?>) entries) {
            Map.Entry<?, ?> pair = (Map.Entry<?, ?>) entry;
            List<Object> row = new ArrayList<>();
            row.add(pair.getKey());
            row.add(pair.getValue());
            out.add(row);
        }
        return out;
    }

    private static Object allocations(Object allocations) {
        if (allocations == null) {
            return null;
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("totalBytes", longField(allocations, "totalBytes"));
        out.put("byClass", sortedRows(field(allocations, "byClass")));
        out.put("bySite", sortedRows(field(allocations, "bySite")));
        return out;
    }

    private static Object lockWaits(Object lockWaits) {
        if (lockWaits == null) {
            return null;
        }
        Map<String, Object> out = new LinkedHashMap<>();
        List<Object> waits = new ArrayList<>();
        for (Object entry : (List<?>) invoke(ALLOCATIONS_SORTED, null, field(lockWaits, "waits"))) {
            Map.Entry<?, ?> pair = (Map.Entry<?, ?>) entry;
            long[] total = (long[]) pair.getValue();
            List<Object> row = new ArrayList<>();
            row.add(pair.getKey());
            row.add(total[0]);
            row.add(total[1]);
            row.add(total[2]);
            waits.add(row);
        }
        out.put("waits", waits);
        return out;
    }

    private static List<Object> sortedRows(Object totals) {
        List<Object> out = new ArrayList<>();
        for (Object entry : (List<?>) invoke(ALLOCATIONS_SORTED, null, totals)) {
            Map.Entry<?, ?> pair = (Map.Entry<?, ?>) entry;
            long[] total = (long[]) pair.getValue();
            List<Object> row = new ArrayList<>();
            row.add(pair.getKey());
            row.add(total[0]);
            row.add(total[1]);
            out.add(row);
        }
        return out;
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

    private static Object invokeOn(Object target, String method) {
        try {
            return target.getClass().getMethod(method).invoke(target);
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

    private static int intField(Object target, String name) {
        try {
            return target.getClass().getField(name).getInt(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static long longField(Object target, String name) {
        try {
            return target.getClass().getField(name).getLong(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String stringField(Object target, String name) {
        try {
            return (String) target.getClass().getField(name).get(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static int intGetter(Object target, String method) {
        return (Integer) invokeOn(target, method);
    }

    private static long longGetter(Object target, String method) {
        return (Long) invokeOn(target, method);
    }
}
