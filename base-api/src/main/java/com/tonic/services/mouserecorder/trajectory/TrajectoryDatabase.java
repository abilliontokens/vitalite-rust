package com.tonic.services.mouserecorder.trajectory;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeTrajectory;
import com.tonic.services.mouserecorder.MouseDataPoint;
import lombok.Getter;

import java.lang.ref.Cleaner;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.stream.Collectors;

/**
 * Thread-safe storage for recorded trajectories with similarity-based retrieval.
 * Maintains training data and provides context-aware trajectory matching.
 * <p>
 * When the {@code trajectory} unit runs natively the records live in Rust behind {@link #nativeHandle}, and this class is
 * a façade over them: {@link #getAllTrajectories()} and {@link #findSimilar} hand out {@link Trajectory} objects made from
 * a snapshot of the native records, the same objects until the database next changes. The Java store is the original
 * implementation, kept for {@code -Dvitalite.unit.trajectory=java}.
 */
public class TrajectoryDatabase
{
    private final List<Trajectory> trajectories;
    private volatile long lastUpdateTime;

    /**
     * The native database this one is a façade of, 0 when the Java store above is used. Fixed at construction, so a
     * database, and the generators made over it, run on one side only.
     */
    private final long nativeHandle;

    /**
     * Held by every change to the native database that the snapshot depends on, and by the reads of it, so a snapshot is
     * never made between a change and the moment it is marked stale
     */
    private final Object lock = new Object();

    /**
     * What {@link #snapshot()} made of the native records, null once they have changed (guarded by {@link #lock})
     */
    private List<Trajectory> snapshot;

    public TrajectoryDatabase()
    {
        this(System.currentTimeMillis());
    }

    /**
     * A database whose update time starts at {@code nowMillis}, for callers that own the clock.
     */
    public TrajectoryDatabase(long nowMillis)
    {
        this.trajectories = new CopyOnWriteArrayList<>();
        this.lastUpdateTime = nowMillis;
        this.nativeHandle = NativeBridge.use("trajectory") ? NativeTrajectory.createDatabase(nowMillis) : 0;
        if (nativeHandle != 0)
        {
            Cleaning.CLEANER.register(this, new Release(nativeHandle));
        }
    }

    /**
     * Holds the cleaner that frees the native databases and generators nothing refers to any more. It is created with
     * the first one, so a client that runs the Java original never starts its thread.
     */
    static final class Cleaning
    {
        static final Cleaner CLEANER = Cleaner.create();
    }

    /**
     * What the cleaner does for one native database. It holds the handle and nothing else, so it never keeps its owner
     * alive; freeing a handle that was freed already is harmless.
     */
    private static final class Release implements Runnable
    {
        private final long handle;

        Release(long handle)
        {
            this.handle = handle;
        }

        @Override
        public void run()
        {
            NativeTrajectory.closeDatabase(handle);
        }
    }

    /**
     * The native database this one answers from, for the generator that works over it
     * @return the handle, 0 when the records are kept by Java
     */
    long nativeHandle()
    {
        return nativeHandle;
    }

    boolean isNative()
    {
        return nativeHandle != 0;
    }

    public void addTrajectory(List<MouseDataPoint> points)
    {
        addTrajectory(points, System.currentTimeMillis());
    }

    /**
     * Adds a trajectory of two or more points and stamps it, and the database, with {@code nowMillis}.
     */
    public void addTrajectory(List<MouseDataPoint> points, long nowMillis)
    {
        if (points.size() < 2) return;

        if (nativeHandle != 0)
        {
            addNative(points, nowMillis);
            return;
        }

        Trajectory trajectory = new Trajectory(points, nowMillis);
        trajectories.add(trajectory);
        lastUpdateTime = nowMillis;
    }

    private void addNative(List<MouseDataPoint> points, long nowMillis)
    {
        MouseDataPoint[] path = points.toArray(new MouseDataPoint[0]);
        int[] xs = new int[path.length];
        int[] ys = new int[path.length];
        long[] ts = new long[path.length];
        for (int i = 0; i < path.length; i++)
        {
            xs[i] = path[i].getX();
            ys[i] = path[i].getY();
            ts[i] = path[i].getTimestampMillis();
        }

        synchronized (lock)
        {
            NativeTrajectory.databaseAdd(nativeHandle, xs, ys, ts, nowMillis);
            snapshot = null;
        }
    }

    public List<Trajectory> findSimilar(TrajectoryMetadata query, int count)
    {
        List<Trajectory> source = trajectories;
        if (nativeHandle != 0)
        {
            // Rust ranks what it can express: a query with no curvature, as TrajectoryMetadata.create makes. One read
            // off a path is ranked below, over the snapshot
            if (query.getCurvature() == 0.0)
            {
                return findSimilarNative(query, count);
            }
            source = snapshot();
        }

        if (source.isEmpty()) return new ArrayList<>();

        return source.stream()
            .map(t -> new ScoredTrajectory(t, t.getSimilarityScore(query)))
            .filter(st -> st.score > 0.3)
            .sorted(Comparator.comparingDouble(st -> -st.score))
            .limit(count)
            .map(st -> st.trajectory)
            .collect(Collectors.toList());
    }

    private List<Trajectory> findSimilarNative(TrajectoryMetadata query, int count)
    {
        synchronized (lock)
        {
            int[] indices = NativeTrajectory.databaseFindSimilar(nativeHandle, query.getStartX(), query.getStartY(),
                query.getEndX(), query.getEndY(), query.getDuration(), count);
            List<Trajectory> all = snapshot();
            List<Trajectory> found = new ArrayList<>(indices.length);
            for (int index : indices)
            {
                found.add(all.get(index));
            }
            return found;
        }
    }

    public int getTrajectoryCount()
    {
        return nativeHandle != 0 ? NativeTrajectory.databaseCount(nativeHandle) : trajectories.size();
    }

    public long getLastUpdateTime()
    {
        return nativeHandle != 0 ? NativeTrajectory.databaseLastUpdate(nativeHandle) : lastUpdateTime;
    }

    public List<Trajectory> getAllTrajectories()
    {
        if (nativeHandle != 0)
        {
            return new ArrayList<>(snapshot());
        }
        return new ArrayList<>(trajectories);
    }

    /**
     * The native records as {@link Trajectory} objects, made when first asked for after a change and kept until the next
     * one, so that {@link #getAllTrajectories()} and {@link #findSimilar} give the same instances, as the Java store does
     * ({@code Trajectory} has no {@code equals}: callers tell one from another by identity). The list is never modified.
     */
    private List<Trajectory> snapshot()
    {
        synchronized (lock)
        {
            List<Trajectory> current = snapshot;
            if (current == null)
            {
                current = readSnapshot();
                snapshot = current;
            }
            return current;
        }
    }

    private List<Trajectory> readSnapshot()
    {
        Object[] columns = NativeTrajectory.databaseSnapshot(nativeHandle);
        int[] counts = (int[]) columns[0];
        int[] xs = (int[]) columns[1];
        int[] ys = (int[]) columns[2];
        long[] ts = (long[]) columns[3];
        long[] recordedTimes = (long[]) columns[4];

        List<Trajectory> all = new ArrayList<>(counts.length);
        int at = 0;
        for (int i = 0; i < counts.length; i++)
        {
            MouseDataPoint[] points = new MouseDataPoint[counts[i]];
            for (int j = 0; j < points.length; j++, at++)
            {
                points[j] = new MouseDataPoint(xs[at], ys[at], ts[at]);
            }
            all.add(new Trajectory(Arrays.asList(points), recordedTimes[i]));
        }
        return all;
    }

    public void clear()
    {
        clear(System.currentTimeMillis());
    }

    /**
     * Removes every trajectory and stamps the database with {@code nowMillis}.
     */
    public void clear(long nowMillis)
    {
        if (nativeHandle != 0)
        {
            synchronized (lock)
            {
                NativeTrajectory.databaseClear(nativeHandle, nowMillis);
                snapshot = null;
            }
            return;
        }

        trajectories.clear();
        lastUpdateTime = nowMillis;
    }

    public TrajectoryStatistics getStatistics()
    {
        if (nativeHandle != 0)
        {
            double[] statistics = NativeTrajectory.databaseStatistics(nativeHandle);
            return new TrajectoryStatistics((int) statistics[0], statistics[1], statistics[2], statistics[3]);
        }
        return new TrajectoryStatistics(this);
    }

    /**
     * What reading or writing the file of a native database came to
     */
    static final class FileResult
    {
        /** False when the file could not be read or written, which {@link #error} says */
        final boolean ok;
        /** The number of records the header named (a read) or the file now holds (a write); 0 when not {@link #ok} */
        final int count;
        final String error;

        private FileResult(Object[] result)
        {
            int[] meta = (int[]) result[0];
            this.ok = meta[0] == 0;
            this.count = meta[1];
            this.error = (String) result[1];
        }
    }

    /**
     * Replaces the records of the native database with those of a {@code .vt2} file, each stamped {@code nowMillis}. A
     * file that cannot be read in full leaves the complete records before the fault; one with a bad header leaves the
     * database as it was.
     * @param path The file
     * @param nowMillis The time the records, and the database, are stamped with
     * @return what came of it
     */
    FileResult loadFile(String path, long nowMillis)
    {
        synchronized (lock)
        {
            try
            {
                return new FileResult(NativeTrajectory.databaseLoad(nativeHandle, path, nowMillis));
            }
            finally
            {
                snapshot = null;
            }
        }
    }

    /**
     * Writes the native records to a {@code .vt2} file, beside it first and then renamed over it
     * @param path The file; its folders are made
     * @return what came of it
     */
    FileResult saveFile(String path)
    {
        return new FileResult(NativeTrajectory.databaseSave(nativeHandle, path));
    }

    private static class ScoredTrajectory
    {
        final Trajectory trajectory;
        final double score;

        ScoredTrajectory(Trajectory trajectory, double score)
        {
            this.trajectory = trajectory;
            this.score = score;
        }
    }

    public static class TrajectoryStatistics
    {
        @Getter
        private final int totalCount;
        @Getter
        private final double avgDistance;
        @Getter
        private final double avgDuration;
        @Getter
        private final double avgPointsPerTrajectory;

        /**
         * The statistics Rust summed, in the order and the types the loop below does
         */
        TrajectoryStatistics(int totalCount, double avgDistance, double avgDuration, double avgPointsPerTrajectory)
        {
            this.totalCount = totalCount;
            this.avgDistance = avgDistance;
            this.avgDuration = avgDuration;
            this.avgPointsPerTrajectory = avgPointsPerTrajectory;
        }

        TrajectoryStatistics(TrajectoryDatabase db)
        {
            this.totalCount = db.trajectories.size();

            if (totalCount == 0)
            {
                this.avgDistance = 0;
                this.avgDuration = 0;
                this.avgPointsPerTrajectory = 0;
            }
            else
            {
                double sumDistance = 0;
                double sumDuration = 0;
                double sumPoints = 0;

                for (Trajectory t : db.trajectories)
                {
                    sumDistance += t.getMetadata().getDistance();
                    sumDuration += t.getMetadata().getDuration();
                    sumPoints += t.size();
                }

                this.avgDistance = sumDistance / totalCount;
                this.avgDuration = sumDuration / totalCount;
                this.avgPointsPerTrajectory = sumPoints / totalCount;
            }
        }
    }
}
