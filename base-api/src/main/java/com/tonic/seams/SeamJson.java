package com.tonic.seams;

import java.util.List;
import java.util.Map;

/**
 * Deterministic compact ASCII JSON writer for ADR-018 seams.
 * Keys keep insertion order, no whitespace, doubles serialized as raw bits
 * under `*Bits` keys, strings escape quotes, backslashes, and non-printable/non-ASCII
 * code units as four-hex-digit unicode escapes.
 */
public final class SeamJson {
    private SeamJson() {
    }

    public static String escapeString(String s) {
        if (s == null) {
            return "null";
        }
        StringBuilder sb = new StringBuilder(s.length() + 2);
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '"') {
                sb.append("\\\"");
            } else if (c == '\\') {
                sb.append("\\\\");
            } else if (c < 0x20 || c > 0x7E) {
                sb.append(String.format("\\u%04x", (int) c));
            } else {
                sb.append(c);
            }
        }
        sb.append('"');
        return sb.toString();
    }

    public static String errorObject(Throwable t) {
        if (t == null) {
            return "null";
        }
        return "{\"class\":" + escapeString(t.getClass().getName())
                + ",\"message\":" + escapeString(t.getMessage()) + "}";
    }

    public static String toJson(Object value) {
        StringBuilder sb = new StringBuilder();
        writeValue(sb, value);
        return sb.toString();
    }

    private static void writeValue(StringBuilder sb, Object value) {
        if (value == null) {
            sb.append("null");
        } else if (value instanceof String) {
            sb.append(escapeString((String) value));
        } else if (value instanceof Boolean || value instanceof Integer || value instanceof Long) {
            sb.append(value);
        } else if (value instanceof Double) {
            sb.append(Double.doubleToRawLongBits((Double) value));
        } else if (value instanceof Throwable) {
            sb.append(errorObject((Throwable) value));
        } else if (value instanceof int[]) {
            int[] arr = (int[]) value;
            sb.append('[');
            for (int i = 0; i < arr.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(arr[i]);
            }
            sb.append(']');
        } else if (value instanceof long[]) {
            long[] arr = (long[]) value;
            sb.append('[');
            for (int i = 0; i < arr.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(arr[i]);
            }
            sb.append(']');
        } else if (value instanceof boolean[]) {
            boolean[] arr = (boolean[]) value;
            sb.append('[');
            for (int i = 0; i < arr.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(arr[i]);
            }
            sb.append(']');
        } else if (value instanceof String[]) {
            String[] arr = (String[]) value;
            sb.append('[');
            for (int i = 0; i < arr.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(escapeString(arr[i]));
            }
            sb.append(']');
        } else if (value instanceof List<?>) {
            List<?> list = (List<?>) value;
            sb.append('[');
            for (int i = 0; i < list.size(); i++) {
                if (i > 0) sb.append(',');
                writeValue(sb, list.get(i));
            }
            sb.append(']');
        } else if (value instanceof Map<?, ?>) {
            Map<?, ?> map = (Map<?, ?>) value;
            sb.append('{');
            boolean first = true;
            for (Map.Entry<?, ?> entry : map.entrySet()) {
                if (!first) sb.append(',');
                first = false;
                sb.append(escapeString(String.valueOf(entry.getKey())));
                sb.append(':');
                writeValue(sb, entry.getValue());
            }
            sb.append('}');
        } else {
            sb.append(escapeString(String.valueOf(value)));
        }
    }
}
