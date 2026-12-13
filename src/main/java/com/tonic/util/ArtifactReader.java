package com.tonic.util;

import com.tonic.model.Libs;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.URL;
import java.security.cert.Certificate;
import java.util.Enumeration;
import java.util.jar.JarEntry;
import java.util.jar.JarFile;
import java.util.jar.JarInputStream;

public class ArtifactReader {
    public static void read(Libs libs, URL[] urls) throws Exception {
        read(libs, urls, null);
    }

    public static void read(Libs libs, URL[] urls, String gamepackUrl) throws Exception {
        if (urls == null) {
            return;
        }

        for (URL url : urls) {
            if (url == null) continue;

            try {
                readJarFromUrl(libs, url);
            } catch (IOException e) {
                System.err.println("Error reading JAR from URL: " + url + " - " + e.getMessage());
            }
        }
        readGamepack(libs, gamepackUrl);
    }

    public static String[] listRepoJarPaths(String repoDirPath) throws Exception {
        File[] jarfiles = new File(repoDirPath).listFiles(f ->
                f.getName().endsWith(".jar") &&
                        !f.getName().contains("guice") &&
                        !f.getName().contains("javax") &&
                        !f.getName().contains("guava") &&
                        !f.getName().contains("logback-core") &&
                        !f.getName().contains("logback-classic") &&
                        !f.getName().contains("slf4j-api")
        );
        if (jarfiles == null) {
            throw new Exception();
        }
        String[] paths = new String[jarfiles.length];
        for (int i = 0; i < jarfiles.length; i++) {
            paths[i] = jarfiles[i].getAbsolutePath();
        }
        return paths;
    }

    public static String[] readRepoAndGamepackFlat(String repoDirPath, String gamepackUrl) throws Exception {
        String[] paths = listRepoJarPaths(repoDirPath);
        java.util.Arrays.sort(paths);
        URL[] urls = new URL[paths.length];
        java.util.List<String> out = new java.util.ArrayList<>();
        for (int i = 0; i < paths.length; i++) {
            File f = new File(paths[i]);
            urls[i] = f.toURI().toURL();
            out.add("JAR:" + f.getName());
        }
        java.util.Map<String, byte[]> rlMap = new java.util.HashMap<>();
        java.util.Map<String, byte[]> otherMap = new java.util.HashMap<>();
        java.util.Map<String, byte[]> gpMap = new java.util.HashMap<>();
        java.util.Map<String, Certificate[]> certMap = new java.util.HashMap<>();
        java.util.Map<String, URL> urlMap = new java.util.HashMap<>();
        byte[] buf = new byte[8192];
        for (URL url : urls) {
            if (url == null) continue;
            try {
                File file = new File(url.toURI());
                try (JarFile jarFile = new JarFile(file, true)) {
                    Enumeration<JarEntry> entries = jarFile.entries();
                    while (entries.hasMoreElements()) {
                        JarEntry entry = entries.nextElement();
                        String entryName = entry.getName();
                        if (entry.isDirectory()) continue;
                        ByteArrayOutputStream baos = new ByteArrayOutputStream();
                        try (InputStream is = jarFile.getInputStream(entry)) {
                            int n;
                            while ((n = is.read(buf)) != -1) baos.write(buf, 0, n);
                        }
                        byte[] entryBytes = baos.toByteArray();
                        if (entryName.endsWith(".class")) {
                            String className = entryName.replace('/', '.').substring(0, entryName.length() - 6);
                            Certificate[] certs = entry.getCertificates();
                            if (className.startsWith("net.runelite")) {
                                rlMap.put(className, entryBytes);
                            } else {
                                otherMap.put(className, entryBytes);
                            }
                            if (certs != null) {
                                certMap.put(className, certs);
                                urlMap.put(className, url);
                            }
                        }
                    }
                }
            } catch (IOException e) {
                System.err.println("Error reading JAR from URL: " + url + " - " + e.getMessage());
            }
        }
        URL gpJarUrl = new URL("jar:" + gamepackUrl + "!/");
        try (JarFile jarFile = ((java.net.JarURLConnection) gpJarUrl.openConnection()).getJarFile()) {
            Enumeration<JarEntry> entries = jarFile.entries();
            while (entries.hasMoreElements()) {
                JarEntry entry = entries.nextElement();
                if (!entry.isDirectory() && entry.getName().endsWith(".class") && !entry.getName().contains("/")) {
                    try (InputStream is = jarFile.getInputStream(entry)) {
                        byte[] entryBytes = is.readAllBytes();
                        String className = entry.getName().replace('/', '.').substring(0, entry.getName().length() - 6);
                        gpMap.put(className, entryBytes);
                    }
                }
            }
        }
        java.util.List<String> rlKeys = new java.util.ArrayList<>(rlMap.keySet());
        java.util.Collections.sort(rlKeys);
        for (String k : rlKeys) out.add("RL:" + k + "=" + sha256Hex(rlMap.get(k)));
        java.util.List<String> otherKeys = new java.util.ArrayList<>(otherMap.keySet());
        java.util.Collections.sort(otherKeys);
        for (String k : otherKeys) out.add("OTHER:" + k + "=" + sha256Hex(otherMap.get(k)));
        java.util.List<String> gpKeys = new java.util.ArrayList<>(gpMap.keySet());
        java.util.Collections.sort(gpKeys);
        for (String k : gpKeys) out.add("GP:" + k + "=" + sha256Hex(gpMap.get(k)));
        java.util.List<String> certKeys = new java.util.ArrayList<>(certMap.keySet());
        java.util.Collections.sort(certKeys);
        for (String cls : certKeys) {
            URL u = urlMap.get(cls);
            Certificate[] certs = certMap.get(cls);
            StringBuilder ders = new StringBuilder();
            if (certs != null) {
                for (int j = 0; j < certs.length; j++) {
                    if (j > 0) ders.append(',');
                    ders.append(sha256Hex(certs[j].getEncoded()));
                }
            }
            out.add("CERT:" + cls + "|" + (u == null ? "" : u.toString()) + "|" + ders);
        }
        return out.toArray(new String[0]);
    }

    private static String sha256Hex(byte[] data) throws Exception {
        byte[] d = java.security.MessageDigest.getInstance("SHA-256").digest(data);
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[d.length * 2];
        for (int i = 0; i < d.length; i++) {
            int v = d[i] & 0xFF;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0F];
        }
        return new String(out);
    }
    private static void readJarFromUrl(Libs libs, URL url) throws Exception {
        File file = new File(url.toURI());
        try (JarFile jarFile = new JarFile(file, true)) {
            Enumeration<JarEntry> entries = jarFile.entries();
            while (entries.hasMoreElements()) {
                JarEntry entry = entries.nextElement();
                String entryName = entry.getName();
                if (entry.isDirectory()) continue;

                // Read entry fully to trigger signature verification (for signed jars)
                byte[] entryBytes;
                try (InputStream is = jarFile.getInputStream(entry)) {
                    entryBytes = readAllBytes(is);
                }

                if (entryName.endsWith(".class")) {
                    String className = entryName.replace('/', '.')
                            .substring(0, entryName.length() - 6);
                    Certificate[] certs = entry.getCertificates(); // might be null for unsigned
                    if (className.startsWith("net.runelite")) {
                        libs.getRunelite().classes.put(className, entryBytes);
                        if (certs != null) {
                            libs.getClassCerts().put(className, certs);
                            libs.getUrls().put(className, url);
                        }
                    } else {
                        libs.getOther().classes.put(className, entryBytes);
                        if (certs != null) {
                            libs.getClassCerts().put(className, certs);
                            libs.getUrls().put(className, url);
                        }
                    }
                }
            }
        }
    }

    private static void readJarFromUrl2(Libs libs, URL url) throws IOException {
        try (JarInputStream jarIn = new JarInputStream(url.openStream())) {
            JarEntry entry;

            while ((entry = jarIn.getNextJarEntry()) != null) {
                String entryName = entry.getName();
                if (!entry.isDirectory()) {
                    byte[] entryBytes = readAllBytes(jarIn);

                    if (entryName.endsWith(".class")) {
                        String className = entryName.replace('/', '.')
                                .substring(0, entryName.length() - 6);
                        if(className.startsWith("net.runelite"))
                        {
                            libs.getRunelite().classes.put(className, entryBytes);
                        }
                        else
                        {
                            libs.getOther().classes.put(className, entryBytes);
                        }
                    }
                }
                jarIn.closeEntry();
            }
        }
    }

    private static void readGamepack(Libs libs, String gamepackUrl) throws Exception
    {
        JarFile jarFile;
        if (gamepackUrl != null) {
            URL jarUrl = new URL("jar:" + gamepackUrl + "!/");
            jarFile = ((java.net.JarURLConnection) jarUrl.openConnection()).getJarFile();
        } else {
            jarFile = RuneliteConfigUtil.fetchGamePack();
        }
        try (jarFile)
        {
            Enumeration<JarEntry> entries = jarFile.entries();
            while (entries.hasMoreElements())
            {
                JarEntry entry = entries.nextElement();
                if (!entry.isDirectory() && entry.getName().endsWith(".class") && !entry.getName().contains("/"))
                {
                    try (InputStream is = jarFile.getInputStream(entry))
                    {
                        byte[] entryBytes = is.readAllBytes();
                        String className = entry.getName()
                                .replace('/', '.')
                                .substring(0, entry.getName().length() - 6);
                        libs.getGamepack().classes.put(className, entryBytes);
                    }
                }
            }
        }
    }

    private static byte[] readAllBytes(InputStream input) throws IOException {
        ByteArrayOutputStream baos = new ByteArrayOutputStream();
        byte[] buffer = new byte[8192];
        int bytesRead;

        while ((bytesRead = input.read(buffer)) != -1) {
            baos.write(buffer, 0, bytesRead);
        }

        return baos.toByteArray();
    }
}