package com.tonic.seams;

import com.tonic.services.pathfinder.objects.VarInt;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;

/**
 * Phase 7 seam for {@code VarInt}. Every export calls the production entry
 * point over in-memory streams, so recording with
 * {@code -Dvitalite.unit.varint=java} captures the Java originals and
 * replaying without it (and with {@code bytecode_spike.varint} on the
 * classpath) captures the compiled Rust bytecode class. Decode failures
 * ({@code EOFException} on truncation, {@code IOException} "VarLong too
 * long") propagate as recorded errors.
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
}
