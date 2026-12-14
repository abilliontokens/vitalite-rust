package com.tonic.seams;

import com.tonic.model.DeviceID;

import java.util.function.Function;

/**
 * The device id probes as one seam: the three parsers of {@code DeviceID} (package-private statics since the port) and
 * the whole probe over a scripted command. The original reaches no process here: the probe is given a {@code run} that
 * answers the command's output, so a case is the OS and the lines the command would print.
 */
public final class DeviceIdSeam {
    private DeviceIdSeam() {
    }

    /**
     * Parses what {@code wmic csproduct get UUID} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseWindows(String output) {
        try {
            return value(DeviceID.parseWindows(output));
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Parses what {@code system_profiler SPHardwareDataType | awk ...} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseMac(String output) {
        try {
            return value(DeviceID.parseMac(output));
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * Parses what {@code cat /etc/machine-id} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseLinux(String output) {
        try {
            return value(DeviceID.parseLinux(output));
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * The whole probe for an OS, the command's output given (the parser tests included, and the fallback a Windows id
     * that comes out empty or unknown runs: it starts a process, so those cases are the real one).
     *
     * @param osType     the OS, as {@code OS} numbers it: 1 Windows, 2 macOS, 3 Linux, 4 unknown
     * @param fakeStdout the output the command prints, or null when it cannot run
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String probe(int osType, String fakeStdout) {
        try {
            Function<String[], String> run = command -> fakeStdout;
            return value(DeviceID.vanillaWith(osType, run));
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * The words a command line is run as, so a case can check the split: {@code Runtime.exec(String)} splits on spaces
     * and runs no shell.
     *
     * @param command the command line
     * @return the JSON array of the words
     */
    public static String words(String command) {
        StringBuilder json = new StringBuilder("[");
        String[] words = command.trim().split(" ");
        for (int i = 0; i < words.length; i++) {
            json.append(i > 0 ? "," : "").append(SeamJson.escapeString(words[i]));
        }
        return json.append(']').toString();
    }

    private static String value(String value) {
        return "{\"value\":" + (value == null ? "null" : SeamJson.escapeString(value)) + ",\"error\":null}";
    }

    private static String error(Throwable t) {
        return "{\"value\":null,\"error\":{\"class\":" + SeamJson.escapeString(t.getClass().getName())
                + ",\"message\":" + (t.getMessage() == null ? "null" : SeamJson.escapeString(t.getMessage())) + "}}";
    }
}
