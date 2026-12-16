package com.tonic.seams;

import com.google.gson.Gson;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.nativebridge.NativeBridge;

import java.io.BufferedReader;
import java.io.IOException;
import java.lang.reflect.Array;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Predicate;

/**
 * L2 facade replay and ADR-007 benchmark harness, and the comparison behind the replay tests
 * of the modules with a seam (ADR-019): {@link #replayNative} answers where {@code main} exits.
 * Run via JDK 11 single-file source launcher:
 *   java -Dvitalite.native.lib=<cdylib> -cp "<printAllDepCp>" \
 *        rust/tools/facade-replay/FacadeReplay.java rust/<unit-id>-rs <control|java|native|bench|shadow> [shadow.jsonl]
 */
public final class FacadeReplay {
    private static final Gson GSON = new Gson();

    private static final class ExportSpec {
        final String name;
        final Method method;
        final Class<?>[] paramTypes;
        final Class<?> returnType;

        ExportSpec(String name, Method method) {
            this.name = name;
            this.method = method;
            this.paramTypes = method.getParameterTypes();
            this.returnType = method.getReturnType();
        }
    }

    private static final class CaseRecord {
        final int line;
        final String fn;
        final Object[] args;
        final boolean expectError;
        final String expectedErrorType;
        final String expectedErrorMsg;
        final Object expectedOk;

        CaseRecord(int line, String fn, Object[] args, boolean expectError,
                   String expectedErrorType, String expectedErrorMsg, Object expectedOk) {
            this.line = line;
            this.fn = fn;
            this.args = args;
            this.expectError = expectError;
            this.expectedErrorType = expectedErrorType;
            this.expectedErrorMsg = expectedErrorMsg;
            this.expectedOk = expectedOk;
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length < 2) {
            System.err.println("Usage: FacadeReplay <crate-dir> <control|java|native|bench|shadow> [shadow.jsonl]");
            System.exit(2);
        }

        Path crateDir = Paths.get(args[0]);
        String mode = args[1];

        JsonObject meta = readManifest(crateDir);
        Settings settings = Settings.of(meta);
        String unitId = settings.unitId;
        boolean checkMessages = settings.checkMessages;
        double floatTol = settings.floatTol;

        Map<String, ExportSpec> exports = loadExports(meta);

        if ("shadow".equals(mode)) {
            if (args.length < 3) {
                System.err.println("shadow mode requires a JSONL input path");
                System.exit(2);
            }
            if (!NativeBridge.available()) {
                System.err.println("NativeBridge not available for shadow run");
                System.exit(1);
            }
            runShadow(unitId, exports, Paths.get(args[2]), checkMessages, floatTol);
            return;
        }

        List<CaseRecord> cases = loadCases(crateDir.resolve("cases.jsonl"), exports);

        switch (mode) {
            case "control":
                if (!NativeBridge.available()) {
                    System.err.println("NativeBridge not available for control run");
                    System.exit(1);
                }
                runReplay("control", unitId, exports, cases, checkMessages, floatTol);
                break;
            case "java":
                System.setProperty("vitalite.unit." + unitId, "java");
                runReplay("java", unitId, exports, cases, checkMessages, floatTol);
                break;
            case "native":
                System.clearProperty("vitalite.unit." + unitId);
                if (!NativeBridge.available() || !NativeBridge.use(unitId)) {
                    System.err.println("NativeBridge.use(" + unitId + ") is false in native mode");
                    System.exit(1);
                }
                runReplay("native", unitId, exports, cases, checkMessages, floatTol);
                break;
            case "bench":
                if (!NativeBridge.available()) {
                    System.err.println("NativeBridge not available for bench");
                    System.exit(1);
                }
                runBench(unitId, exports, cases, args.length >= 3 ? args[2] : null);
                break;
            default:
                System.err.println("Unknown mode: " + mode);
                System.exit(2);
        }
    }

    private static JsonObject readManifest(Path crateDir) throws IOException {
        return JsonParser.parseString(
                Files.readString(crateDir.resolve("rust-anything.json"), StandardCharsets.UTF_8)
        ).getAsJsonObject();
    }

    /** What a crate's manifest says of its unit and of how its recording is compared. */
    private static final class Settings {
        final String unitId;
        final boolean checkMessages;
        final double floatTol;

        Settings(String unitId, boolean checkMessages, double floatTol) {
            this.unitId = unitId;
            this.checkMessages = checkMessages;
            this.floatTol = floatTol;
        }

        static Settings of(JsonObject meta) {
            String crateName = meta.get("crate_name").getAsString();
            return new Settings(
                    crateName.endsWith("-rs") ? crateName.substring(0, crateName.length() - 3) : crateName,
                    meta.has("messages") && !meta.get("messages").isJsonNull()
                            && meta.get("messages").getAsBoolean(),
                    meta.has("float_tolerance") && !meta.get("float_tolerance").isJsonNull()
                            ? meta.get("float_tolerance").getAsDouble()
                            : 0.0);
        }
    }

    /**
     * What a replay found: how many cases matched, how many it compared, how many it left out as
     * answers this system cannot give, and the first mismatches as text.
     */
    public static final class ReplayResult {
        public final int matched;
        public final int total;
        public final int leftOut;
        public final List<String> failures;

        ReplayResult(int matched, int total, int leftOut, List<String> failures) {
            this.matched = matched;
            this.total = total;
            this.leftOut = leftOut;
            this.failures = failures;
        }

        public int mismatched() {
            return total - matched;
        }
    }

    /** A recorded case, for a test that leaves out answers that depend on the operating system. */
    public static final class Case {
        public final int line;
        public final String fn;
        public final Object[] args;
        /** The recorded answer as text: its {@code ok} when that is a string, else its error message. */
        public final String expected;

        Case(int line, String fn, Object[] args, String expected) {
            this.line = line;
            this.fn = fn;
            this.args = args;
            this.expected = expected;
        }
    }

    /**
     * The native mode for a test running in this JVM: every recorded case of the crate through
     * its seam, answering where {@code main} exits. The natives must be bound first
     * ({@code -Dvitalite.native.lib=<library>}).
     */
    public static ReplayResult replayNative(Path crateDir) throws Exception {
        return replayNative(crateDir, null);
    }

    /** The same, leaving out every recorded case {@code leftOut} names. */
    public static ReplayResult replayNative(Path crateDir, Predicate<Case> leftOut) throws Exception {
        JsonObject meta = readManifest(crateDir);
        Settings settings = Settings.of(meta);
        System.clearProperty("vitalite.unit." + settings.unitId);
        if (!NativeBridge.available() || !NativeBridge.use(settings.unitId)) {
            throw new IllegalStateException(
                    "NativeBridge.use(" + settings.unitId + ") is false: no natives are bound");
        }
        Map<String, ExportSpec> exports = loadExports(meta);
        return replay(exports, loadCases(crateDir.resolve("cases.jsonl"), exports),
                leftOut, settings.checkMessages, settings.floatTol);
    }

    private static Map<String, ExportSpec> loadExports(JsonObject meta) throws Exception {
        Map<String, ExportSpec> map = new HashMap<>();
        JsonArray arr = meta.getAsJsonArray("exports");
        for (JsonElement el : arr) {
            JsonObject exp = el.getAsJsonObject();
            String fnName = exp.get("name").getAsString();
            String proto = exp.get("prototype").getAsString();
            int paren = proto.indexOf('(');
            String beforeParen = proto.substring(0, paren);
            int lastDot = beforeParen.lastIndexOf('.');
            String className = beforeParen.substring(0, lastDot);
            String methodName = beforeParen.substring(lastDot + 1);

            JsonArray params = exp.getAsJsonArray("params");
            Class<?>[] paramTypes = new Class<?>[params.size()];
            for (int i = 0; i < params.size(); i++) {
                String nt = params.get(i).getAsJsonObject().get("native_type").getAsString();
                paramTypes[i] = resolveType(nt);
            }

            Class<?> cls = Class.forName(className);
            Method m = cls.getMethod(methodName, paramTypes);
            m.setAccessible(true);
            map.put(fnName, new ExportSpec(fnName, m));
        }
        return map;
    }

    private static Class<?> resolveType(String nativeType) throws ClassNotFoundException {
        switch (nativeType) {
            case "String": return String.class;
            case "int": return int.class;
            case "long": return long.class;
            case "double": return double.class;
            case "boolean": return boolean.class;
            case "byte": return byte.class;
            case "int[]": return int[].class;
            case "long[]": return long[].class;
            case "double[]": return double[].class;
            case "boolean[]": return boolean[].class;
            case "byte[]": return byte[].class;
            case "String[]": return String[].class;
            default:
                throw new ClassNotFoundException("Unsupported seam native_type: " + nativeType);
        }
    }

    private static List<CaseRecord> loadCases(Path path, Map<String, ExportSpec> exports) throws IOException {
        List<CaseRecord> list = new ArrayList<>();
        try (BufferedReader br = Files.newBufferedReader(path, StandardCharsets.UTF_8)) {
            String line;
            int lineNo = 0;
            while ((line = br.readLine()) != null) {
                lineNo++;
                if (line.isBlank()) continue;
                JsonObject obj = JsonParser.parseString(line).getAsJsonObject();
                String fn = obj.get("fn").getAsString();
                ExportSpec spec = exports.get(fn);
                if (spec == null) {
                    throw new IllegalStateException("Unknown export " + fn + " on line " + lineNo);
                }
                JsonArray rawArgs = obj.getAsJsonArray("args");
                Object[] decodedArgs = new Object[spec.paramTypes.length];
                for (int i = 0; i < spec.paramTypes.length; i++) {
                    decodedArgs[i] = decodeValue(rawArgs.get(i), spec.paramTypes[i]);
                }
                if (obj.has("error") || obj.has("error_type")) {
                    String errType = obj.has("error_type") && !obj.get("error_type").isJsonNull()
                            ? obj.get("error_type").getAsString() : "";
                    String errMsg = obj.has("error") && !obj.get("error").isJsonNull()
                            ? obj.get("error").getAsString() : null;
                    // The recorder renders a null Throwable message as the string "null".
                    if ("null".equals(errMsg)) {
                        errMsg = null;
                    }
                    list.add(new CaseRecord(lineNo, fn, decodedArgs, true, errType, errMsg, null));
                } else {
                    Object okVal = decodeValue(obj.get("ok"), spec.returnType);
                    list.add(new CaseRecord(lineNo, fn, decodedArgs, false, null, null, okVal));
                }
            }
        }
        return list;
    }

    private static Object decodeValue(JsonElement el, Class<?> type) {
        if (el == null || el.isJsonNull()) {
            return null;
        }
        if (type == String.class) return el.getAsString();
        if (type == int.class) return el.getAsInt();
        if (type == long.class) return el.getAsLong();
        if (type == boolean.class) return el.getAsBoolean();
        if (type == byte.class) return el.getAsByte();
        if (type == double.class) return decodeDouble(el);
        if (type == int[].class) {
            JsonArray a = el.getAsJsonArray();
            int[] out = new int[a.size()];
            for (int i = 0; i < a.size(); i++) out[i] = a.get(i).getAsInt();
            return out;
        }
        if (type == long[].class) {
            JsonArray a = el.getAsJsonArray();
            long[] out = new long[a.size()];
            for (int i = 0; i < a.size(); i++) out[i] = a.get(i).getAsLong();
            return out;
        }
        if (type == byte[].class) {
            JsonArray a = el.getAsJsonArray();
            byte[] out = new byte[a.size()];
            for (int i = 0; i < a.size(); i++) out[i] = (byte) a.get(i).getAsInt();
            return out;
        }
        if (type == boolean[].class) {
            JsonArray a = el.getAsJsonArray();
            boolean[] out = new boolean[a.size()];
            for (int i = 0; i < a.size(); i++) out[i] = a.get(i).getAsBoolean();
            return out;
        }
        if (type == double[].class) {
            JsonArray a = el.getAsJsonArray();
            double[] out = new double[a.size()];
            for (int i = 0; i < a.size(); i++) out[i] = decodeDouble(a.get(i));
            return out;
        }
        if (type == String[].class) {
            JsonArray a = el.getAsJsonArray();
            String[] out = new String[a.size()];
            for (int i = 0; i < a.size(); i++) {
                out[i] = a.get(i).isJsonNull() ? null : a.get(i).getAsString();
            }
            return out;
        }
        throw new IllegalArgumentException("Unsupported decode type: " + type);
    }

    private static double decodeDouble(JsonElement el) {
        if (el.isJsonObject()) {
            String tag = el.getAsJsonObject().get("$num").getAsString();
            switch (tag) {
                case "NaN": return Double.NaN;
                case "Infinity": return Double.POSITIVE_INFINITY;
                case "-Infinity": return Double.NEGATIVE_INFINITY;
                case "-0": return -0.0;
                default: return Double.parseDouble(tag);
            }
        }
        return el.getAsDouble();
    }

    private static Object[] cloneArgs(Object[] args) {
        Object[] copy = new Object[args.length];
        for (int i = 0; i < args.length; i++) {
            Object a = args[i];
            if (a != null && a.getClass().isArray()) {
                int len = Array.getLength(a);
                Object arrCopy = Array.newInstance(a.getClass().getComponentType(), len);
                System.arraycopy(a, 0, arrCopy, 0, len);
                copy[i] = arrCopy;
            } else {
                copy[i] = a;
            }
        }
        return copy;
    }

    private static void runReplay(String mode, String unitId, Map<String, ExportSpec> exports,
                                  List<CaseRecord> cases, boolean checkMessages, double floatTol) {
        ReplayResult result = replay(exports, cases, null, checkMessages, floatTol);
        System.out.println("REPLAY " + mode + " (" + unitId + "): " + result.matched + "/" + result.total + " matched");
        if (result.mismatched() > 0) {
            for (String failure : result.failures) {
                System.err.println("  MISMATCH: " + failure);
            }
            System.exit(1);
        }
    }

    /**
     * Every case through its export but those {@code leftOut} names; at most the first ten
     * mismatches are kept, as text. A case left out is in neither count.
     */
    private static ReplayResult replay(Map<String, ExportSpec> exports, List<CaseRecord> cases,
                                       Predicate<Case> leftOut, boolean checkMessages, double floatTol) {
        int matched = 0;
        int leftOutCount = 0;
        List<String> failures = new ArrayList<>();

        for (CaseRecord c : cases) {
            if (leftOut != null && leftOut.test(new Case(c.line, c.fn, c.args,
                    c.expectedOk instanceof String ? (String) c.expectedOk : c.expectedErrorMsg))) {
                leftOutCount++;
                continue;
            }
            ExportSpec spec = exports.get(c.fn);
            try {
                Object actual = spec.method.invoke(null, cloneArgs(c.args));
                if (c.expectError) {
                    remember(failures, "line " + c.line + " (" + c.fn + "): expected error "
                            + c.expectedErrorType + ": " + c.expectedErrorMsg
                            + ", got ok=" + formatVal(actual));
                } else if (valuesEqual(actual, c.expectedOk, floatTol)) {
                    matched++;
                } else {
                    remember(failures, "line " + c.line + " (" + c.fn + "): expected "
                            + formatVal(c.expectedOk) + ", got " + formatVal(actual));
                }
            } catch (InvocationTargetException ite) {
                Throwable cause = ite.getCause();
                if (!c.expectError) {
                    remember(failures, "line " + c.line + " (" + c.fn + "): expected ok="
                            + formatVal(c.expectedOk) + ", threw "
                            + cause.getClass().getSimpleName() + ": " + cause.getMessage());
                } else {
                    String actualType = cause.getClass().getSimpleName();
                    String actualMsg = cause.getMessage();
                    boolean typeOk = c.expectedErrorType.isEmpty() || c.expectedErrorType.equals(actualType);
                    boolean msgOk = !checkMessages || java.util.Objects.equals(c.expectedErrorMsg, actualMsg);
                    if (typeOk && msgOk) {
                        matched++;
                    } else {
                        remember(failures, "line " + c.line + " (" + c.fn + "): expected error "
                                + c.expectedErrorType + ": " + c.expectedErrorMsg
                                + ", got " + actualType + ": " + actualMsg);
                    }
                }
            } catch (IllegalAccessException e) {
                throw new RuntimeException(e);
            }
        }
        return new ReplayResult(matched, cases.size() - leftOutCount, leftOutCount, failures);
    }

    private static void remember(List<String> failures, String failure) {
        if (failures.size() < 10) {
            failures.add(failure);
        }
    }

    /**
     * Runs every line of a JSONL file through both routes in one JVM and requires equal outcomes. A line is
     * {@code {"fn": ..., "args": [...]}} as in {@code cases.jsonl}, with an optional {@code "kind"} naming the family
     * of scenario it belongs to; the verdict is followed by the tally of each kind and the time each route took.
     * {@code -Dvitalite.shadow.results=<file>} also writes one tab-separated line per input (line number, kind,
     * {@code equal} or {@code DIFFERENT}, what the Java route answered), for counting what the scenarios found.
     */
    private static void runShadow(String unitId, Map<String, ExportSpec> exports, Path inputPath,
                                  boolean checkMessages, double floatTol) throws IOException {
        int total = 0;
        int matched = 0;
        int failed = 0;
        long javaNanos = 0;
        long nativeNanos = 0;
        Map<String, int[]> kinds = new java.util.TreeMap<>();
        String resultsPath = System.getProperty("vitalite.shadow.results");
        try (BufferedReader br = Files.newBufferedReader(inputPath, StandardCharsets.UTF_8);
             java.io.PrintWriter results = resultsPath == null ? null
                     : new java.io.PrintWriter(Files.newBufferedWriter(Paths.get(resultsPath), StandardCharsets.UTF_8))) {
            String line;
            int lineNo = 0;
            while ((line = br.readLine()) != null) {
                lineNo++;
                if (line.isBlank()) continue;
                total++;
                JsonObject obj = JsonParser.parseString(line).getAsJsonObject();
                String fn = obj.get("fn").getAsString();
                String kind = obj.has("kind") ? obj.get("kind").getAsString() : "";
                ExportSpec spec = exports.get(fn);
                JsonArray rawArgs = obj.getAsJsonArray("args");
                Object[] decoded = new Object[spec.paramTypes.length];
                for (int i = 0; i < spec.paramTypes.length; i++) {
                    decoded[i] = decodeValue(rawArgs.get(i), spec.paramTypes[i]);
                }

                System.setProperty("vitalite.unit." + unitId, "java");
                Object javaVal = null;
                Throwable javaErr = null;
                long began = System.nanoTime();
                try {
                    javaVal = spec.method.invoke(null, cloneArgs(decoded));
                } catch (InvocationTargetException ite) {
                    javaErr = ite.getCause();
                } catch (IllegalAccessException e) {
                    throw new RuntimeException(e);
                }
                javaNanos += System.nanoTime() - began;

                System.clearProperty("vitalite.unit." + unitId);
                Object nativeVal = null;
                Throwable nativeErr = null;
                began = System.nanoTime();
                try {
                    nativeVal = spec.method.invoke(null, cloneArgs(decoded));
                } catch (InvocationTargetException ite) {
                    nativeErr = ite.getCause();
                } catch (IllegalAccessException e) {
                    throw new RuntimeException(e);
                }
                nativeNanos += System.nanoTime() - began;

                boolean eq;
                if (javaErr != null || nativeErr != null) {
                    eq = javaErr != null && nativeErr != null
                            && javaErr.getClass().getSimpleName().equals(nativeErr.getClass().getSimpleName())
                            && (!checkMessages || java.util.Objects.equals(javaErr.getMessage(), nativeErr.getMessage()));
                } else {
                    eq = valuesEqual(nativeVal, javaVal, floatTol);
                }
                int[] tally = kinds.computeIfAbsent(kind, k -> new int[2]);
                tally[0]++;
                if (eq) {
                    matched++;
                    tally[1]++;
                } else {
                    failed++;
                    if (failed <= 10) {
                        System.err.println("  SHADOW MISMATCH line " + lineNo + " (" + fn + "): java="
                                + (javaErr != null ? javaErr : formatVal(javaVal))
                                + " native=" + (nativeErr != null ? nativeErr : formatVal(nativeVal)));
                    }
                }
                if (results != null) {
                    results.println(lineNo + "\t" + kind + "\t" + (eq ? "equal" : "DIFFERENT") + "\t"
                            + (javaErr != null ? "error " + javaErr : formatVal(javaVal)));
                }
            }
        }
        System.out.println("SHADOW (" + unitId + "): " + matched + "/" + total + " matched");
        if (kinds.size() > 1 || !kinds.containsKey("")) {
            for (Map.Entry<String, int[]> entry : kinds.entrySet()) {
                System.out.println("  kind " + (entry.getKey().isEmpty() ? "(untagged)" : entry.getKey()) + ": "
                        + entry.getValue()[1] + "/" + entry.getValue()[0]);
            }
        }
        System.out.printf("  time: java %.1f s, native %.1f s%n", javaNanos / 1e9, nativeNanos / 1e9);
        if (failed > 0) {
            System.exit(1);
        }
    }

    private static void runBench(String unitId, Map<String, ExportSpec> exports, List<CaseRecord> allCases, String fnFilter)
            throws Exception {
        List<CaseRecord> okCases = new ArrayList<>();
        for (CaseRecord c : allCases) {
            if (!c.expectError && (fnFilter == null || fnFilter.equals(c.fn))) {
                okCases.add(c);
            }
        }
        if (okCases.isEmpty()) {
            System.err.println("No non-throwing cases to benchmark");
            System.exit(1);
        }

        // Warmup both paths (~200 ms each)
        runSideForMillis(unitId, exports, okCases, true, 200);
        runSideForMillis(unitId, exports, okCases, false, 200);

        final int reps = 5;
        double[] javaNs = new double[reps];
        double[] nativeNs = new double[reps];

        for (int r = 0; r < reps; r++) {
            if (r % 2 == 0) {
                javaNs[r] = runSideForMillis(unitId, exports, okCases, false, 250);
                nativeNs[r] = runSideForMillis(unitId, exports, okCases, true, 250);
            } else {
                nativeNs[r] = runSideForMillis(unitId, exports, okCases, true, 250);
                javaNs[r] = runSideForMillis(unitId, exports, okCases, false, 250);
            }
            System.out.printf("  rep %d: java=%.1f ns/call  native=%.1f ns/call%n", r + 1, javaNs[r], nativeNs[r]);
        }

        double javaMed = median(javaNs);
        double nativeMed = median(nativeNs);
        double ratio = nativeMed / javaMed;
        double deltaPct = (ratio - 1.0) * 100.0;
        String verdict = ratio <= 1.02 ? "PASS (keep wired)" : "SLOWER >2% (recheck / ADR-007)";
        String label = fnFilter == null ? unitId : (unitId + "." + fnFilter);
        System.out.printf(
                "BENCH (%s): java_median=%.1f ns/call, native_median=%.1f ns/call, delta=%+.2f%%, speedup=%.2fx — %s%n",
                label, javaMed, nativeMed, deltaPct, javaMed / nativeMed, verdict
        );
    }

    private static double runSideForMillis(String unitId, Map<String, ExportSpec> exports,
                                           List<CaseRecord> cases, boolean useNative, long minMillis)
            throws Exception {
        if (useNative) {
            System.clearProperty("vitalite.unit." + unitId);
        } else {
            System.setProperty("vitalite.unit." + unitId, "java");
        }
        long minNanos = minMillis * 1_000_000L;
        long start = System.nanoTime();
        long calls = 0;
        int sink = 0;
        while (System.nanoTime() - start < minNanos) {
            for (CaseRecord c : cases) {
                Object res = exports.get(c.fn).method.invoke(null, c.args);
                if (res != null) sink ^= res.hashCode();
                calls++;
            }
        }
        long elapsed = System.nanoTime() - start;
        if (sink == Integer.MIN_VALUE) {
            System.out.print("");
        }
        return (double) elapsed / (double) calls;
    }

    private static double median(double[] vals) {
        double[] copy = Arrays.copyOf(vals, vals.length);
        Arrays.sort(copy);
        return copy[copy.length / 2];
    }

    private static boolean valuesEqual(Object a, Object b, double floatTol) {
        if (a == b) return true;
        if (a == null || b == null) return false;
        if (a instanceof Double && b instanceof Double) {
            return doublesClose((Double) a, (Double) b, floatTol);
        }
        if (a instanceof double[] && b instanceof double[]) {
            double[] da = (double[]) a;
            double[] db = (double[]) b;
            if (da.length != db.length) return false;
            for (int i = 0; i < da.length; i++) {
                if (!doublesClose(da[i], db[i], floatTol)) return false;
            }
            return true;
        }
        if (a instanceof int[] && b instanceof int[]) return Arrays.equals((int[]) a, (int[]) b);
        if (a instanceof long[] && b instanceof long[]) return Arrays.equals((long[]) a, (long[]) b);
        if (a instanceof byte[] && b instanceof byte[]) return Arrays.equals((byte[]) a, (byte[]) b);
        if (a instanceof boolean[] && b instanceof boolean[]) return Arrays.equals((boolean[]) a, (boolean[]) b);
        if (a instanceof String[] && b instanceof String[]) return Arrays.equals((String[]) a, (String[]) b);
        return a.equals(b);
    }

    private static boolean doublesClose(double a, double b, double tol) {
        if (Double.isNaN(a) && Double.isNaN(b)) return true;
        if (tol == 0.0) return Double.doubleToRawLongBits(a) == Double.doubleToRawLongBits(b);
        if (a == b) return true;
        double scale = Math.max(1.0, Math.max(Math.abs(a), Math.abs(b)));
        return Math.abs(a - b) <= tol * scale;
    }

    private static String formatVal(Object v) {
        if (v == null) return "null";
        if (v instanceof int[]) return Arrays.toString((int[]) v);
        if (v instanceof long[]) return Arrays.toString((long[]) v);
        if (v instanceof byte[]) return Arrays.toString((byte[]) v);
        if (v instanceof double[]) return Arrays.toString((double[]) v);
        if (v instanceof boolean[]) return Arrays.toString((boolean[]) v);
        if (v instanceof String[]) return Arrays.toString((String[]) v);
        return String.valueOf(v);
    }
}
