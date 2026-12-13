package com.tonic.util;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.jar.JarEntry;
import java.util.jar.JarFile;

public class LauncherVersionUtil {

    private static final class DefaultVersionHolder {
        static final String VALUE = RuneliteConfigUtil.getRuneLiteVersion();
    }
    private static final String PROPERTIES_PATH = "net/runelite/launcher/launcher.properties";
    private static final String VERSION_KEY = "runelite.launcher.version=";

    /**
     * Gets the RuneLite launcher version from the installed JAR file.
     *
     * @return The version string (e.g., "2.7.1") or "0.0.0" if not found
     */
    public static String getLauncherVersion() {
        String defaultVersion = DefaultVersionHolder.VALUE;
        String jarPath = resolveRuneLiteJarPathString(
                System.getProperty("os.name"),
                System.getenv("LOCALAPPDATA"),
                System.getenv("APPDATA"));
        Path p = Paths.get(jarPath);
        if (!Files.exists(p)) {
            return RuneliteConfigUtil.getLauncherVersion();
        }
        return extractVersionFromJarPath(jarPath, defaultVersion);
    }

    public static String getLauncherVersionFor(
            String osName,
            String localAppData,
            String appData,
            String bootstrapUrl,
            String homepageUrl,
            String jarOverridePath) {
        String defaultVersion = RuneliteConfigUtil.getRuneLiteVersion(null, bootstrapUrl);
        String jarPath = (jarOverridePath != null && !jarOverridePath.isEmpty())
                ? jarOverridePath
                : resolveRuneLiteJarPathString(osName, localAppData, appData);

        if (!Files.exists(Paths.get(jarPath))) {
            return RuneliteConfigUtil.getLauncherVersion(homepageUrl);
        }

        return extractVersionFromJarPath(jarPath, defaultVersion);
    }

    public static String resolveRuneLiteJarPathString(String osName, String localAppData, String appData) {
        String lower = osName.toLowerCase();

        if (lower.contains("mac")) {
            return "/Applications/RuneLite.app/Contents/Resources/RuneLite.jar";
        } else if (lower.contains("win")) {
            String resolved = localAppData;
            if (resolved == null) {
                resolved = appData;
                if (resolved != null) {
                    Path appDataPath = Paths.get(resolved).getParent();
                    if (appDataPath != null) {
                        resolved = appDataPath.resolve("Local").toString();
                    }
                }
            }
            if (resolved == null) {
                return "";
            }
            return Paths.get(resolved, "RuneLite", "RuneLite.jar").toString();
        } else {
            return "";
        }
    }

    public static String extractVersionFromJarPath(String jarPath, String defaultVersion) {
        try (JarFile jarFile = new JarFile(Paths.get(jarPath).toFile())) {
            JarEntry entry = jarFile.getJarEntry(PROPERTIES_PATH);

            if (entry == null) {
                return defaultVersion;
            }

            try (InputStream is = jarFile.getInputStream(entry);
                 BufferedReader reader = new BufferedReader(new InputStreamReader(is))) {

                String line;
                while ((line = reader.readLine()) != null) {
                    line = line.trim();
                    if (line.startsWith(VERSION_KEY)) {
                        return line.substring(VERSION_KEY.length()).trim();
                    }
                }
            }
        } catch (IOException e) {
            System.err.println("Failed to read RuneLite version: " + e.getMessage());
        }

        return defaultVersion;
    }

    /**
     * Gets the detected operating system type.
     *
     * @return A string describing the OS (Windows, macOS, Linux, or Unknown)
     */
    public static String getOperatingSystem() {
        String osName = System.getProperty("os.name").toLowerCase();

        if (osName.contains("win")) {
            return "Windows";
        } else if (osName.contains("mac")) {
            return "macOS";
        } else if (osName.contains("nix") || osName.contains("nux") || osName.contains("aix")) {
            return "Linux";
        } else {
            return "Unknown";
        }
    }
}