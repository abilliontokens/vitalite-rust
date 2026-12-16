package com.tonic.vitalite;

/**
 * Gives the startup heap back once the client sits at its login screen.
 *
 * <p>HotSpot sizes the initial heap from the machine's RAM (about 500 MB on a 32 GB machine), and the
 * commit charge counts whether or not the pages are used, although startup leaves about 110 MB live. A
 * full collection resizes the heap against {@code MinHeapFreeRatio} and {@code MaxHeapFreeRatio} and
 * returns the rest, so one is run after the startup garbage (class bytes, jar buffers, patched
 * bytecode) has stopped growing.
 */
final class HeapTrim {
    private static final long DELAY_MILLIS = 15_000L;

    private HeapTrim() {
    }

    /** Runs one full collection after {@link #DELAY_MILLIS} on a daemon thread. */
    static void schedule() {
        Thread trim = new Thread(() -> {
            try {
                Thread.sleep(DELAY_MILLIS);
            } catch (InterruptedException e) {
                return;
            }
            System.gc();
        }, "vitalite-heap-trim");
        trim.setDaemon(true);
        trim.start();
    }
}
