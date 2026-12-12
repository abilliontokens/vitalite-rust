package com.tonic.plugins.authgen;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeTotp;
import lombok.SneakyThrows;
import org.jboss.aerogear.security.otp.Totp;
import org.jboss.aerogear.security.otp.api.Clock;

public class TOTP {
    @SneakyThrows
    public static String getCode(String secret)
    {
        return getCode(secret, System.currentTimeMillis());
    }

    @SneakyThrows
    public static String getCode(String secret, long nowMillis)
    {
        if (NativeBridge.use("totp"))
        {
            return NativeTotp.getCode(secret, nowMillis);
        }
        Clock clock = new Clock(30) {
            @Override
            public long getCurrentInterval()
            {
                return (nowMillis / 1000L) / 30L;
            }
        };
        Totp totp = new Totp(secret, clock);
        return totp.now();
    }
}
