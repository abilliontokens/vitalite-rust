package com.tonic.services.pathfinder.objects;

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;

/**
 * Variable-length integer encoding for space-efficient storage.
 * Uses 1-5 bytes for ints, 1-9 bytes for longs (vs fixed 4/8 bytes).
 */
public class VarInt {

    // Phase 7: the encode/decode step arithmetic and size loops run their
    // Rust originals compiled to JVM bytecode (bytecode_spike.varint) when
    // that class is present and vitalite.unit.varint is not "java";
    // otherwise the Java bodies run unchanged. The stream loops stay here
    // (streams are objects); presence is checked once and the holder class
    // is only initialised on first use, so a jar without the generated
    // classes never loads it.
    private static boolean useBytecode()
    {
        return Bytecode.PRESENT && !"java".equals(System.getProperty("vitalite.unit.varint"));
    }

    private static final class Bytecode
    {
        static final boolean PRESENT;
        static final MethodHandle VAR_INT_SIZE;
        static final MethodHandle VAR_LONG_SIZE;
        static final MethodHandle ENCODE_BYTE;
        static final MethodHandle ENCODE_NEXT;
        static final MethodHandle DECODE_STEP;

        static
        {
            boolean present = false;
            MethodHandle varIntSize = null;
            MethodHandle varLongSize = null;
            MethodHandle encodeByte = null;
            MethodHandle encodeNext = null;
            MethodHandle decodeStep = null;
            try
            {
                Class<?> cls = Class.forName("bytecode_spike.varint");
                MethodHandles.Lookup lookup = MethodHandles.lookup();
                varIntSize = lookup.findStatic(cls, "varIntSize", MethodType.methodType(int.class, int.class));
                varLongSize = lookup.findStatic(cls, "varLongSize", MethodType.methodType(int.class, long.class));
                encodeByte = lookup.findStatic(cls, "encodeByte", MethodType.methodType(int.class, long.class));
                encodeNext = lookup.findStatic(cls, "encodeNext", MethodType.methodType(long.class, long.class));
                decodeStep = lookup.findStatic(cls, "decodeStep", MethodType.methodType(long.class, long.class, int.class, int.class));
                present = true;
            }
            catch (Throwable t)
            {
                varIntSize = null;
                varLongSize = null;
                encodeByte = null;
                encodeNext = null;
                decodeStep = null;
            }
            PRESENT = present;
            VAR_INT_SIZE = varIntSize;
            VAR_LONG_SIZE = varLongSize;
            ENCODE_BYTE = encodeByte;
            ENCODE_NEXT = encodeNext;
            DECODE_STEP = decodeStep;
        }

        static int callVarIntSize(int value)
        {
            try
            {
                return (int) VAR_INT_SIZE.invokeExact(value);
            }
            catch (Throwable t)
            {
                throw new AssertionError("bytecode_spike.varint call failed", t);
            }
        }

        static int callVarLongSize(long value)
        {
            try
            {
                return (int) VAR_LONG_SIZE.invokeExact(value);
            }
            catch (Throwable t)
            {
                throw new AssertionError("bytecode_spike.varint call failed", t);
            }
        }

        static int callEncodeByte(long value)
        {
            try
            {
                return (int) ENCODE_BYTE.invokeExact(value);
            }
            catch (Throwable t)
            {
                throw new AssertionError("bytecode_spike.varint call failed", t);
            }
        }

        static long callEncodeNext(long value)
        {
            try
            {
                return (long) ENCODE_NEXT.invokeExact(value);
            }
            catch (Throwable t)
            {
                throw new AssertionError("bytecode_spike.varint call failed", t);
            }
        }

        static long callDecodeStep(long result, int shift, int b)
        {
            try
            {
                return (long) DECODE_STEP.invokeExact(result, shift, b);
            }
            catch (Throwable t)
            {
                throw new AssertionError("bytecode_spike.varint call failed", t);
            }
        }
    }

    /**
     * Writes a variable-length integer.
     * Small numbers use fewer bytes.
     */
    public static void writeVarInt(DataOutputStream dos, int value) throws IOException {
        writeVarLong(dos, value & 0xFFFFFFFFL);
    }

    /**
     * Reads a variable-length integer.
     */
    public static int readVarInt(DataInputStream dis) throws IOException {
        return (int) readVarLong(dis);
    }

    /**
     * Writes a variable-length long.
     * Uses 1 byte for 0-127, 2 bytes for 0-16383, etc.
     */
    public static void writeVarLong(DataOutputStream dos, long value) throws IOException {
        if (useBytecode()) {
            while (true) {
                int b = Bytecode.callEncodeByte(value);
                if ((value & ~0x7FL) == 0) {
                    dos.writeByte(b);
                    return;
                }
                dos.writeByte(b);
                value = Bytecode.callEncodeNext(value);
            }
        }
        while (true) {
            if ((value & ~0x7FL) == 0) {
                dos.writeByte((int) value);
                return;
            } else {
                dos.writeByte((int) ((value & 0x7F) | 0x80));
                value >>>= 7;
            }
        }
    }

    /**
     * Reads a variable-length long.
     */
    public static long readVarLong(DataInputStream dis) throws IOException {
        if (useBytecode()) {
            long result = 0;
            int shift = 0;
            while (true) {
                byte b = dis.readByte();
                result = Bytecode.callDecodeStep(result, shift, b);
                if ((b & 0x80) == 0) return result;
                shift += 7;
                if (shift >= 64) throw new IOException("VarLong too long");
            }
        }
        long result = 0;
        int shift = 0;
        while (true) {
            byte b = dis.readByte();
            result |= (long) (b & 0x7F) << shift;
            if ((b & 0x80) == 0) {
                return result;
            }
            shift += 7;
            if (shift >= 64) {
                throw new IOException("VarLong too long");
            }
        }
    }

    /**
     * Calculates size of a VarInt in bytes (1-5).
     */
    public static int varIntSize(int value) {
        if (useBytecode()) return Bytecode.callVarIntSize(value);
        return varLongSize(value & 0xFFFFFFFFL);
    }

    /**
     * Calculates size of a VarLong in bytes (1-9).
     */
    public static int varLongSize(long value) {
        if (useBytecode()) return Bytecode.callVarLongSize(value);
        int size = 1;
        while ((value & ~0x7FL) != 0) {
            size++;
            value >>>= 7;
        }
        return size;
    }
}