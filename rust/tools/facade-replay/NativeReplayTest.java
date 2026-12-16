package com.tonic.seams;

import org.junit.jupiter.api.Assumptions;

import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Objects;

import static org.junit.jupiter.api.Assertions.assertEquals;

/**
 * The L2 proof of a unit with a native facade, as a test (ADR-019): the unit's recorded cases
 * through its seam with the natives bound, which needs the facade, the typed binding and the port
 * to agree. Skipped, with a message, unless the test JVM was given
 * {@code -Dvitalite.native.lib=<library>}.
 */
public abstract class NativeReplayTest {
    protected static void replay(String crate) throws Exception {
        String library = System.getProperty("vitalite.native.lib");
        Assumptions.assumeTrue(library != null && !library.isEmpty(),
                "skipped: -Dvitalite.native.lib=<vitalite_jni library> replays " + crate
                        + " through the natives");
        Path rust = Paths.get(Objects.requireNonNull(System.getProperty("vitalite.rust.dir"),
                "vitalite.rust.dir, which the Gradle test task sets to the repository's rust folder"));
        FacadeReplay.ReplayResult result = FacadeReplay.replayNative(rust.resolve(crate));
        assertEquals(0, result.mismatched(), () -> result.mismatched() + " of " + result.total
                + " recorded cases of " + crate + " mismatch through the natives:\n  "
                + String.join("\n  ", result.failures));
    }
}
