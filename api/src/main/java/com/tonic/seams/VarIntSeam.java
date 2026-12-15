package com.tonic.seams;

import com.tonic.services.pathfinder.objects.VarInt;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;

/**
 * Phase 7 seam for {@code VarInt}. Every export calls the production
 * entry point (the Java original) over in-memory streams, so the
 * recording holds the originals' answers. The compiled Rust class
 * {@code bytecode_spike.varint} is checked against those originals
 * by {@code rust/tools/bytecode-diff/BytecodeDiff.java} and shares
 * its source with this crate's {@code port.rs}
 * ({@code rust/varint-rs/src/varint.rs}). {@code encodeByte},
 * {@code encodeNext} and {@code decodeStep} are the scalar steps of
 * the {@code writeVarLong}/{@code readVarLong} loops. Decode failures
 * ({@code EOFException} on truncation, {@code IOException} "VarLong
 * too long") propagate as recorded errors.
 */
public final class VarIntSeam {
    private VarIntSeam() {
    }

    public static byte[] encodeInt(int value) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        VarInt.writeVarInt(new DataOutputStream(out), value);
        return out.toByteArray();
    }

    public static byte[] encodeLong(long value) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        VarInt.writeVarLong(new DataOutputStream(out), value);
        return out.toByteArray();
    }

    public static int decodeInt(byte[] bytes) throws IOException {
        return VarInt.readVarInt(new DataInputStream(new ByteArrayInputStream(bytes)));
    }

    public static long decodeLong(byte[] bytes) throws IOException {
        return VarInt.readVarLong(new DataInputStream(new ByteArrayInputStream(bytes)));
    }

    public static int varIntSize(int value) {
        return VarInt.varIntSize(value);
    }

    public static int varLongSize(long value) {
        return VarInt.varLongSize(value);
    }

    public static int encodeByte(long value) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        VarInt.writeVarLong(new DataOutputStream(out), value);
        return out.toByteArray()[0] & 0xFF;
    }

    public static long encodeNext(long value) {
        return value >>> 7;
    }

    public static long decodeStep(long result, int shift, int b) {
        return result | ((long) (b & 0x7F) << shift);
    }
}
