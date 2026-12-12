package com.tonic.nativebridge;

public final class NativeBridge {
    private static boolean loaded;

    private NativeBridge() {
    }

    /**
     * Natives are bound by the vitalite executable at start; other launches bind them
     * by loading the library named by {@code vitalite.native.lib}.
     */
    public static synchronized boolean available() {
        if (loaded) {
            return true;
        }
        if (Boolean.getBoolean("vitalite.hosted")) {
            loaded = true;
            return true;
        }
        String lib = System.getProperty("vitalite.native.lib");
        if (lib == null) {
            return false;
        }
        System.load(lib);
        loaded = true;
        return true;
    }

    /**
     * True when unit {@code id} runs its Rust port: natives are bound and
     * {@code vitalite.unit.<id>} is not {@code "java"}.
     */
    public static boolean use(String id) {
        return available() && !"java".equals(System.getProperty("vitalite.unit." + id));
    }
}
