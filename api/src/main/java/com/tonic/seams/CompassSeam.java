package com.tonic.seams;

import com.tonic.services.pathfinder.sailing.sea.Compass;

/**
 * Phase 7 seam for the {@code Compass} int helpers. Every export
 * calls the production entry point (the Java original), so the
 * recording holds the originals' answers. The compiled Rust class
 * {@code bytecode_spike.compass} is checked against those originals
 * by {@code rust/tools/bytecode-diff/BytecodeDiff.java} and shares
 * its source with this crate's {@code port.rs}
 * ({@code rust/compass-rs/src/compass.rs}). {@code bearing} (atan2)
 * and {@code name} (String table) stay Java and are not exported.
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
