package com.tonic.nativebridge;

public final class NativeIdentity {
    private NativeIdentity() {
    }

    /**
     * The hardware id for an OS, as {@code DeviceID.vanillaGetDeviceID} computes it: the OS command is run and its
     * output parsed (Windows: {@code wmic csproduct get UUID}; macOS: {@code system_profiler SPHardwareDataType |
     * awk ...}; Linux: {@code cat /etc/machine-id}), with the Windows fallback to the product UUID when nothing parsed.
     *
     * @param osType the OS, as {@code OS} numbers it: 1 Windows, 2 macOS, 3 Linux, 4 unknown
     * @return the id, {@code "Unknown"} for an OS that is none of 1 to 3
     */
    public static native String vanillaGetDeviceID(int osType);

    /**
     * The parse of an OS's command output, as {@code DeviceID.vanillaWith} parses it: the same three parsers in one
     * crossing.
     *
     * @param osType the OS, as {@code OS} numbers it: 1 Windows, 2 macOS, 3 Linux
     * @param output the command's output lines, each with its newline
     * @return the parsed id; an exception the parser throws is thrown to the caller
     */
    public static native String parse(int osType, String output);
}
