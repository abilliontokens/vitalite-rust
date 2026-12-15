package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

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
        Predicate<String> include;
        if ("PACKAGE".equals(mode)) {
            include = cls -> filter.isEmpty() || cls.startsWith(filter);
        } else if ("CLASS".equals(mode)) {
            include = cls -> filter.isEmpty() || cls.equals(filter);
        } else {
            include = cls -> true;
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

    private static List<Object> methodStatsList(Object stats) {
        List<Object> out = new ArrayList<>();
        for (Object method : (List<?>) stats) {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("key", stringField(method, "methodKey"));
            entry.put("self", intGetter(method, "getSelfSamples"));
            entry.put("total", intGetter(method, "getTotalSamples"));
            out.add(entry);
        }
        out.sort((a, b) -> {
            Map<?, ?> ma = (Map<?, ?>) a;
            Map<?, ?> mb = (Map<?, ?>) b;
            int bySelf = Integer.compare((Integer) mb.get("self"), (Integer) ma.get("self"));
            return bySelf != 0 ? bySelf : ((String) ma.get("key")).compareTo((String) mb.get("key"));
        });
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
        List<Object> childNodes = new ArrayList<>((List<?>) invokeOn(node, "getChildren"));
        childNodes.sort((a, b) -> ((String) invokeOn(a, "getMethodKey")).compareTo((String) invokeOn(b, "getMethodKey")));
        List<Object> children = new ArrayList<>();
        for (Object child : childNodes) {
            children.add(callTreeNode(child));
        }
        out.put("children", children);
        return out;
    }

    private static List<Object> methodNodes(Object nodes) {
        List<Object> nodeList = new ArrayList<>(((Map<?, ?>) nodes).values());
        nodeList.sort((a, b) -> ((String) invokeOn(a, "getMethodKey")).compareTo((String) invokeOn(b, "getMethodKey")));
        List<Object> out = new ArrayList<>();
        for (Object node : nodeList) {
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
        out.sort((a, b) -> {
            List<?> ra = (List<?>) a;
            List<?> rb = (List<?>) b;
            int byCount = Integer.compare((Integer) rb.get(1), (Integer) ra.get(1));
            return byCount != 0 ? byCount : ((String) ra.get(0)).compareTo((String) rb.get(0));
        });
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
        waits.sort((a, b) -> {
            List<?> ra = (List<?>) a;
            List<?> rb = (List<?>) b;
            int byTotal = Long.compare((Long) rb.get(1), (Long) ra.get(1));
            return byTotal != 0 ? byTotal : ((String) ra.get(0)).compareTo((String) rb.get(0));
        });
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
        out.sort((a, b) -> {
            List<?> ra = (List<?>) a;
            List<?> rb = (List<?>) b;
            int byBytes = Long.compare((Long) rb.get(1), (Long) ra.get(1));
            return byBytes != 0 ? byBytes : ((String) ra.get(0)).compareTo((String) rb.get(0));
        });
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
