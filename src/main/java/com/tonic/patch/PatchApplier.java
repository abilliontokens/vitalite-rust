package com.tonic.patch;

import com.tonic.VitaLite;
import com.tonic.vitalite.Main;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Properties;
import java.util.stream.Stream;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * Applies pre-generated binary patches to bytecode at runtime.
 * Used in production mode to avoid heavy ASM transformation overhead.
 */
public class PatchApplier {
    static final String VERSION_KEY = "runelite.version";
    private static final String CLIENT_JAR_PREFIX = "client-";

    /**
     * Stream patches.zip from resources and apply diffs one-by-one to minimize memory usage.
     * This streaming approach avoids loading all patches into memory at once, reducing peak memory.
     *
     * @throws Exception if patches cannot be loaded or applied
     */
    public static void applyPatches() throws Exception {
        System.out.println("[PatchApplier] Streaming patches from resources...");

        int gamepackApplied = 0;
        int runeliteApplied = 0;

        try (InputStream resourceStream = VitaLite.class.getResourceAsStream("patches.zip")) {
            if (resourceStream == null) {
                throw new RuntimeException("patches.zip not found in resources. Run with --runInjector to generate patches.");
            }

            try (ZipInputStream zis = new ZipInputStream(resourceStream)) {
                ZipEntry entry;
                while ((entry = zis.getNextEntry()) != null) {
                    String name = entry.getName();

                    if (name.equals("metadata.properties")) {
                        Properties metadata = new Properties();
                        metadata.load(zis);
                        checkVersion(metadata.getProperty(VERSION_KEY));
                        zis.closeEntry();
                        continue;
                    }

                    if (entry.isDirectory()) {
                        zis.closeEntry();
                        continue;
                    }

                    // Read diff bytes for this entry only
                    ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                    byte[] chunk = new byte[8192];
                    int bytesRead;
                    while ((bytesRead = zis.read(chunk)) != -1) {
                        buffer.write(chunk, 0, bytesRead);
                    }
                    byte[] diffBytes = buffer.toByteArray();

                    // Parse class name from path (e.g., "gamepack/com/foo/Bar.diff" -> "com.foo.Bar")
                    String className = extractClassName(name);

                    // Apply patch immediately based on type
                    if (name.startsWith("gamepack/")) {
                        byte[] original = Main.LIBS.getGamepack().classes.get(className);
                        if (original == null) {
                            System.err.println("[PatchApplier] Warning: No original bytecode for " + className);
                        } else {
                            byte[] modified = BytecodePatcher.applyDiff(original, diffBytes);
                            Main.LIBS.getGamepack().classes.put(className, modified);
                            gamepackApplied++;
                        }
                    } else if (name.startsWith("runelite/")) {
                        byte[] original = Main.LIBS.getRunelite().classes.get(className);
                        if (original == null) {
                            System.err.println("[PatchApplier] Warning: No original bytecode for " + className);
                        } else {
                            byte[] modified = BytecodePatcher.applyDiff(original, diffBytes);
                            Main.LIBS.getRunelite().classes.put(className, modified);
                            runeliteApplied++;
                        }
                    }

                    // diffBytes will be GC'd before next iteration, keeping memory low
                    zis.closeEntry();
                }
            }
        }

        System.out.println("[PatchApplier] ✓ Applied " + gamepackApplied + " gamepack patches, " +
                          runeliteApplied + " runelite patches");
    }

    public static String[] applyPatchesScenario(
            boolean hasZip,
            byte[] patchesZip,
            String repoDirPath,
            String[] bucketedNames,
            String[] originalsBase64) throws Exception {
        System.out.println("[PatchApplier] Streaming patches from resources...");
        int gamepackApplied = 0;
        int runeliteApplied = 0;

        java.util.Map<String, byte[]> gpMap = new java.util.HashMap<>();
        java.util.Map<String, byte[]> rlMap = new java.util.HashMap<>();
        for (int i = 0; i < bucketedNames.length; i++) {
            byte[] data = java.util.Base64.getDecoder().decode(originalsBase64[i]);
            if (bucketedNames[i].startsWith("gamepack:")) {
                gpMap.put(bucketedNames[i].substring("gamepack:".length()), data);
            } else if (bucketedNames[i].startsWith("runelite:")) {
                rlMap.put(bucketedNames[i].substring("runelite:".length()), data);
            }
        }

        if (!hasZip) {
            throw new RuntimeException("patches.zip not found in resources. Run with --runInjector to generate patches.");
        }

        try (ZipInputStream zis = new ZipInputStream(new java.io.ByteArrayInputStream(patchesZip))) {
            ZipEntry entry;
            while ((entry = zis.getNextEntry()) != null) {
                String name = entry.getName();
                if (name.equals("metadata.properties")) {
                    Properties metadata = new Properties();
                    metadata.load(zis);
                    checkVersionIn(metadata.getProperty(VERSION_KEY), repoDirPath);
                    zis.closeEntry();
                    continue;
                }
                if (entry.isDirectory()) {
                    zis.closeEntry();
                    continue;
                }
                ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                byte[] chunk = new byte[8192];
                int bytesRead;
                while ((bytesRead = zis.read(chunk)) != -1) {
                    buffer.write(chunk, 0, bytesRead);
                }
                byte[] diffBytes = buffer.toByteArray();
                String className = extractClassName(name);
                if (name.startsWith("gamepack/")) {
                    byte[] original = gpMap.get(className);
                    if (original == null) {
                        System.err.println("[PatchApplier] Warning: No original bytecode for " + className);
                    } else {
                        gpMap.put(className, BytecodePatcher.applyDiff(original, diffBytes));
                        gamepackApplied++;
                    }
                } else if (name.startsWith("runelite/")) {
                    byte[] original = rlMap.get(className);
                    if (original == null) {
                        System.err.println("[PatchApplier] Warning: No original bytecode for " + className);
                    } else {
                        rlMap.put(className, BytecodePatcher.applyDiff(original, diffBytes));
                        runeliteApplied++;
                    }
                }
                zis.closeEntry();
            }
        }

        System.out.println("[PatchApplier] \u2713 Applied " + gamepackApplied + " gamepack patches, "
                + runeliteApplied + " runelite patches");

        java.util.List<String> out = new java.util.ArrayList<>();
        out.add(Integer.toString(gamepackApplied));
        out.add(Integer.toString(runeliteApplied));
        java.util.List<String> keys = new java.util.ArrayList<>();
        for (String k : gpMap.keySet()) keys.add("gamepack:" + k);
        for (String k : rlMap.keySet()) keys.add("runelite:" + k);
        java.util.Collections.sort(keys);
        for (String bk : keys) {
            byte[] bytes = bk.startsWith("gamepack:")
                    ? gpMap.get(bk.substring("gamepack:".length()))
                    : rlMap.get(bk.substring("runelite:".length()));
            out.add(bk + "=" + BytecodePatcher.computeHash(bytes));
        }
        return out.toArray(new String[0]);
    }

    private static void checkVersion(String built) throws IOException {
        checkVersionIn(built, Main.REPOSITORY_DIR.toString());
    }

    private static void checkVersionIn(String built, String repoDirPath) throws IOException {
        String found = repositoryVersionIn(repoDirPath);
        if (built != null && found != null && !built.equals(found)) {
            throw new IllegalStateException("patches built for RuneLite " + built + ", found RuneLite " + found);
        }
    }

    static String repositoryVersion() throws IOException {
        return repositoryVersionIn(Main.REPOSITORY_DIR.toString());
    }

    private static String repositoryVersionIn(String repoDirPath) throws IOException {
        List<String> versions = new ArrayList<>();
        try (Stream<Path> files = Files.list(Path.of(repoDirPath))) {
            files.map(file -> file.getFileName().toString())
                    .filter(file -> file.startsWith(CLIENT_JAR_PREFIX) && file.endsWith(".jar"))
                    .forEach(file -> versions.add(file.substring(CLIENT_JAR_PREFIX.length(), file.length() - ".jar".length())));
        }
        return versions.size() == 1 ? versions.get(0) : null;
    }
    public static String extractClassName(String zipEntryName) {
        int firstSlash = zipEntryName.indexOf('/');
        String pathWithoutPrefix = zipEntryName.substring(firstSlash + 1);
        String pathWithoutExtension = pathWithoutPrefix.replace(".diff", "");
        return pathWithoutExtension.replace('/', '.');
    }
}
