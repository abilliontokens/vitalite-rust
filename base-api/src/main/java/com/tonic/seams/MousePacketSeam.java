package com.tonic.seams;

import java.io.ByteArrayOutputStream;
import java.io.PrintStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;

/**
 * The mouse packet codec as one seam. The originals are reached by reflection, through what production calls:
 * {@code MousePacketEncoder.encode} and {@code reset}, {@code MousePacketDecoder.decode} and {@code test}, with the
 * constructors of {@code MouseDataPoint}, {@code MouseMovementSequence} and {@code PacketBuffer} and the getters of what
 * they return.
 * <p>
 * Two things the original does are kept out of the answers. The first {@code encode} loads {@code packets.json} and
 * prints {@code Loaded N packet definitions.}, once per JVM; the call runs with the output streams swapped, so no case
 * depends on which one came first. Netty's {@code UnpooledHeapByteBuf} reads out of range with the array's own
 * {@code ArrayIndexOutOfBoundsException}, whose message JDK 11 gives until C2 compiles the read and then leaves out, so
 * the message of an {@code IndexOutOfBoundsException} is not recorded.
 */
public final class MousePacketSeam {
    private static final String MOUSE = "com.tonic.services.mouserecorder.";
    /** The id the decoder's buffers are made with; the decoder never looks at it. */
    private static final int PACKET_ID = 19;

    private static Api api;

    private MousePacketSeam() {
    }

    /**
     * Encodes frames of points one after the other, as the buffer's flush does, each with what the frame before it left
     * in the encoder.
     *
     * @param xs          the x of every point of every frame
     * @param ys          the y of every point
     * @param ts          the time in milliseconds of every point
     * @param frameStarts the index in the arrays of the first point of each frame; a frame ends where the next begins,
     *                    the last at the end of the arrays. Starts must not decrease and must lie within the arrays
     * @return {@code {"frames":[{"packetId":p,"hex":h,"size":n,"consumed":c,"stats":[small,medium,large,xlarge]}|null,...],"error":e}},
     * a frame being null when the original sends no packet; the frames before the first one that throws (an empty frame
     * does) and the exception; or {@code {"invalidInput":...}} for arrays of different lengths or starts out of order
     */
    public static String encodeFrames(int[] xs, int[] ys, long[] ts, int[] frameStarts) {
        if (xs == null || ys == null || ts == null || frameStarts == null || xs.length != ys.length
                || xs.length != ts.length) {
            return invalid("points");
        }
        for (int f = 0; f < frameStarts.length; f++) {
            int end = f + 1 < frameStarts.length ? frameStarts[f + 1] : xs.length;
            if (frameStarts[f] < 0 || frameStarts[f] > end) {
                return invalid("frameStarts");
            }
        }
        StringBuilder sb = new StringBuilder(64 + xs.length * 8).append("{\"frames\":[");
        Throwable failure = null;
        PrintStream out = System.out;
        PrintStream err = System.err;
        PrintStream sink = new PrintStream(new ByteArrayOutputStream(), true);
        System.setOut(sink);
        System.setErr(sink);
        try {
            Api a = api();
            invoke(a.reset, null);
            for (int f = 0; f < frameStarts.length; f++) {
                int end = f + 1 < frameStarts.length ? frameStarts[f + 1] : xs.length;
                List<Object> points = new ArrayList<>(end - frameStarts[f]);
                for (int i = frameStarts[f]; i < end; i++) {
                    points.add(create(a.point, xs[i], ys[i], ts[i]));
                }
                Object packet = invoke(a.encode, null, create(a.sequence, points));
                sb.append(f > 0 ? "," : "").append(packet == null ? "null" : frame(a, packet));
            }
        } catch (Throwable t) {
            failure = t;
        } finally {
            System.setOut(out);
            System.setErr(err);
        }
        return sb.append("],\"error\":").append(failure == null ? "null" : errorOf(failure)).append('}').toString();
    }

    /**
     * Decodes a packet that starts at an offset of its bytes.
     *
     * @param payload     the bytes of the buffer, which is as long as they are
     * @param startOffset where the decoder starts reading
     * @return {@code {"samples":[[x,y,time,dx,dy,dticks,kind],...],"avg":a,"remainder":r,"stats":[small,medium,large,xlarge],"offsetAfter":o,"error":null}},
     * or the exception it ends in with every other field null and no samples
     */
    public static String decodeMouse(byte[] payload, int startOffset) {
        if (payload == null) {
            return invalid("payload");
        }
        Object buffer = null;
        try {
            Api a = api();
            buffer = create(a.buffer, PACKET_ID, payload);
            invoke(a.setOffset, buffer, startOffset);
            Object packet = invoke(a.decode, null, buffer);
            List<?> samples = (List<?>) invoke(a.samples, packet);
            StringBuilder sb = new StringBuilder(96 + samples.size() * 48).append("{\"samples\":[");
            for (int i = 0; i < samples.size(); i++) {
                Object s = samples.get(i);
                sb.append(i > 0 ? ",[" : "[").append(invoke(a.x, s)).append(',').append(invoke(a.y, s)).append(',')
                        .append(invoke(a.time, s)).append(',').append(invoke(a.dx, s)).append(',').append(invoke(a.dy, s))
                        .append(',').append(invoke(a.dticks, s)).append(',')
                        .append(SeamJson.escapeString((String) invoke(a.kind, s))).append(']');
            }
            return sb.append("],\"avg\":").append(invoke(a.avg, packet)).append(",\"remainder\":")
                    .append(invoke(a.remainder, packet)).append(",\"stats\":")
                    .append(stats(a.decodedCounts, invoke(a.decodedStats, packet))).append(",\"offsetAfter\":")
                    .append(invoke(a.getOffset, buffer)).append(",\"error\":null}").toString();
        } catch (Throwable t) {
            return "{\"samples\":[],\"avg\":null,\"remainder\":null,\"stats\":null,\"offsetAfter\":null,\"error\":"
                    + errorOf(t) + "}";
        } finally {
            dispose(buffer);
        }
    }

    /**
     * Asks whether bytes from an offset look like a mouse movement packet.
     *
     * @param payload     the bytes of the buffer, whose writer index is their length
     * @param startOffset where the test starts reading
     * @return {@code {"result":b,"offsetAfter":o,"error":null}}; the test restores the offset it was given
     */
    public static String testMouse(byte[] payload, int startOffset) {
        if (payload == null) {
            return invalid("payload");
        }
        Object buffer = null;
        try {
            Api a = api();
            buffer = create(a.buffer, PACKET_ID, payload);
            invoke(a.setOffset, buffer, startOffset);
            Object result = invoke(a.test, null, buffer);
            return "{\"result\":" + result + ",\"offsetAfter\":" + invoke(a.getOffset, buffer) + ",\"error\":null}";
        } catch (Throwable t) {
            return "{\"result\":null,\"offsetAfter\":null,\"error\":" + errorOf(t) + "}";
        } finally {
            dispose(buffer);
        }
    }

    /** One packet the encoder made, read before its buffer is released. */
    private static String frame(Api a, Object packet) throws Throwable {
        Object buffer = invoke(a.getBuffer, packet);
        try {
            return "{\"packetId\":" + invoke(a.packetId, buffer) + ",\"hex\":" + SeamJson.escapeString(String.valueOf(buffer))
                    + ",\"size\":" + invoke(a.trueLength, buffer) + ",\"consumed\":" + invoke(a.consumed, packet)
                    + ",\"stats\":" + stats(a.encodedCounts, invoke(a.encodedStats, packet)) + "}";
        } finally {
            dispose(buffer);
        }
    }

    private static String stats(Field[] counts, Object stats) throws Throwable {
        return "[" + counts[0].getInt(stats) + "," + counts[1].getInt(stats) + "," + counts[2].getInt(stats) + ","
                + counts[3].getInt(stats) + "]";
    }

    private static String invalid(String what) {
        return "{\"invalidInput\":" + SeamJson.escapeString(what) + "}";
    }

    /** The JSON of an exception, without the message of an out of range read, which JDK 11 does not keep once C2 compiles it. */
    private static String errorOf(Throwable t) {
        return t instanceof IndexOutOfBoundsException
                ? "{\"class\":" + SeamJson.escapeString(t.getClass().getName()) + ",\"message\":null}"
                : SeamJson.errorObject(t);
    }

    private static void dispose(Object buffer) {
        if (buffer != null) {
            try {
                invoke(api().dispose, buffer);
            } catch (Throwable ignored) {
            }
        }
    }

    private static synchronized Api api() throws Exception {
        if (api == null) {
            api = new Api();
        }
        return api;
    }

    private static Object invoke(Method method, Object target, Object... args) throws Throwable {
        try {
            return method.invoke(target, args);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static Object create(Constructor<?> constructor, Object... args) throws Throwable {
        try {
            return constructor.newInstance(args);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    /** The originals' methods, constructors and counters, looked up once. */
    private static final class Api {
        final Method reset;
        final Method encode;
        final Method decode;
        final Method test;
        final Method getBuffer;
        final Method consumed;
        final Method encodedStats;
        final Method packetId;
        final Method trueLength;
        final Method getOffset;
        final Method setOffset;
        final Method dispose;
        final Method samples;
        final Method decodedStats;
        final Method avg;
        final Method remainder;
        final Method x;
        final Method y;
        final Method time;
        final Method dx;
        final Method dy;
        final Method dticks;
        final Method kind;
        final Constructor<?> point;
        final Constructor<?> sequence;
        final Constructor<?> buffer;
        final Field[] encodedCounts;
        final Field[] decodedCounts;

        Api() throws Exception {
            Class<?> encoder = Class.forName(MOUSE + "MousePacketEncoder");
            Class<?> decoder = Class.forName(MOUSE + "MousePacketDecoder");
            Class<?> pointClass = Class.forName(MOUSE + "MouseDataPoint");
            Class<?> sequenceClass = Class.forName(MOUSE + "MouseMovementSequence");
            Class<?> encoded = Class.forName(MOUSE + "EncodedMousePacket");
            Class<?> decoded = Class.forName(MOUSE + "DecodedMousePacket");
            Class<?> sample = Class.forName(MOUSE + "MousePacketDecoder$DecodedSample");
            Class<?> bufferClass = Class.forName("com.tonic.packets.PacketBuffer");
            reset = encoder.getMethod("reset");
            encode = encoder.getMethod("encode", sequenceClass);
            decode = decoder.getMethod("decode", bufferClass);
            test = decoder.getMethod("test", bufferClass);
            getBuffer = encoded.getMethod("getBuffer");
            consumed = encoded.getMethod("getSamplesEncoded");
            encodedStats = encoded.getMethod("getStats");
            packetId = bufferClass.getMethod("getPacketId");
            trueLength = bufferClass.getMethod("getTrueLength");
            getOffset = bufferClass.getMethod("getOffset");
            setOffset = bufferClass.getMethod("setOffset", int.class);
            dispose = bufferClass.getMethod("dispose");
            samples = decoded.getMethod("getSamples");
            decodedStats = decoded.getMethod("getStats");
            avg = decoded.getMethod("getAvgMillisDelta");
            remainder = decoded.getMethod("getRemainderMillisDelta");
            x = sample.getMethod("getX");
            y = sample.getMethod("getY");
            time = sample.getMethod("getTimestampMillis");
            dx = sample.getMethod("getDeltaX");
            dy = sample.getMethod("getDeltaY");
            dticks = sample.getMethod("getDeltaTicks");
            kind = sample.getMethod("getCompressionType");
            point = pointClass.getConstructor(int.class, int.class, long.class);
            sequence = sequenceClass.getConstructor(List.class);
            buffer = bufferClass.getConstructor(int.class, byte[].class);
            encodedCounts = counts(Class.forName(MOUSE + "EncodedMousePacket$CompressionStats"));
            decodedCounts = counts(Class.forName(MOUSE + "DecodedMousePacket$CompressionStats"));
        }

        private static Field[] counts(Class<?> stats) throws Exception {
            return new Field[]{stats.getField("smallDelta"), stats.getField("mediumDelta"), stats.getField("largeDelta"),
                    stats.getField("xlargeDelta")};
        }
    }
}
