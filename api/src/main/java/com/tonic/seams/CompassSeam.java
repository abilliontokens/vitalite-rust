package com.tonic.seams;

import com.tonic.services.pathfinder.sailing.sea.Compass;

/**
 * Phase 7 seam for the {@code Compass} int helpers. Every export calls the
 * production entry point, so recording with
 * {@code -Dvitalite.unit.compass=java} captures the Java originals and
 * replaying without it (and with {@code bytecode_spike.compass} on the
 * classpath) captures the compiled Rust bytecode class. {@code bearing}
 * (atan2) and {@code name} (String table) stay Java and are not exported.
 */
public final class CompassSeam {
    private CompassSeam() {
    }

    public static int of(int bearing) {
        return Compass.of(bearing);
    }

    public static int bearingOf(int heading) {
        return Compass.bearingOf(heading);
    }

    public static int shortestArc(int from, int to) {
        return Compass.shortestArc(from, to);
    }
}
