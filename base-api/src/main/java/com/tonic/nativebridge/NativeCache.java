package com.tonic.nativebridge;

public final class NativeCache {
    private NativeCache() {
    }

    public static native Object[] fetchMasterIndex(
            String host,
            int port,
            int revision,
            int[] keys,
            int timeoutSeconds);
}
