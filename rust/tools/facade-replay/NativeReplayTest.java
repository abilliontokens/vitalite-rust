package com.tonic.seams;

import org.junit.jupiter.api.Assumptions;

import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Objects;
import java.util.function.Predicate;

import static org.junit.jupiter.api.Assertions.assertEquals;

/**
 * The L2 proof of a unit with a native facade, as a test (ADR-019): the unit's recorded cases
 * through its seam with the natives bound, which needs the facade, the typed binding and the port
 * to agree. Skipped, with its reason printed, unless the test JVM was given
 * {@code -Dvitalite.native.lib=<library>}.
 */
public abstract class NativeReplayTest {
    protected static void replay(String crate) throws Exception {
        replay(crate, null);
    }

    /**
     * The same, leaving out the recorded cases {@code leftOut} names: answers that hold only on
     * the system the recording was made on. They are counted in the failure message, never passed.
     */
    protected static void replay(String crate, Predicate<FacadeReplay.Case> leftOut) throws Exception {
        String library = System.getProperty("vitalite.native.lib");
        if (library == null || library.isEmpty()) {
            skip("-Dvitalite.native.lib=<vitalite_jni library> replays " + crate
                    + " through the natives");
        }
        Path rust = Paths.get(Objects.requireNonNull(System.getProperty("vitalite.rust.dir"),
                "vitalite.rust.dir, which the Gradle test task sets to the repository's rust folder"));
        FacadeReplay.ReplayResult result = FacadeReplay.replayNative(rust.resolve(crate), leftOut);
        assertEquals(0, result.mismatched(), () -> result.mismatched() + " of " + result.total
                + " recorded cases of " + crate + " mismatch through the natives"
                + (result.leftOut > 0 ? " (" + result.leftOut + " left out on this system)" : "")
                + ":\n  " + String.join("\n  ", result.failures));
    }

    /** Skips where a recording holds answers that only the JDK on Windows gives. */
    protected static void assumeWindows(String why) {
        if (!isWindows()) {
            skip("the recording holds answers given on Windows only (" + why + ")");
        }
    }

    /**
     * Skips the test. The reason is printed as well as given to JUnit, because Gradle's result
     * files and reports keep the skip but not JUnit's message for it.
     */
    private static void skip(String why) {
        System.out.println("skipped: " + why);
        Assumptions.assumeTrue(false, "skipped: " + why);
    }

    /**
     * Off Windows, for a recorded answer in the JDK's Windows wording of a native error: there a
     * refused connection ends in {@code : no further information}. The same JDK on another system
     * words it differently.
     */
    protected static boolean jdkWordingOfWindows(FacadeReplay.Case recorded) {
        return !isWindows() && recorded.expected != null && recorded.expected.contains(": no further information");
    }

    private static boolean isWindows() {
        return System.getProperty("os.name", "").startsWith("Windows");
    }
}
