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

    public static boolean isStrictJson(String s) {
        if (s == null || s.isEmpty()) {
            return false;
        }
        int[] pos = new int[]{0};
        if (!skipWsAndParse(s, pos)) {
            return false;
        }
        skipWs(s, pos);
        return pos[0] == s.length();
    }

    private static void skipWs(String s, int[] p) {
        while (p[0] < s.length()) {
            char c = s.charAt(p[0]);
            if (c == ' ' || c == '\t' || c == '\n' || c == '\r') {
                p[0]++;
            } else {
                break;
            }
        }
    }

    private static boolean skipWsAndParse(String s, int[] p) {
        skipWs(s, p);
        if (p[0] >= s.length()) return false;
        char c = s.charAt(p[0]);
        if (c == '{') return parseObj(s, p);
        if (c == '[') return parseArr(s, p);
        if (c == '"') return parseStr(s, p);
        if (c == 't') return matchLit(s, p, "true");
        if (c == 'f') return matchLit(s, p, "false");
        if (c == 'n') return matchLit(s, p, "null");
        if (c == '-' || (c >= '0' && c <= '9')) return parseNum(s, p);
        return false;
    }

    private static boolean matchLit(String s, int[] p, String lit) {
        if (!s.startsWith(lit, p[0])) return false;
        p[0] += lit.length();
        return true;
    }

    private static boolean parseObj(String s, int[] p) {
        p[0]++;
        skipWs(s, p);
        if (p[0] < s.length() && s.charAt(p[0]) == '}') { p[0]++; return true; }
        while (true) {
            skipWs(s, p);
            if (p[0] >= s.length() || s.charAt(p[0]) != '"' || !parseStr(s, p)) return false;
            skipWs(s, p);
            if (p[0] >= s.length() || s.charAt(p[0]) != ':') return false;
            p[0]++;
            if (!skipWsAndParse(s, p)) return false;
            skipWs(s, p);
            if (p[0] >= s.length()) return false;
            char ch = s.charAt(p[0]++);
            if (ch == '}') return true;
            if (ch != ',') return false;
        }
    }

    private static boolean parseArr(String s, int[] p) {
        p[0]++;
        skipWs(s, p);
        if (p[0] < s.length() && s.charAt(p[0]) == ']') { p[0]++; return true; }
        while (true) {
            if (!skipWsAndParse(s, p)) return false;
            skipWs(s, p);
            if (p[0] >= s.length()) return false;
            char ch = s.charAt(p[0]++);
            if (ch == ']') return true;
            if (ch != ',') return false;
        }
    }

    private static boolean parseStr(String s, int[] p) {
        p[0]++;
        while (p[0] < s.length()) {
            char c = s.charAt(p[0]++);
            if (c == '"') return true;
            if (c < 0x20) return false;
            if (c == '\\') {
                if (p[0] >= s.length()) return false;
                char e = s.charAt(p[0]++);
                if ("\"\\/bfnrt".indexOf(e) >= 0) continue;
                if (e == 'u') {
                    if (p[0] + 4 > s.length()) return false;
                    for (int i = 0; i < 4; i++) {
                        char h = s.charAt(p[0]++);
                        boolean hex = (h >= '0' && h <= '9') || (h >= 'a' && h <= 'f') || (h >= 'A' && h <= 'F');
                        if (!hex) return false;
                    }
                    continue;
                }
                return false;
            }
        }
        return false;
    }

    private static boolean parseNum(String s, int[] p) {
        if (p[0] < s.length() && s.charAt(p[0]) == '-') p[0]++;
        if (p[0] >= s.length()) return false;
        char c = s.charAt(p[0]);
        if (c == '0') {
            p[0]++;
        } else if (c >= '1' && c <= '9') {
            while (p[0] < s.length() && s.charAt(p[0]) >= '0' && s.charAt(p[0]) <= '9') p[0]++;
        } else {
            return false;
        }
        if (p[0] < s.length() && s.charAt(p[0]) == '.') {
            p[0]++;
            int start = p[0];
            while (p[0] < s.length() && s.charAt(p[0]) >= '0' && s.charAt(p[0]) <= '9') p[0]++;
            if (p[0] == start) return false;
        }
        if (p[0] < s.length() && (s.charAt(p[0]) == 'e' || s.charAt(p[0]) == 'E')) {
            p[0]++;
            if (p[0] < s.length() && (s.charAt(p[0]) == '+' || s.charAt(p[0]) == '-')) p[0]++;
            int start = p[0];
            while (p[0] < s.length() && s.charAt(p[0]) >= '0' && s.charAt(p[0]) <= '9') p[0]++;
            if (p[0] == start) return false;
        }
        return true;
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
