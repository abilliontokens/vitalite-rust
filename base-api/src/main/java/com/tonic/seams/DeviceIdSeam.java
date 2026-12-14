package com.tonic.seams;

import com.tonic.model.DeviceID;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.function.Function;

/**
 * The device id probes as one seam: the three parsers of {@code DeviceID} and the whole probe over a scripted command.
 * The original reaches no process here: the probe is given a {@code run} that answers the command's output, so a case is
 * the OS and the lines the command would print.
 *
 * <p>The parsers and the probe are package-private statics of {@code com.tonic.model}, so they are reached by
 * reflection: nothing of {@code DeviceID}'s public surface changes for the port.
 */
public final class DeviceIdSeam {
    private static final Method PARSE_WINDOWS = method("parseWindows", String.class);
    private static final Method PARSE_MAC = method("parseMac", String.class);
    private static final Method PARSE_LINUX = method("parseLinux", String.class);
    private static final Method VANILLA_WITH = method("vanillaWith", int.class, Function.class);

    private DeviceIdSeam() {
    }

    /**
     * Parses what {@code wmic csproduct get UUID} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseWindows(String output) {
        return answer(PARSE_WINDOWS, output);
    }

    /**
     * Parses what {@code system_profiler SPHardwareDataType | awk ...} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseMac(String output) {
        return answer(PARSE_MAC, output);
    }

    /**
     * Parses what {@code cat /etc/machine-id} prints.
     *
     * @param output the command's output lines, each with its newline
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String parseLinux(String output) {
        return answer(PARSE_LINUX, output);
    }

    /**
     * The whole probe for an OS, the command's output given. The original's Windows fallback (powershell, when nothing
     * parsed) is not run: it is a real product UUID of the machine, which the recording must not hold. A Windows case
     * that would run it answers the unknown id instead, which is the port's documented behaviour too.
     *
     * @param osType     the OS, as {@code OS} numbers it: 1 Windows, 2 macOS, 3 Linux, 4 unknown
     * @param fakeStdout the output the command prints, or null when it cannot run
     * @return the JSON {@code {"value":v,"error":null}} or {@code {"value":null,"error":{class,message}}}
     */
    public static String probe(int osType, String fakeStdout) {
        if (osType == 1 && windowsWouldFallBack(fakeStdout)) {
            return value(DeviceID.UNKNOWN_DEVICE_ID);
        }
        Function<String[], String> run = command -> fakeStdout;
        return answer(VANILLA_WITH, osType, run);
    }

    /** Whether the Windows probe would reach the fallback: the id parsed from the output is empty or unknown. */
    private static boolean windowsWouldFallBack(String output) {
        if (output == null) {
            return true;
        }
        try {
            return answer(PARSE_WINDOWS, output).contains("\"error\":null") == false
                    || answer(PARSE_WINDOWS, output).contains("\"value\":\"\"")
                    || answer(PARSE_WINDOWS, output).contains(DeviceID.UNKNOWN_DEVICE_ID);
        } catch (Exception e) {
            return true;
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

    /**
     * Calls one of the originals and writes its value or the exception it throws as JSON. The reflective call wraps
     * what the original throws in an {@link InvocationTargetException}, whose cause is what a direct call would throw.
     */
    private static String answer(Method method, Object... args) {
        try {
            return value((String) method.invoke(null, args));
        } catch (InvocationTargetException e) {
            return error(e.getCause());
        } catch (Throwable t) {
            return error(t);
        }
    }

    /**
     * One of {@code DeviceID}'s members by name and parameter types. It is package-private, so it is looked up among
     * the declared methods, not the public ones.
     */
    private static Method method(String name, Class<?>... parameterTypes) {
        try {
            Method method = DeviceID.class.getDeclaredMethod(name, parameterTypes);
            method.setAccessible(true);
            return method;
        } catch (NoSuchMethodException e) {
            throw new ExceptionInInitializerError(e);
        }
    }

    private static String value(String value) {
        return "{\"value\":" + (value == null ? "null" : SeamJson.escapeString(value)) + ",\"error\":null}";
    }

    private static String error(Throwable t) {
        return "{\"value\":null,\"error\":{\"class\":" + SeamJson.escapeString(t.getClass().getName())
                + ",\"message\":" + (t.getMessage() == null ? "null" : SeamJson.escapeString(t.getMessage())) + "}}";
    }
}
