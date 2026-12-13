package com.tonic.seams;

import com.tonic.logging.LogFileManager;
import com.tonic.logging.TimestampedOutputStream;

public final class LogTeeSeam {
    private LogTeeSeam() {
    }

    public static String fileName(long epochMillis, int rotation) {
        return LogFileManager.formatLogFileNameAt(epochMillis, rotation);
    }

    public static String timestamp(long epochMillis) {
        return TimestampedOutputStream.formatTimestampAt(epochMillis);
    }

    public static String rotateNeeded(long size, long lastRotationMillis, long nowMillis) {
        int action = LogFileManager.checkRotationActionAt(size, lastRotationMillis, nowMillis);
        return "{\"rotate\":" + (action != 0) + ",\"resetIndex\":" + (action == 1) + "}";
    }
}
