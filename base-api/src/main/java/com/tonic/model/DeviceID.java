package com.tonic.model;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeIdentity;
import com.tonic.services.ConfigManager;

import java.io.*;
import java.util.function.Function;

public class DeviceID
{
    public static final String UNKNOWN_DEVICE_ID = "12345678-0000-0000-0000-123456789012";
    private static final ConfigManager cachedUUIDProperties = new ConfigManager("CachedUUID");

    public static String getCachedUUID(String identifier)
    {
        return cachedUUIDProperties.getString(identifier);
    }

    public static void writeCachedUUID(String identifier, String UUID)
    {
        cachedUUIDProperties.setProperty(identifier, UUID);
    }

    public static String vanillaGetDeviceID(int osType)
    {
        if (NativeBridge.use("device-id"))
        {
            return NativeIdentity.vanillaGetDeviceID(osType);
        }
        return vanillaWith(osType, DeviceID::exec);
    }

    /**
     * The device id for an OS from the output of its command, the command run by {@code run}: it is given the words
     * of the command line (as {@code Runtime.exec(String)} splits them) and returns the output lines joined with a
     * newline, one per line read, or {@code null} when the command could not run.
     */
    static String vanillaWith(int osType, Function<String[], String> run)
    {
        String command = "";
        String deviceId = UNKNOWN_DEVICE_ID;
        switch(osType) {
            case 1:
                command = "wmic csproduct get UUID";
                break;
            case 2:
                command = "system_profiler SPHardwareDataType | awk '/UUID/ { print $3; }'";
                break;
            case 3:
                command = "cat /etc/machine-id";
                break;
            default:
                return "Unknown";
        }

        try {
            String output = run.apply(command.trim().split(" "));
            if (output != null) {
                deviceId = parse(osType, output);
            }
        } catch (Exception ignored) {
        }

        if (osType == 1 && (deviceId.isEmpty() || deviceId.equals(UNKNOWN_DEVICE_ID))) {
            deviceId = windowsProductUuid();
        }

        return deviceId;
    }

    /**
     * The UUID line of {@code wmic csproduct get UUID}'s output (its first line is the header), trimmed; a string
     * without a line break throws as {@code substring} does.
     */
    static String parseWindows(String output)
    {
        return output.substring(output.indexOf("\n"), output.length()).trim();
    }

    /**
     * The UUID of {@code system_profiler SPHardwareDataType}'s output: 36 characters from {@code "UUID: "}; a missing
     * marker throws as {@code substring(-1, ...)} does.
     */
    static String parseMac(String output)
    {
        int uuidEndIndex = output.indexOf("UUID: ") + 36;
        return output.substring(output.indexOf("UUID: "), uuidEndIndex).replace("UUID: ", "");
    }

    /**
     * The machine id as a UUID: a 33-character file (with its newline) loses its last character, a 32-character one
     * gains the four dashes; anything else is the unknown id.
     */
    static String parseLinux(String output)
    {
        StringBuilder machineId = new StringBuilder(output);
        if (machineId.length() == 33) {
            machineId = new StringBuilder(machineId.substring(0, machineId.length() - 1));
        }

        if (machineId.length() == 32) {
            machineId.insert(20, "-");
            machineId.insert(16, "-");
            machineId.insert(12, "-");
            machineId.insert(8, "-");
            return machineId.toString();
        }
        return UNKNOWN_DEVICE_ID;
    }

    /**
     * The parse of an OS's output, which the native port of the unit can answer instead: the same three parsers, one
     * crossing. It is not public, so {@code DeviceID}'s surface is unchanged.
     */
    private static String parse(int osType, String output)
    {
        if (NativeBridge.use("device-id"))
        {
            return NativeIdentity.parse(osType, output);
        }
        if (osType == 1) {
            return parseWindows(output);
        } else if (osType == 2) {
            return parseMac(output);
        }
        return parseLinux(output);
    }

    /**
     * Runs a command line the way {@code Runtime.exec(String)} does (no shell, split on spaces), returning its output
     * lines each followed by a newline, or {@code null} when it cannot run.
     */
    private static String exec(String[] command)
    {
        BufferedReader outputReader = null;
        try {
            Process cmdProcess = Runtime.getRuntime().exec(command);
            outputReader = new BufferedReader(new InputStreamReader(cmdProcess.getInputStream()));
            StringBuilder output = new StringBuilder();

            String line;
            while ((line = outputReader.readLine()) != null) {
                output.append(line).append("\n");
            }
            return output.toString();
        } catch (Exception ignored) {
            return null;
        } finally {
            try {
                if (outputReader != null) {
                    outputReader.close();
                }
            } catch (IOException ignored) {
            }
        }
    }

    private static String windowsProductUuid()
    {
        try {
            Process cmdProcess = new ProcessBuilder("powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_ComputerSystemProduct).UUID").redirectErrorStream(true).start();
            try (BufferedReader outputReader = new BufferedReader(new InputStreamReader(cmdProcess.getInputStream()))) {
                String line = outputReader.readLine();
                if (line != null && !line.trim().isEmpty()) {
                    return line.trim();
                }
            }
        } catch (Exception ignored) {
        }
        return UNKNOWN_DEVICE_ID;
    }
}
