package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.services.profiler.heap.HeapSnapshot;

import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Seam for the heap-diff unit. {@code HeapSnapshot.parse} and {@code HeapDiff.diffOf} are
 * reached by reflection (the classes and their nested {@code ClassCount}/{@code Row} types
 * are not bridgeable signatures for the recorder); {@code HeapSnapshot.readable} is called
 * directly. The snapshot and diff JSON shapes are the seam's own, in declaration order.
 */
public final class HeapSeam {
    private static final Method PARSE;
    private static final Method DIFF_OF;
    private static final Constructor<?> CLASS_COUNT;
    private static final Field TIME;
    private static final Field TOTAL_INSTANCES;
    private static final Field TOTAL_BYTES;
    private static final Field CLASSES;
    private static final Field COUNT_NAME;
    private static final Field COUNT_MODULE;
    private static final Field COUNT_INSTANCES;
    private static final Field COUNT_BYTES;

    static {
        try {
            Class<?> snapshotClass = Class.forName("com.tonic.services.profiler.heap.HeapSnapshot");
            Class<?> countClass = Class.forName("com.tonic.services.profiler.heap.HeapSnapshot$ClassCount");
            Class<?> diffClass = Class.forName("com.tonic.services.profiler.heap.HeapDiff");
            PARSE = snapshotClass.getMethod("parse", String.class, long.class);
            DIFF_OF = diffClass.getMethod("diffOf", List.class, List.class);
            CLASS_COUNT = countClass.getConstructor(String.class, String.class, long.class, long.class);
            TIME = snapshotClass.getField("time");
            TOTAL_INSTANCES = snapshotClass.getField("totalInstances");
            TOTAL_BYTES = snapshotClass.getField("totalBytes");
            CLASSES = snapshotClass.getField("classes");
            COUNT_NAME = countClass.getField("name");
            COUNT_MODULE = countClass.getField("module");
            COUNT_INSTANCES = countClass.getField("instances");
            COUNT_BYTES = countClass.getField("bytes");
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException(e);
        }
    }

    private HeapSeam() {
    }

    public static String parseScenario(String text, long timeMs) {
        Object snapshot = invoke(PARSE, null, text, timeMs);
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("time", longField(TIME, snapshot));
        out.put("totalInstances", longField(TOTAL_INSTANCES, snapshot));
        out.put("totalBytes", longField(TOTAL_BYTES, snapshot));
        List<Object> classes = new ArrayList<>();
        for (Object count : listField(CLASSES, snapshot)) {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("name", stringField(COUNT_NAME, count));
            entry.put("module", stringField(COUNT_MODULE, count));
            entry.put("instances", longField(COUNT_INSTANCES, count));
            entry.put("bytes", longField(COUNT_BYTES, count));
            classes.add(entry);
        }
        out.put("classes", classes);
        return SeamJson.toJson(out);
    }

    public static String diffScenario(String beforeJsonOrNull, String afterJson) {
        List<Object> before = beforeJsonOrNull == null || beforeJsonOrNull.isEmpty() ? null : classesOf(beforeJsonOrNull);
        List<Object> after = classesOf(afterJson);
        List<?> rows = (List<?>) invoke(DIFF_OF, null, before, after);
        Map<String, Object> out = new LinkedHashMap<>();
        List<Object> entries = new ArrayList<>();
        for (Object row : rows) {
            Class<?> rowClass = row.getClass();
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("name", stringField(field(rowClass, "name"), row));
            entry.put("module", stringField(field(rowClass, "module"), row));
            entry.put("instancesBefore", longField(field(rowClass, "instancesBefore"), row));
            entry.put("instancesAfter", longField(field(rowClass, "instancesAfter"), row));
            entry.put("bytesBefore", longField(field(rowClass, "bytesBefore"), row));
            entry.put("bytesAfter", longField(field(rowClass, "bytesAfter"), row));
            entries.add(entry);
        }
        out.put("rows", entries);
        return SeamJson.toJson(out);
    }

    public static String readableClassName(String jvmName) {
        return HeapSnapshot.readable(jvmName);
    }

    private static List<Object> classesOf(String json) {
        JsonArray array = JsonParser.parseString(json).getAsJsonObject().getAsJsonArray("classes");
        List<Object> classes = new ArrayList<>();
        for (JsonElement element : array) {
            JsonObject entry = element.getAsJsonObject();
            classes.add(newInstance(CLASS_COUNT,
                    entry.get("name").getAsString(),
                    entry.get("module").getAsString(),
                    entry.get("instances").getAsLong(),
                    entry.get("bytes").getAsLong()));
        }
        return classes;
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

    private static Field field(Class<?> type, String name) {
        try {
            return type.getField(name);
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
