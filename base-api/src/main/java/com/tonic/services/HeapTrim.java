package com.tonic.services;

import java.util.function.BooleanSupplier;

/**
 * Gives the startup heap back once the client sits at its login screen.
 *
 * <p>HotSpot sizes the initial heap from the machine's RAM (about 500 MB on a 32 GB machine), and the
 * commit charge counts whether or not the pages are used, although startup leaves about 110 MB live. A
 * full collection resizes the heap against {@code MinHeapFreeRatio} and {@code MaxHeapFreeRatio} and
 * returns the rest, so one is run after the startup garbage (class bytes, jar buffers, patched
 * bytecode) has stopped growing.
 *
 * <p>Entering a world also leaves garbage behind that the heap keeps committed for the rest of the
 * session, so each world entry gets one more collection once the world has settled. Under Shenandoah
 * that is a concurrent cycle; under G1 it is a full pause.
 */
public final class HeapTrim {
    private static final long DELAY_MILLIS = 15_000L;
    private static final long WORLD_DELAY_MILLIS = 20_000L;
    private static final long STARTUP_COVER_NANOS = 45_000_000_000L;

    private static volatile long startupTrimNanos;
    private static volatile Thread pendingWorldTrim;

    private HeapTrim() {
    }

    /** Runs one full collection after {@link #DELAY_MILLIS} on a daemon thread. */
    public static void schedule() {
        Thread trim = new Thread(() -> {
            try {
                Thread.sleep(DELAY_MILLIS);
            } catch (InterruptedException e) {
                return;
            }
            System.gc();
            startupTrimNanos = System.nanoTime();
        }, "vitalite-heap-trim");
        trim.setDaemon(true);
        trim.start();
    }

    /**
     * Schedules one collection {@link #WORLD_DELAY_MILLIS} after a world entry, unless the startup
     * trim ran within the last 45 seconds and already covers this entry. The collection runs only
     * if {@code inWorld} then holds. A new entry cancels any world trim still pending, so entries
     * close together produce at most one collection.
     *
     * @param inWorld whether the client is in a world; read on the trim thread
     */
    public static void worldEntered(BooleanSupplier inWorld) {
        if (System.nanoTime() - startupTrimNanos < STARTUP_COVER_NANOS) {
            return;
        }
        Thread trim = new Thread(() -> {
            try {
                Thread.sleep(WORLD_DELAY_MILLIS);
            } catch (InterruptedException e) {
                return;
            }
            if (inWorld.getAsBoolean()) {
                System.gc();
            }
        }, "vitalite-heap-trim");
        trim.setDaemon(true);
        synchronized (HeapTrim.class) {
            if (pendingWorldTrim != null) {
                pendingWorldTrim.interrupt();
            }
            pendingWorldTrim = trim;
        }
        trim.start();
    }
}
