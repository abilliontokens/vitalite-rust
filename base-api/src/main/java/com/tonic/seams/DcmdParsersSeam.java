package com.tonic.seams;

import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Seam for the dcmd-parsers unit: {@code CodeList.parse}, {@code CodeCache.parse} and
 * {@code VmFlags.parse} reached by reflection (their result types are not bridgeable
 * signatures for the recorder), serialised as one compact JSON document each with the
 * parsed objects' fields in declaration order.
 */
public final class DcmdParsersSeam {
    private static final Method CODE_LIST_PARSE;
    private static final Method CODE_CACHE_PARSE;
    private static final Method VM_FLAGS_PARSE;

    static {
        try {
            CODE_LIST_PARSE = Class.forName("com.tonic.services.profiler.jit.CodeList").getMethod("parse", String.class);
            CODE_CACHE_PARSE = Class.forName("com.tonic.services.profiler.jit.CodeCache").getMethod("parse", String.class);
            VM_FLAGS_PARSE = Class.forName("com.tonic.services.profiler.jvm.VmFlags").getMethod("parse", String.class);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private DcmdParsersSeam() {
    }

    public static String codeList(String output) {
        List<Object> methods = new ArrayList<>();
        for (Object method : (List<?>) invoke(CODE_LIST_PARSE, output)) {
            Class<?> type = method.getClass();
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("compileId", intField(field(type, "compileId"), method));
            entry.put("tier", intField(field(type, "tier"), method));
            entry.put("state", intField(field(type, "state"), method));
            entry.put("name", stringField(field(type, "name"), method));
            entry.put("signature", stringField(field(type, "signature"), method));
            entry.put("codeSize", longField(field(type, "codeSize"), method));
            methods.add(entry);
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("methods", methods);
        return SeamJson.toJson(out);
    }

    public static String codeCache(String output) {
        Object cache = invoke(CODE_CACHE_PARSE, output);
        Class<?> type = cache.getClass();
        List<Object> segments = new ArrayList<>();
        for (Object segment : listField(field(type, "segments"), cache)) {
            Class<?> segmentType = segment.getClass();
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("name", stringField(field(segmentType, "name"), segment));
            entry.put("sizeKb", longField(field(segmentType, "sizeKb"), segment));
            entry.put("usedKb", longField(field(segmentType, "usedKb"), segment));
            entry.put("maxUsedKb", longField(field(segmentType, "maxUsedKb"), segment));
            entry.put("freeKb", longField(field(segmentType, "freeKb"), segment));
            segments.add(entry);
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("segments", segments);
        out.put("blobs", intField(field(type, "blobs"), cache));
        out.put("nmethods", intField(field(type, "nmethods"), cache));
        out.put("adapters", intField(field(type, "adapters"), cache));
        out.put("compilation", stringField(field(type, "compilation"), cache));
        return SeamJson.toJson(out);
    }

    public static String vmFlags(String output) {
        List<Object> flags = new ArrayList<>();
        for (Object flag : (List<?>) invoke(VM_FLAGS_PARSE, output)) {
            Class<?> type = flag.getClass();
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("type", stringField(field(type, "type"), flag));
            entry.put("name", stringField(field(type, "name"), flag));
            entry.put("value", stringField(field(type, "value"), flag));
            entry.put("kinds", stringField(field(type, "kinds"), flag));
            entry.put("origin", stringField(field(type, "origin"), flag));
            flags.add(entry);
        }
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("flags", flags);
        return SeamJson.toJson(out);
    }

    private static Object invoke(Method method, Object... arguments) {
        try {
            return method.invoke(null, arguments);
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

    private static Field field(Class<?> type, String name) {
        try {
            return type.getField(name);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static int intField(Field field, Object target) {
        try {
            return field.getInt(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static long longField(Field field, Object target) {
        try {
            return field.getLong(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String stringField(Field field, Object target) {
        try {
            return (String) field.get(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    @SuppressWarnings("unchecked")
    private static List<Object> listField(Field field, Object target) {
        try {
            return (List<Object>) field.get(target);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }
}
