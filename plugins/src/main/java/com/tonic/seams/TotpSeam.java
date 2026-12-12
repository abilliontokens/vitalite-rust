package com.tonic.seams;

import com.tonic.plugins.authgen.TOTP;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;

public final class TotpSeam {
    private TotpSeam() {
    }

    public static String codeAt(String secret, long nowMillis) {
        PrintStream prevErr = System.err;
        System.setErr(new PrintStream(new ByteArrayOutputStream()));
        try {
            return TOTP.getCode(secret, nowMillis);
        } finally {
            System.setErr(prevErr);
        }
    }
}
