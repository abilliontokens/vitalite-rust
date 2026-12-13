package com.tonic.seams;

import com.tonic.util.asm.SignerMapper;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

public final class SignerMapperSeam {
    private SignerMapperSeam() {
    }

    public static String scan(String jarBase64) {
        byte[] jarBytes;
        try {
            jarBytes = Base64.getDecoder().decode(jarBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }

        Set<String> found = new HashSet<>();
        found.add("net.runelite.api.hooks.Callbacks");
        found.add("net.runelite.client.callback.Hooks");
        String errClass = null;
        try (ZipInputStream zis = new ZipInputStream(new ByteArrayInputStream(jarBytes))) {
            ZipEntry entry;
            byte[] buf = new byte[8192];
            while ((entry = zis.getNextEntry()) != null) {
                if (!entry.isDirectory() && entry.getName().endsWith(".class")) {
                    ByteArrayOutputStream baos = new ByteArrayOutputStream();
                    int n;
                    while ((n = zis.read(buf)) != -1) {
                        baos.write(buf, 0, n);
                    }
                    for (String cls : SignerMapper.scanClassBytes(baos.toByteArray())) {
                        found.add(cls);
                    }
                }
                zis.closeEntry();
            }
        } catch (Throwable t) {
            errClass = t.getClass().getName();
        }

        if (errClass != null) {
            return "{\"blacklist\":null,\"errorClass\":" + SeamJson.escapeString(errClass) + "}";
        }
        List<String> sorted = new ArrayList<>(found);
        Collections.sort(sorted);
        StringBuilder sb = new StringBuilder("{\"blacklist\":[");
        for (int i = 0; i < sorted.size(); i++) {
            if (i > 0) sb.append(',');
            sb.append(SeamJson.escapeString(sorted.get(i)));
        }
        sb.append("],\"errorClass\":null}");
        return sb.toString();
    }
}
