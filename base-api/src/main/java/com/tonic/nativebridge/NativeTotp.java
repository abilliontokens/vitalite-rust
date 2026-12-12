package com.tonic.nativebridge;

public final class NativeTotp {
    private NativeTotp() {
    }

    public static native String getCode(String secret, long nowMillis);
}
