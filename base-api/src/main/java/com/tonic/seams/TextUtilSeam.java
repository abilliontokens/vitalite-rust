package com.tonic.seams;

import com.tonic.util.TextUtil;

import java.util.Arrays;

/**
 * Phase 7 seam for the {@code TextUtil} codecs. Every export calls
 * the production entry point (the Java original) and returns one
 * compact JSON document: {@code {"value":...}} on success (encode
 * exports add {@code "count"}), or
 * {@code {"error":{"class":...,"message":...}}} with the thrown
 * exception's class and message, so the recording holds the
 * originals' answers. The compiled Rust class
 * {@code bytecode_spike.textutil} is checked against those originals
 * by {@code rust/tools/bytecode-diff/BytecodeDiff.java} and shares
 * its source with this crate's {@code port.rs}
 * ({@code rust/text-util-rs/src/textutil.rs}). Encode destinations
 * are allocated by the seam at offset 0 sized to the window (capped
 * at 1,000,000 bytes, far above every generated case);
 * destination-offset and too-small-destination behavior is covered
 * by the facade differential instead.
 */
public final class TextUtilSeam {
    private static final int MAX_SEAM_DEST = 1_000_000;
    public static String decodeCp1252(byte[] bytes, int offset, int length) {
        try {
            return "{\"value\":" + SeamJson.escapeString(TextUtil.decodeStringCp1252(bytes, offset, length)) + "}";
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    public static String decodeUtf8(byte[] bytes, int offset, int length) {
        try {
            return "{\"value\":" + SeamJson.escapeString(TextUtil.decodeUtf8(bytes, offset, length)) + "}";
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    public static String encodeCp1252(String str, int start, int end) {
        try {
            int count = end - start;
            int destSize = count > MAX_SEAM_DEST ? (str == null ? 0 : str.length() + 1) : Math.max(0, count);
            byte[] dest = new byte[destSize];
            int n = TextUtil.encodeStringCp1252(str, start, end, dest, 0);
            byte[] written = n <= 0 ? new byte[0] : Arrays.copyOf(dest, n);
            return "{\"count\":" + n + ",\"bytes\":" + byteList(written) + "}";
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    public static String encodeUtf8(String str) {
        try {
            byte[] dest = str == null ? null : new byte[3 * str.length() + 3];
            int n = TextUtil.encodeUtf8(dest, 0, str);
            return "{\"count\":" + n + ",\"bytes\":" + byteList(Arrays.copyOf(dest, n)) + "}";
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    private static String errorOf(Throwable t) {
        return "{\"class\":" + SeamJson.escapeString(t.getClass().getName())
                + ",\"message\":" + SeamJson.escapeString(t.getMessage()) + "}";
    }

    private static String byteList(byte[] bytes) {
        StringBuilder sb = new StringBuilder("[");
        for (int i = 0; i < bytes.length; i++) {
            if (i > 0) sb.append(',');
            sb.append(bytes[i]);
        }
        return sb.append(']').toString();
    }
}
