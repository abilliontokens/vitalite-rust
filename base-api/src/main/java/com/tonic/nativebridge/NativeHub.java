package com.tonic.nativebridge;

/**
 * The plugin hub: manifest fetch, jar download and hashing, signature and version checks,
 * repository address handling and the state file, over the {@code hub} port. One crossing per
 * fetch, download, hash, check or state read/write (ADR-023); a failure the original throws
 * crosses as its class and message in-band and the facade rebuilds it, except the checks whose
 * originals throw a {@code String}-constructed exception, which the binding throws directly.
 *
 * <p>Text that the port keeps as UTF-16 code units crosses as {@code char[]} so lone surrogates
 * survive; paths, hashes and error texts cross as {@code String}. Single values inside an
 * {@code Object[]} cross as one-element primitive arrays.
 *
 * <p>A state snapshot is one {@code Object[]} holding the whole {@code HubState} mirror:
 * {@code char[][]} repo urls (element null for a null url; the array itself null for a null
 * list) with parallel {@code boolean[]} official and enabled flags; installed entries as parallel
 * {@code char[][]} keys, value-null flags and id/repo/version/sha256/file columns, with the
 * requires lists flattened into one {@code char[][]} plus offset and length ({@code int[]},
 * length -1 for a null list) columns; sequences as parallel {@code char[][]} keys, {@code long[]}
 * values and value-null flags; pending deletes as {@code char[][]}; and the warned flag as a
 * one-element {@code boolean[]}.
 *
 * <p>A fetch result is one {@code Object[]}: a status string, the manifest snapshot or null, the
 * error text as {@code char[]} or null, a {@code boolean[]} of cached and sequence-updated, a
 * {@code long[]} holding the new highest sequence (-1 when unchanged), the state save log lines
 * as {@code char[][]}, and the class and message strings of an exception the original let
 * escape, or nulls. A manifest snapshot is a name {@code char[]}, a one-element {@code long[]}
 * sequence, a one-element {@code boolean[]} plugins-null flag and a one-element {@code int[]}
 * plugin count, then fifteen slots per plugin (id, name, author, description, tags and requires
 * as {@code char[][]} or null, version, minVita, url, sha256, size as a one-element
 * {@code long[]}, source, readme, icon, iconSha256), every text slot null when the manifest
 * gives null.
 */
public final class NativeHub {
    private NativeHub() {
    }

    /**
     * Fetches a repository manifest into {@code cacheDir} under the port's rules, updating the
     * given state snapshot's sequences and state file for the official repository. When the
     * facade's five proxy properties would select a proxy for the manifest address, the status
     * is {@code "proxy"} and nothing was fetched: the port's client connects directly, so the
     * facade keeps the Java path (whose HttpClient honours the JVM's proxy selection) for that
     * call instead.
     */
    public static native Object[] fetchManifest(char[] url, boolean official, String cacheDir, String stateDir,
            long timeoutSeconds, Object[] stateSnapshot, String httpProxyHost, String httpProxyPort,
            String httpsProxyHost, String httpsProxyPort, String httpNonProxyHosts);

    /**
     * Downloads {@code url} to {@code file} as {@code HubFetcher.download} does. The result is
     * {@code {"ok", null, null}}, {@code {"proxy", null, null}} when a selected proxy sends the
     * facade to its Java path, or {@code {"error", class, message}} for the exception the
     * original throws.
     */
    public static native Object[] downloadToFile(char[] url, String file, long timeoutSeconds,
            String httpProxyHost, String httpProxyPort, String httpsProxyHost, String httpsProxyPort,
            String httpNonProxyHosts);

    /**
     * The lowercase hex SHA-256 of a file, as {@code HubFetcher.sha256}: {@code {hash, null,
     * null}} or {@code {null, class, message}} for the exception the original throws.
     */
    public static native Object[] sha256File(String path);

    /**
     * Whether {@code signature} is a valid signature of {@code data} under the given public
     * key, as {@code HubSignature.verify}; a null public key throws its {@code NullPointerException}.
     */
    public static native boolean verifySignature(byte[] data, char[] signature, char[] publicKey);

    /**
     * Compares two versions as {@code HubVersions.compare}, throwing its {@code NumberFormatException}
     * on an overflowing number part.
     */
    public static native int compareVersions(char[] first, char[] second);

    /**
     * Whether {@code version} is at least {@code minimum} as {@code HubVersions.runsOn}.
     */
    public static native boolean runsOnVersion(char[] minimum, char[] version);

    /**
     * Turns what a user typed into a plugins.json address as {@code HubRepo.resolve}, throwing
     * its {@code IllegalArgumentException}.
     */
    public static native char[] resolveRepo(char[] input);

    /**
     * The short list name as {@code HubRepo.label}, or null for a null address.
     */
    public static native char[] repoLabel(char[] url);

    /**
     * Reads and normalizes {@code state.json} in {@code dir} as {@code HubState.readIn} does:
     * {@code {snapshot, logLines}} with the log lines {@code Logger.error} would print.
     */
    public static native Object[] readState(String dir);

    /**
     * Writes the snapshot as {@code state.json} in {@code dir} as {@code HubState.saveTo} does
     * and returns the log lines its failures print (none on success).
     */
    public static native char[][] saveState(String dir, Object[] stateSnapshot);
}
