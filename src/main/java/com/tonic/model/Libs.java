package com.tonic.model;

import com.tonic.util.ArtifactReader;
import lombok.Getter;
import lombok.Setter;

import java.io.ByteArrayInputStream;
import java.net.URL;
import java.security.cert.Certificate;
import java.security.cert.CertificateFactory;
import java.util.HashMap;
import java.util.Map;

@Getter
@Setter
public class Libs
{
    private final Artifact other = new Artifact();
    private final Artifact runelite = new Artifact();
    private final Artifact gamepack = new Artifact();
    private final Artifact gamepackClean = new Artifact();
    private final Map<String, Certificate[]> classCerts = new HashMap<>();
    private final Map<String, URL> urls = new HashMap<>();

    private Libs() {
    }

    public Libs(URL[] urls) throws Exception {
        ArtifactReader.read(this, urls);
    }

    public static Libs fromHosted(
            String[] rlNames,
            byte[][] rlBytes,
            String[] gpNames,
            byte[][] gpBytes,
            String[] certClasses,
            String[] certJarUrls,
            int[] certCounts,
            byte[][] certDers) throws Exception {
        Libs libs = new Libs();
        if (rlNames != null && rlBytes != null) {
            for (int i = 0; i < rlNames.length; i++) {
                libs.runelite.classes.put(rlNames[i], rlBytes[i]);
            }
        }
        if (gpNames != null && gpBytes != null) {
            for (int i = 0; i < gpNames.length; i++) {
                libs.gamepack.classes.put(gpNames[i], gpBytes[i]);
            }
        }
        if (certClasses != null && certClasses.length > 0) {
            CertificateFactory cf = CertificateFactory.getInstance("X.509");
            int derIdx = 0;
            for (int i = 0; i < certClasses.length; i++) {
                int count = certCounts[i];
                Certificate[] certs = new Certificate[count];
                for (int j = 0; j < count; j++) {
                    certs[j] = cf.generateCertificate(new ByteArrayInputStream(certDers[derIdx++]));
                }
                libs.classCerts.put(certClasses[i], certs);
                libs.urls.put(certClasses[i], new URL(certJarUrls[i]));
            }
        }
        return libs;
    }
    public synchronized byte[] gamepackByName(String name)
    {
        return gamepack.classes.get(name);
    }

    public synchronized byte[] classByName(String className) {
        byte[] classBytes = runelite.classes.get(className);
        if (classBytes != null)
        {
            return classBytes;
        }
        return other.classes.get(className);
    }

    /**
     * Drops the bytes of a gamepack or RuneLite class once it has been defined, as they are never read again.
     *
     * @param className the class name
     */
    public synchronized void release(String className)
    {
        gamepack.classes.remove(className);
        runelite.classes.remove(className);
    }

    /**
     * Drops the classes of the other jars, which are read only to map signer checks at startup; class
     * loading reads those jars from disk.
     */
    public synchronized void releaseOther()
    {
        other.classes.clear();
    }
}
