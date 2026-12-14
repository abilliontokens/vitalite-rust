package com.tonic.services.mouserecorder.trajectory;

import com.tonic.Logger;
import com.tonic.Static;
import com.tonic.services.mouserecorder.MouseDataPoint;

import java.io.*;
import java.util.List;
import java.util.Timer;
import java.util.TimerTask;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Service layer for managing trajectory recording, storage, and persistence.
 * Handles training data lifecycle and provides access to the trajectory database.
 * <p>
 * With the {@code trajectory} unit running natively the database is saved to, and loaded from, {@code trajectories.vt2},
 * which Rust reads and writes. The legacy {@code trajectories.dat} (Java serialization) is then only read: when no
 * {@code .vt2} exists yet it is loaded once by the code below and written out as one, and it is left where it is, so
 * that {@code -Dvitalite.unit.trajectory=java} still finds what it found. With the unit off, or natives not bound, only
 * the {@code .dat} is used, as before.
 */
public class TrajectoryService
{
    private static final TrajectoryDatabase database = new TrajectoryDatabase();
    private static final TrajectoryPacketCapture packetCapture = new TrajectoryPacketCapture(database);
    private static final ExecutorService saveExecutor = Executors.newSingleThreadExecutor();
    private static final String SAVE_PATH = Static.VITA_DIR
            .resolve("data")
            .resolve("trajectories.dat")
            .toString();
    private static final String VT2_PATH = Static.VITA_DIR
            .resolve("data")
            .resolve("trajectories.vt2")
            .toString();
    private static volatile boolean isRecording = false;
    private static final Timer autoSaveTimer = new Timer("TrajectoryAutoSave", true);
    private static final long AUTO_SAVE_INTERVAL_MS = 30_000;
    private static volatile int lastSavedCount = 0;

    static
    {
        loadFromFile();
        startAutoSave();
    }

    public static TrajectoryDatabase getDatabase()
    {
        return database;
    }

    public static TrajectoryPacketCapture getPacketCapture()
    {
        return packetCapture;
    }

    public static int getUnsavedCount()
    {
        return database.getTrajectoryCount() - lastSavedCount;
    }

    public static void startRecording()
    {
        isRecording = true;
        packetCapture.startRecording();
        Logger.info("Trajectory recording started (packet capture enabled)");
    }

    public static void stopRecording()
    {
        isRecording = false;
        packetCapture.stopRecording();
        Logger.info("Trajectory recording stopped");
    }

    public static boolean isRecording()
    {
        return isRecording;
    }

    public static void recordTrajectory(List<MouseDataPoint> points)
    {
        if (points == null || points.isEmpty())
        {
            return;
        }

        if (points.size() < 2)
        {
            return;
        }

        if (!isRecording)
        {
            return;
        }

        database.addTrajectory(points);
    }

    private static void startAutoSave()
    {
        autoSaveTimer.scheduleAtFixedRate(new TimerTask()
        {
            @Override
            public void run()
            {
                if (database.getTrajectoryCount() > 0)
                {
                    saveToFile();
                }
            }
        }, AUTO_SAVE_INTERVAL_MS, AUTO_SAVE_INTERVAL_MS);
    }

    public static void saveToFile()
    {
        saveExecutor.submit(() -> {
            if (database.isNative())
            {
                saveVt2();
                return;
            }

            try
            {
                File file = new File(SAVE_PATH);
                file.getParentFile().mkdirs();

                try (ObjectOutputStream oos = new ObjectOutputStream(new FileOutputStream(file)))
                {
                    List<Trajectory> trajectories = database.getAllTrajectories();
                    oos.writeInt(trajectories.size());

                    for (Trajectory traj : trajectories)
                    {
                        oos.writeObject(traj.getPoints());
                    }

                    lastSavedCount = trajectories.size();
                }
            }
            catch (IOException e)
            {
                Logger.error("Failed to save trajectories: " + e.getMessage());
            }
        });
    }

    /**
     * Writes the database to {@code trajectories.vt2} in Rust, which makes the folder and replaces the file whole. What
     * was saved is counted as saved only once it has been.
     */
    private static void saveVt2()
    {
        TrajectoryDatabase.FileResult result = database.saveFile(VT2_PATH);
        if (result.ok)
        {
            lastSavedCount = result.count;
        }
        else
        {
            Logger.error("Failed to save trajectories: " + result.error);
        }
    }

    public static void loadFromFile()
    {
        if (database.isNative() && new File(VT2_PATH).exists())
        {
            loadVt2();
            return;
        }

        File file = new File(SAVE_PATH);
        if (!file.exists())
        {
            Logger.info("No trajectory data file found");
            return;
        }

        if (loadLegacy(file) && database.isNative())
        {
            migrateToVt2();
        }
    }

    /**
     * Loads {@code trajectories.vt2} in Rust. A file that cannot be read in full leaves the records read before the
     * fault in the database, as a legacy file that fails half way does.
     */
    private static void loadVt2()
    {
        TrajectoryDatabase.FileResult result = database.loadFile(VT2_PATH, System.currentTimeMillis());
        if (result.ok)
        {
            lastSavedCount = result.count;
            Logger.info("Loaded " + result.count + " trajectories");
        }
        else
        {
            Logger.error("Failed to load trajectories: " + result.error);
        }
    }

    /**
     * Reads the legacy {@code trajectories.dat}, which only Java can.
     * @return whether the whole file was read
     */
    private static boolean loadLegacy(File file)
    {
        try (ObjectInputStream ois = new ObjectInputStream(new FileInputStream(file)))
        {
            int count = ois.readInt();
            database.clear();

            for (int i = 0; i < count; i++)
            {
                @SuppressWarnings("unchecked")
                List<MouseDataPoint> points = (List<MouseDataPoint>) ois.readObject();
                database.addTrajectory(points);
            }

            lastSavedCount = count;
            Logger.info("Loaded " + count + " trajectories");
            return true;
        }
        catch (IOException | ClassNotFoundException e)
        {
            Logger.error("Failed to load trajectories: " + e.getMessage());
            return false;
        }
    }

    /**
     * Writes what the legacy file held as {@code trajectories.vt2}, from which it is read from now on. A failure is
     * only logged: the records are in memory, and the legacy file is as it was.
     */
    private static void migrateToVt2()
    {
        TrajectoryDatabase.FileResult result = database.saveFile(VT2_PATH);
        if (result.ok)
        {
            Logger.info("Saved " + result.count + " trajectories as trajectories.vt2");
        }
        else
        {
            Logger.error("Failed to save trajectories: " + result.error);
        }
    }

    public static void clearData()
    {
        database.clear();
        lastSavedCount = 0;
        Logger.info("Trajectory database cleared");
    }

    public static TrajectoryGenerator createGenerator()
    {
        return new TrajectoryGenerator(database);
    }
}
