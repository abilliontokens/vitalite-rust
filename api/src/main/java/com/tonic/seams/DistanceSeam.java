package com.tonic.seams;

import com.tonic.util.Distance;

/**
 * Phase 7 seam for the {@code Distance} int overloads. Every export
 * calls the production entry point (the Java original), so the
 * recording holds the originals' answers. The compiled Rust class
 * {@code bytecode_spike.distance} is checked against those originals
 * by {@code rust/tools/bytecode-diff/BytecodeDiff.java} and shares
 * its source with this crate's {@code port.rs}
 * ({@code rust/distance-rs/src/distance.rs}).
 */
public final class DistanceSeam {
    private DistanceSeam() {
    }

    public static int euclidean(int x1, int y1, int x2, int y2) {
        return Distance.euclidean(x1, y1, x2, y2);
    }

    public static int manhattan(int x1, int y1, int x2, int y2) {
        return Distance.manhattan(x1, y1, x2, y2);
    }

    public static int chebyshev(int x1, int y1, int x2, int y2) {
        return Distance.chebyshev(x1, y1, x2, y2);
    }

    public static int diagonal(int x1, int y1, int x2, int y2) {
        return Distance.diagonal(x1, y1, x2, y2);
    }

    public static int euclideanSquared(int x1, int y1, int x2, int y2) {
        return Distance.euclideanSquared(x1, y1, x2, y2);
    }
}
