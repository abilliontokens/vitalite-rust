package com.tonic.services.profiler.recording;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeProfiler;
import com.tonic.services.profiler.visualization.FlameGraphNode;
import jdk.jfr.FlightRecorder;
import jdk.jfr.Recording;
import jdk.jfr.consumer.RecordedClass;
import jdk.jfr.consumer.RecordedEvent;
import jdk.jfr.consumer.RecordedFrame;
import jdk.jfr.consumer.RecordedMethod;
import jdk.jfr.consumer.RecordedStackTrace;
import jdk.jfr.consumer.RecordedThread;
import jdk.jfr.consumer.RecordingFile;
import lombok.Getter;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Records Java Flight Recorder samples: Java execution, threads blocked in native code, and optionally allocations
 * and lock waits, then turns them into results
 */
public class JFRMethodRecorder {
    private static final String EXECUTION = "jdk.ExecutionSample";
    private static final String NATIVE = "jdk.NativeMethodSample";
    private static final String ALLOCATION_IN_TLAB = "jdk.ObjectAllocationInNewTLAB";
    private static final String ALLOCATION_OUTSIDE_TLAB = "jdk.ObjectAllocationOutsideTLAB";
    private static final String THREAD_PARK = "jdk.ThreadPark";
    private static final String MONITOR_ENTER = "jdk.JavaMonitorEnter";
    private static final Duration LOCK_THRESHOLD = Duration.ofMillis(1);

    /**
     * Which methods the results show
     */
    public enum FilterMode {
        ALL,
        PACKAGE,
        CLASS
    }

    private Recording recording;
    private Path tempFile;
    private volatile boolean isRecording;
    private long recordingStartTime;
    private long recordingEndTime;
    @Getter
    private int samplePeriodMs = 10;
    private FilterMode filterMode = FilterMode.ALL;
    private String packageFilter = "";
    private String classFilter = "";
    private boolean recordAllocations;
    private boolean allocationsRecorded;
    private boolean recordLocks;
    private boolean locksRecorded;

    /**
     * Checks whether this JVM has Flight Recorder
     * @return true when recordings can be made
     */
    public static boolean isAvailable() {
        try {
            return FlightRecorder.isAvailable();
        } catch (Throwable e) {
            return false;
        }
    }

    /**
     * Starts recording, discarding any recording not yet analyzed
     * @throws IOException if the recording file cannot be created
     * @throws IllegalStateException if a recording is already running or Flight Recorder is unavailable
     */
    public synchronized void startRecording() throws IOException {
        if (isRecording) {
            throw new IllegalStateException("Recording already in progress");
        }
        if (!isAvailable()) {
            throw new IllegalStateException("Flight Recorder is not available in this JVM");
        }
        discard();
        tempFile = Files.createTempFile("vitalite-recording-", ".jfr");
        recording = new Recording();
        recording.enable(EXECUTION).withPeriod(Duration.ofMillis(samplePeriodMs)).withStackTrace();
        recording.enable(NATIVE).withPeriod(Duration.ofMillis(samplePeriodMs)).withStackTrace();
        if (recordAllocations) {
            recording.enable(ALLOCATION_IN_TLAB).withStackTrace();
            recording.enable(ALLOCATION_OUTSIDE_TLAB).withStackTrace();
        }
        allocationsRecorded = recordAllocations;
        if (recordLocks) {
            enableLockWaits(recording);
        }
        locksRecorded = recordLocks;
        recording.setToDisk(true);
        recording.setDestination(tempFile);
        recording.start();
        recordingStartTime = System.currentTimeMillis();
        isRecording = true;
    }

    /**
     * Stops recording and writes the recording file, which can take a moment; safe to call more than once
     */
    public synchronized void stopRecording() {
        if (!isRecording) {
            return;
        }
        recordingEndTime = System.currentTimeMillis();
        isRecording = false;
        try {
            recording.stop();
        } finally {
            recording.close();
            recording = null;
        }
    }

    /**
     * Reads the stopped recording into results and deletes its file
     * @return the results, empty when nothing was recorded
     * @throws IOException if the recording file cannot be read
     */
    public synchronized MethodTimingResults analyze() throws IOException {
        StackAnalyzer analyzer = new StackAnalyzer(this::matchesFilter);
        if (tempFile == null || !Files.exists(tempFile)) {
            return analyzer.results(samplePeriodMs, recordingStartTime, recordingEndTime, false, false);
        }
        boolean useNative = NativeBridge.use("stack-analyzer");
        NativeEvents events = useNative ? new NativeEvents() : null;
        try (RecordingFile file = new RecordingFile(tempFile)) {
            while (file.hasMoreEvents()) {
                RecordedEvent event = file.readEvent();
                String name = event.getEventType().getName();
                RecordedStackTrace stack = event.getStackTrace();
                if (stack == null) {
                    continue;
                }
                switch (name) {
                    case EXECUTION:
                        if (useNative) {
                            events.add(0, stack.isTruncated(), null, 0, null, null, frames(stack));
                        } else {
                            analyzer.addCpuSample(frames(stack), stack.isTruncated());
                        }
                        break;
                    case NATIVE:
                        if (useNative) {
                            events.add(1, false, null, 0, null, null, frames(stack));
                        } else {
                            analyzer.addNativeSample(frames(stack));
                        }
                        break;
                    case ALLOCATION_IN_TLAB:
                        if (useNative) {
                            events.add(2, false, className(event.getClass("objectClass")), event.getLong("tlabSize"), null, null, frames(stack));
                        } else {
                            analyzer.addAllocation(className(event.getClass("objectClass")), event.getLong("tlabSize"), frames(stack));
                        }
                        break;
                    case ALLOCATION_OUTSIDE_TLAB:
                        if (useNative) {
                            events.add(2, false, className(event.getClass("objectClass")), event.getLong("allocationSize"), null, null, frames(stack));
                        } else {
                            analyzer.addAllocation(className(event.getClass("objectClass")), event.getLong("allocationSize"), frames(stack));
                        }
                        break;
                    case THREAD_PARK:
                        if (useNative) {
                            events.add(3, false, null, event.getDuration().toNanos(), threadName(event), className(event.getClass("parkedClass")), frames(stack));
                        } else {
                            analyzer.addLockWait(threadName(event), className(event.getClass("parkedClass")), event.getDuration().toNanos(), frames(stack));
                        }
                        break;
                    case MONITOR_ENTER:
                        if (useNative) {
                            events.add(3, false, null, event.getDuration().toNanos(), threadName(event), className(event.getClass("monitorClass")), frames(stack));
                        } else {
                            analyzer.addLockWait(threadName(event), className(event.getClass("monitorClass")), event.getDuration().toNanos(), frames(stack));
                        }
                        break;
                    default:
                        break;
                }
            }
        } finally {
            discard();
        }
        if (useNative) {
            String filter = filterMode == FilterMode.PACKAGE ? packageFilter : filterMode == FilterMode.CLASS ? classFilter : "";
            String json = NativeProfiler.analyzeAll(events.kinds(), events.truncated(), events.objectClasses(), events.values(),
                    events.threads(), events.locks(), events.frameStarts(), events.frameClasses(), events.frameMethods(),
                    filterMode.ordinal(), filter, samplePeriodMs, recordingStartTime, recordingEndTime, allocationsRecorded, locksRecorded);
            return rebuildNativeResults(json);
        }
        return analyzer.results(samplePeriodMs, recordingStartTime, recordingEndTime, allocationsRecorded, locksRecorded);
    }

    /**
     * The decoded events of one recording as the parallel columns
     * {@link NativeProfiler#analyzeAll} takes, filled as the recording is read.
     */
    private static final class NativeEvents {
        private final List<Integer> kinds = new ArrayList<>();
        private final List<Boolean> truncated = new ArrayList<>();
        private final List<String> objectClasses = new ArrayList<>();
        private final List<Long> values = new ArrayList<>();
        private final List<String> threads = new ArrayList<>();
        private final List<String> locks = new ArrayList<>();
        private final List<Integer> frameStarts = new ArrayList<>();
        private final List<String> frameClasses = new ArrayList<>();
        private final List<String> frameMethods = new ArrayList<>();

        private NativeEvents() {
            frameStarts.add(0);
        }

        private void add(int kind, boolean truncatedEvent, String objectClass, long value, String thread, String lock, List<StackAnalyzer.Frame> frames) {
            kinds.add(kind);
            truncated.add(truncatedEvent);
            objectClasses.add(objectClass);
            values.add(value);
            threads.add(thread);
            locks.add(lock);
            for (StackAnalyzer.Frame frame : frames) {
                frameClasses.add(frame.className);
                frameMethods.add(frame.methodName);
            }
            frameStarts.add(frameClasses.size());
        }

        private int[] kinds() {
            return intArray(kinds);
        }

        private boolean[] truncated() {
            boolean[] out = new boolean[truncated.size()];
            for (int index = 0; index < out.length; index++) {
                out[index] = truncated.get(index);
            }
            return out;
        }

        private String[] objectClasses() {
            return objectClasses.toArray(new String[0]);
        }

        private long[] values() {
            return longArray(values);
        }

        private String[] threads() {
            return threads.toArray(new String[0]);
        }

        private String[] locks() {
            return locks.toArray(new String[0]);
        }

        private int[] frameStarts() {
            return intArray(frameStarts);
        }

        private String[] frameClasses() {
            return frameClasses.toArray(new String[0]);
        }

        private String[] frameMethods() {
            return frameMethods.toArray(new String[0]);
        }
    }

    private static int[] intArray(List<Integer> values) {
        int[] out = new int[values.size()];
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

    /**
     * Rebuilds the results of {@link NativeProfiler#analyzeAll} from its JSON
     * document. Keys go into the rebuilt {@code HashMap}s in the order the port
     * emits them — the order the Java getters emit — so their iteration, and
     * every stable-sorted view over it, matches the Java path; flame children
     * keep the emitted insertion order through {@code getOrCreateChild}.
     * @param json the document {@code analyzeAll} answered
     * @return the results, as {@code StackAnalyzer.results} builds them
     */
    static MethodTimingResults rebuildNativeResults(String json) {
        JsonObject root = JsonParser.parseString(json).getAsJsonObject();
        JsonElement allocationsElement = root.get("allocations");
        MethodTimingResults.Allocations allocations = allocationsElement.isJsonNull() ? null : allocations(allocationsElement.getAsJsonObject());
        JsonElement locksElement = root.get("lockWaits");
        MethodTimingResults.LockWaits lockWaits = locksElement.isJsonNull() ? null : new MethodTimingResults.LockWaits(lockTotals(locksElement.getAsJsonObject().getAsJsonArray("waits")));
        return new MethodTimingResults(
                statsMap(root.getAsJsonArray("methods")),
                root.get("totalSamples").getAsInt(),
                root.get("truncatedSamples").getAsInt(),
                root.get("samplePeriodMs").getAsInt(),
                root.get("start").getAsLong(),
                root.get("end").getAsLong(),
                flameNode(root.getAsJsonObject("flame"), null),
                treeNode(root.getAsJsonObject("callTree"), null, false),
                treeNode(root.getAsJsonObject("callersTree"), null, false),
                methodNodes(root.getAsJsonArray("methodNodes")),
                statsMap(root.getAsJsonArray("nativeMethods")),
                root.get("nativeSamples").getAsInt(),
                allocations,
                lockWaits);
    }

    private static Map<String, MethodStats> statsMap(JsonArray rows) {
        Map<String, MethodStats> stats = new HashMap<>();
        for (JsonElement element : rows) {
            JsonObject row = element.getAsJsonObject();
            MethodStats method = new MethodStats(row.get("key").getAsString());
            for (int count = row.get("self").getAsInt(); count > 0; count--) {
                method.incrementSelfSamples();
            }
            for (int count = row.get("total").getAsInt(); count > 0; count--) {
                method.incrementTotalSamples();
            }
            stats.put(method.methodKey, method);
        }
        return stats;
    }

    private static FlameGraphNode flameNode(JsonObject json, FlameGraphNode parent) {
        String method = json.get("method").getAsString();
        String className = json.get("className").getAsString();
        String packageName = json.get("package").getAsString();
        FlameGraphNode node = parent == null ? new FlameGraphNode(method, className, packageName)
                : parent.getOrCreateChild(method, className, packageName);
        for (long count = json.get("samples").getAsLong(); count > 0; count--) {
            node.addSample();
        }
        for (JsonElement child : json.getAsJsonArray("children")) {
            flameNode(child.getAsJsonObject(), node);
        }
        return node;
    }

    private static CallTreeNode treeNode(JsonObject json, CallTreeNode parent, boolean putMode) {
        String className = json.get("className").getAsString();
        String methodName = json.get("method").getAsString();
        String packageName = json.get("package").getAsString();
        String key = className + '.' + methodName;
        CallTreeNode node;
        if (parent == null) {
            node = CallTreeNode.createRoot();
        } else if (putMode) {
            node = new CallTreeNode(key, className, methodName, packageName);
            parent.putRebuiltChild(node);
        } else {
            node = parent.getOrCreateChild(key, className, methodName, packageName);
        }
        for (int count = json.get("total").getAsInt(); count > 0; count--) {
            node.addTotalSample();
        }
        for (int count = json.get("self").getAsInt(); count > 0; count--) {
            node.addSelfSample();
        }
        JsonArray children = json.getAsJsonArray("children");
        if (childrenPutMode(children)) {
            for (JsonElement child : children) {
                treeNode(child.getAsJsonObject(), node, true);
            }
        } else {
            for (int index = children.size() - 1; index >= 0; index--) {
                treeNode(children.get(index).getAsJsonObject(), node, false);
            }
        }
        return node;
    }

    /**
     * Whether rebuilding this child group by {@code put} in emitted order lands
     * on the capacity the original {@code computeIfAbsent} map reached. The
     * emitted order is bucket-ascending at that capacity, and the two insertion
     * mechanisms end one resize apart ({@code put} grows at the threshold,
     * {@code computeIfAbsent} one distinct key later), so the group is rebuilt
     * by whichever mechanism's final capacity the emitted buckets prove.
     */
    private static boolean childrenPutMode(JsonArray children) {
        if (children.size() <= 1) {
            return false;
        }
        List<String> keys = new ArrayList<>(children.size());
        for (JsonElement child : children) {
            JsonObject node = child.getAsJsonObject();
            keys.add(node.get("className").getAsString() + '.' + node.get("method").getAsString());
        }
        int count = keys.size();
        int putCap = 16;
        while (count > putCap * 3 / 4) {
            putCap *= 2;
        }
        int ciaCap = 16;
        while (count - 1 > ciaCap * 3 / 4) {
            ciaCap *= 2;
        }
        boolean putOk = bucketsAscending(keys, putCap);
        boolean ciaOk = bucketsAscending(keys, ciaCap);
        if (putOk != ciaOk) {
            return putOk;
        }
        int inferred = 16;
        for (int cap = 16; cap <= 8192; cap *= 2) {
            if (bucketsAscending(keys, cap)) {
                inferred = cap;
            }
        }
        return inferred >= putCap;
    }

    private static boolean bucketsAscending(List<String> keys, int capacity) {
        int previous = -1;
        for (String key : keys) {
            int bucket = spread(key) & (capacity - 1);
            if (bucket < previous) {
                return false;
            }
            previous = bucket;
        }
        return true;
    }

    private static int spread(String key) {
        int hash = 0;
        for (int index = 0; index < key.length(); index++) {
            hash = 31 * hash + key.charAt(index);
        }
        return hash ^ (hash >>> 16);
    }

    private static Map<String, CallTreeNode> methodNodes(JsonArray rows) {
        Map<String, CallTreeNode> nodes = new HashMap<>();
        for (JsonElement element : rows) {
            JsonObject row = element.getAsJsonObject();
            String key = row.get("key").getAsString();
            CallTreeNode node = new CallTreeNode(key, row.get("className").getAsString(), row.get("methodName").getAsString(), row.get("packageName").getAsString());
            for (int count = row.get("self").getAsInt(); count > 0; count--) {
                node.addSelfSample();
            }
            for (int count = row.get("total").getAsInt(); count > 0; count--) {
                node.addTotalSample();
            }
            rebuildPairs(node, row.getAsJsonArray("callers"), true);
            rebuildPairs(node, row.getAsJsonArray("callees"), false);
            nodes.put(key, node);
        }
        return nodes;
    }

    /**
     * Rebuilds one node's callers or callees from its emitted pairs. The pairs
     * arrive count-sorted, ties in the original map's iteration order; the
     * rebuilt map must iterate in an order whose stable count-sort is the
     * emitted one. {@code put} appends and grows at the threshold, while
     * {@code computeIfAbsent} prepends and grows one resize later, so the mode
     * follows the capacity the emitted tie groups prove, exactly as for tree
     * children: put forward at the put capacity, computeIfAbsent in reverse
     * at the smaller one.
     */
    private static void rebuildPairs(CallTreeNode node, JsonArray pairs, boolean callers) {
        if (pairsPutMode(pairs)) {
            for (JsonElement pair : pairs) {
                JsonArray entry = pair.getAsJsonArray();
                if (callers) {
                    node.putRebuiltCaller(entry.get(0).getAsString(), entry.get(1).getAsInt());
                } else {
                    node.putRebuiltCallee(entry.get(0).getAsString(), entry.get(1).getAsInt());
                }
            }
        } else {
            for (int index = pairs.size() - 1; index >= 0; index--) {
                JsonArray entry = pairs.get(index).getAsJsonArray();
                if (callers) {
                    node.computeRebuiltCaller(entry.get(0).getAsString(), entry.get(1).getAsInt());
                } else {
                    node.computeRebuiltCallee(entry.get(0).getAsString(), entry.get(1).getAsInt());
                }
            }
        }
    }

    private static boolean pairsPutMode(JsonArray pairs) {
        if (pairs.size() <= 1) {
            return true;
        }
        int count = pairs.size();
        int putCap = 16;
        while (count > putCap * 3 / 4) {
            putCap *= 2;
        }
        int ciaCap = 16;
        while (count - 1 > ciaCap * 3 / 4) {
            ciaCap *= 2;
        }
        boolean putOk = tieBucketsAscending(pairs, putCap);
        boolean ciaOk = tieBucketsAscending(pairs, ciaCap);
        if (putOk != ciaOk) {
            return putOk;
        }
        return true;
    }

    private static boolean tieBucketsAscending(JsonArray pairs, int capacity) {
        int previous = -1;
        int previousCount = 0;
        boolean first = true;
        for (JsonElement pair : pairs) {
            JsonArray entry = pair.getAsJsonArray();
            int count = entry.get(1).getAsInt();
            if (first || count != previousCount) {
                previous = -1;
                previousCount = count;
                first = false;
            }
            int bucket = spread(entry.get(0).getAsString()) & (capacity - 1);
            if (bucket < previous) {
                return false;
            }
            previous = bucket;
        }
        return true;
    }

    private static MethodTimingResults.Allocations allocations(JsonObject json) {
        Map<String, long[]> byClass = new HashMap<>();
        for (JsonElement element : json.getAsJsonArray("byClass")) {
            JsonArray row = element.getAsJsonArray();
            byClass.put(row.get(0).getAsString(), new long[]{row.get(1).getAsLong(), row.get(2).getAsLong()});
        }
        Map<String, long[]> bySite = new HashMap<>();
        for (JsonElement element : json.getAsJsonArray("bySite")) {
            JsonArray row = element.getAsJsonArray();
            bySite.put(row.get(0).getAsString(), new long[]{row.get(1).getAsLong(), row.get(2).getAsLong()});
        }
        return new MethodTimingResults.Allocations(json.get("totalBytes").getAsLong(), byClass, bySite);
    }

    private static Map<String, long[]> lockTotals(JsonArray rows) {
        Map<String, long[]> totals = new HashMap<>();
        for (JsonElement element : rows) {
            JsonArray row = element.getAsJsonArray();
            totals.put(row.get(0).getAsString(), new long[]{row.get(1).getAsLong(), row.get(2).getAsLong(), row.get(3).getAsLong()});
        }
        return totals;
    }

    /**
     * Stops any recording and deletes its file without analyzing it; safe to call more than once
     */
    public synchronized void discard() {
        if (isRecording) {
            stopRecording();
        }
        if (tempFile != null) {
            try {
                Files.deleteIfExists(tempFile);
            } catch (IOException ignored) {
            }
            tempFile = null;
        }
    }

    private static List<StackAnalyzer.Frame> frames(RecordedStackTrace stack) {
        List<StackAnalyzer.Frame> frames = new ArrayList<>();
        for (RecordedFrame frame : stack.getFrames()) {
            RecordedMethod method = frame.getMethod();
            if (frame.isJavaFrame() && method != null && method.getType() != null) {
                frames.add(new StackAnalyzer.Frame(method.getType().getName(), method.getName()));
            }
        }
        return frames;
    }

    private static String threadName(RecordedEvent event) {
        RecordedThread thread = event.getThread();
        return thread == null || thread.getJavaName() == null ? "(unknown)" : thread.getJavaName();
    }

    private static String className(RecordedClass type) {
        return type == null ? "(unknown)" : type.getName();
    }

    private boolean matchesFilter(String className) {
        switch (filterMode) {
            case PACKAGE:
                return packageFilter.isEmpty() || className.startsWith(packageFilter);
            case CLASS:
                return classFilter.isEmpty() || className.equals(classFilter);
            default:
                return true;
        }
    }

    /**
     * Sets the sampling period
     * @param samplePeriodMs milliseconds between samples, clamped to 1 to 1000
     * @throws IllegalStateException if recording
     */
    public void setSamplePeriodMs(int samplePeriodMs) {
        requireStopped();
        this.samplePeriodMs = Math.max(1, Math.min(1000, samplePeriodMs));
    }

    /**
     * Sets which methods the results show
     * @param filterMode all methods, one package or one class
     * @throws IllegalStateException if recording
     */
    public void setFilterMode(FilterMode filterMode) {
        requireStopped();
        this.filterMode = filterMode != null ? filterMode : FilterMode.ALL;
    }

    /**
     * Sets the package the PACKAGE filter keeps
     * @param packageFilter a package prefix such as com.tonic
     * @throws IllegalStateException if recording
     */
    public void setPackageFilter(String packageFilter) {
        requireStopped();
        this.packageFilter = packageFilter != null ? packageFilter.trim() : "";
    }

    /**
     * Sets the class the CLASS filter keeps
     * @param classFilter a fully qualified class name
     * @throws IllegalStateException if recording
     */
    public void setClassFilter(String classFilter) {
        requireStopped();
        this.classFilter = classFilter != null ? classFilter.trim() : "";
    }

    /**
     * Sets whether allocations are recorded, which costs noticeably more than sampling alone
     * @param recordAllocations true to record allocation events with their stacks
     * @throws IllegalStateException if recording
     */
    public void setRecordAllocations(boolean recordAllocations) {
        requireStopped();
        this.recordAllocations = recordAllocations;
    }

    /**
     * Sets whether waits of 1 ms or more to park or enter a monitor are recorded
     * @param recordLocks true to record lock waits with their stacks
     * @throws IllegalStateException if recording
     */
    public void setRecordLocks(boolean recordLocks) {
        requireStopped();
        this.recordLocks = recordLocks;
    }

    static void enableLockWaits(Recording recording) {
        recording.enable(THREAD_PARK).withThreshold(LOCK_THRESHOLD).withStackTrace();
        recording.enable(MONITOR_ENTER).withThreshold(LOCK_THRESHOLD).withStackTrace();
    }

    /**
     * Checks whether a recording is running
     * @return true while recording
     */
    public boolean isRecording() {
        return isRecording;
    }

    /**
     * Gets how long the current or last recording ran
     * @return the duration in milliseconds
     */
    public long getRecordingDurationMs() {
        return (isRecording ? System.currentTimeMillis() : recordingEndTime) - recordingStartTime;
    }

    private void requireStopped() {
        if (isRecording) {
            throw new IllegalStateException("Cannot change settings while recording");
        }
    }
}
