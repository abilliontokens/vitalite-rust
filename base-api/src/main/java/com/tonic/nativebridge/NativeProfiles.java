package com.tonic.nativebridge;

public final class NativeProfiles {
    private NativeProfiles() {
    }

    /**
     * Opens the encrypted profile store over {@code file}, not yet loaded, as the {@code ProfilesSession}
     * constructor leaves it. The key is resolved here: a {@code base64Key} crosses as the Base64 text the
     * store holds, and a null one derives the key from the live device id (the OS probe, then SHA-256),
     * as {@code ProfilesSession.generateAESKey} computes it.
     *
     * @param file      the profiles.db path
     * @param base64Key the store key as Base64, or null to derive it from the device id
     * @param osType    the OS, as {@code OS} numbers it: 1 Windows, 2 macOS, 3 Linux, 4 unknown
     * @return a handle for {@link #applyOp(long, String)}
     */
    public static native long openStore(String file, String base64Key, int osType);

    /**
     * Runs one operation on an open store, written as the seam's script ops are (for example
     * {@code {"op":"removeLegacy","identifier":"Main"}}).
     *
     * @param handle the store {@link #openStore} opened
     * @param opJson the operation as one JSON document
     * @return {@code {detail, stateJson}}: the operation's detail (its answer for a query or a removal,
     * null where it has none) and the state the store now holds — legacy profiles, Jagex accounts, the
     * load error and the migrated flag, as one JSON document. An operation the store refuses throws as
     * {@code ProfilesSession} throws it.
     */
    public static native Object[] applyOp(long handle, String opJson);
}
