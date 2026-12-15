package com.tonic.services.profiler.heap;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeProfiler;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Per-class change in live instances and bytes between two heap snapshots
 */
public final class HeapDiff {
    private HeapDiff() {
    }

    /**
     * One class's change
     */
    public static final class Row {
        public final String name;
        public final String module;
        public final long instancesBefore;
        public final long instancesAfter;
        public final long bytesBefore;
        public final long bytesAfter;

        private Row(String name, String module, long instancesBefore, long instancesAfter, long bytesBefore, long bytesAfter) {
            this.name = name;
            this.module = module;
            this.instancesBefore = instancesBefore;
            this.instancesAfter = instancesAfter;
            this.bytesBefore = bytesBefore;
            this.bytesAfter = bytesAfter;
        }

        /**
         * Gets the change in instances
         * @return instances after minus instances before
         */
        public long instanceDelta() {
            return instancesAfter - instancesBefore;
        }

        /**
         * Gets the change in bytes
         * @return bytes after minus bytes before
         */
        public long byteDelta() {
            return bytesAfter - bytesBefore;
        }
    }

    /**
     * Compares two snapshots class by class, summing classes of the same name and module loaded by different loaders
     * @param before the earlier snapshot, or null to compare against an empty heap
     * @param after the later snapshot
     * @return one row per class in either snapshot, largest byte growth first
     */
    public static List<Row> between(HeapSnapshot before, HeapSnapshot after) {
        return diffOf(before == null ? null : before.classes, after.classes);
    }

    /**
     * Compares two class lists class by class, summing classes of the same name and module loaded by different loaders
     * @param before the earlier classes, or null to compare against an empty heap
     * @param after the later classes
     * @return one row per class in either list, largest byte growth first
     */
    public static List<Row> diffOf(List<HeapSnapshot.ClassCount> before, List<HeapSnapshot.ClassCount> after) {
        if (NativeBridge.use("heap-diff")) {
            Object[] beforeColumns = columnsOf(before);
            Object[] afterColumns = columnsOf(after);
            Object[] result = NativeProfiler.heapDiff(
                    beforeColumns == null ? null : (String[]) beforeColumns[0],
                    beforeColumns == null ? null : (String[]) beforeColumns[1],
                    beforeColumns == null ? null : (long[]) beforeColumns[2],
                    beforeColumns == null ? null : (long[]) beforeColumns[3],
                    afterColumns == null ? null : (String[]) afterColumns[0],
                    afterColumns == null ? null : (String[]) afterColumns[1],
                    afterColumns == null ? null : (long[]) afterColumns[2],
                    afterColumns == null ? null : (long[]) afterColumns[3]);
            String[] names = (String[]) result[0];
            String[] modules = (String[]) result[1];
            long[] instancesBefore = (long[]) result[2];
            long[] instancesAfter = (long[]) result[3];
            long[] bytesBefore = (long[]) result[4];
            long[] bytesAfter = (long[]) result[5];
            List<Row> rows = new ArrayList<>(names.length);
            for (int index = 0; index < names.length; index++) {
                rows.add(new Row(names[index], modules[index], instancesBefore[index], instancesAfter[index], bytesBefore[index], bytesAfter[index]));
            }
            return rows;
        }
        Map<String, long[]> earlier = before == null ? new LinkedHashMap<>() : totals(before);
        List<Row> rows = new ArrayList<>();
        for (Map.Entry<String, long[]> entry : totals(after).entrySet()) {
            long[] now = entry.getValue();
            long[] old = earlier.remove(entry.getKey());
            rows.add(row(entry.getKey(), old == null ? 0 : old[0], now[0], old == null ? 0 : old[1], now[1]));
        }
        for (Map.Entry<String, long[]> gone : earlier.entrySet()) {
            rows.add(row(gone.getKey(), gone.getValue()[0], 0, gone.getValue()[1], 0));
        }
        rows.sort(Comparator.comparingLong(Row::byteDelta).reversed().thenComparing(row -> row.name));
        return rows;
    }

    /**
     * The columns of a class list for {@link NativeProfiler#heapDiff}, or null for a null list
     * @param classes the class list
     * @return {names, modules, instances, bytes}
     */
    private static Object[] columnsOf(List<HeapSnapshot.ClassCount> classes) {
        if (classes == null) {
            return null;
        }
        String[] names = new String[classes.size()];
        String[] modules = new String[classes.size()];
        long[] instances = new long[classes.size()];
        long[] bytes = new long[classes.size()];
        for (int index = 0; index < classes.size(); index++) {
            HeapSnapshot.ClassCount count = classes.get(index);
            names[index] = count.name;
            modules[index] = count.module;
            instances[index] = count.instances;
            bytes[index] = count.bytes;
        }
        return new Object[]{names, modules, instances, bytes};
    }

    private static Map<String, long[]> totals(List<HeapSnapshot.ClassCount> classes) {
        Map<String, long[]> totals = new LinkedHashMap<>();
        for (HeapSnapshot.ClassCount count : classes) {
            long[] sum = totals.computeIfAbsent(count.name + '\u0000' + count.module, key -> new long[2]);
            sum[0] += count.instances;
            sum[1] += count.bytes;
        }
        return totals;
    }

    private static Row row(String key, long instancesBefore, long instancesAfter, long bytesBefore, long bytesAfter) {
        int split = key.indexOf('\u0000');
        return new Row(key.substring(0, split), key.substring(split + 1), instancesBefore, instancesAfter, bytesBefore, bytesAfter);
    }
}
