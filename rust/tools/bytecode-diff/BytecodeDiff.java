import com.tonic.services.pathfinder.objects.VarInt;
import com.tonic.services.pathfinder.sailing.sea.Compass;
import com.tonic.util.Distance;
import com.tonic.util.TextUtil;
import com.tonic.util.WorldPointUtil;
import net.runelite.api.coords.WorldPoint;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.util.Random;

/**
 * Committed JVM differential for the Phase 7 bytecode helpers.
 *
 * <p>Run (JDK 11 single-file launcher, selective-classes dir on the
 * classpath and as the single argument):
 * <pre>java -cp &lt;project classpath&gt;:&lt;selective-classes&gt; \
 *     rust/tools/bytecode-diff/BytecodeDiff.java &lt;selective-classes&gt;</pre>
 *
 * <p>Compares every function of the five {@code bytecode_spike.*}
 * groups against the real Java originals on the compiled classes on
 * the classpath (at the current HEAD the originals are byte-identical
 * to their pre-port versions, so calling them is calling the
 * originals). Sweep families hash each side in its own loop so the
 * JIT cannot fold both sides into one computation; on a hash
 * mismatch a locator pass replays the inputs and exits non-zero on
 * the first mismatch, printing the input. Small families compare
 * per input directly.
 */
public final class BytecodeDiff {
    private static long comparisons;

    private BytecodeDiff() {
    }

    private static void fail(String what, String input, Object expected, Object actual) {
        System.out.println("MISMATCH " + what + " input=" + input
            + " java=" + expected + " rust=" + actual);
        System.exit(1);
    }

    private static long mix(long h, long v) {
        return h * 31 + v;
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 1) {
            System.err.println("usage: BytecodeDiff <selective-classes dir>");
            System.exit(2);
        }
        // Prove the bytecode classes load from the given directory.
        Object loc = bytecode_spike.distance.class
            .getProtectionDomain().getCodeSource().getLocation();
        System.out.println("bytecode_spike.distance loaded from " + loc);

        distanceDxSweep();
        distanceRandomQuadruples();
        worldPointGettersSweep();
        worldPointRandom();
        compassSweep();
        compassShortestArcPairs();
        varIntBands();
        textUtilAllBytesAndUnits();
        textUtilUtf8Corpus();

        System.out.println("BYTECODE DIFF PASS: " + comparisons + " comparisons, 0 mismatches");
    }

    // ---- Distance -------------------------------------------------

    private static void distanceDxSweep() {
        long hJava = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int dx = (int) u;
            hJava = mix(hJava, Distance.euclidean(0, 0, dx, 0));
            hJava = mix(hJava, Distance.euclideanSquared(0, 0, dx, 0));
        }
        long hRust = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int dx = (int) u;
            hRust = mix(hRust, bytecode_spike.distance.euclidean(0, 0, dx, 0));
            hRust = mix(hRust, bytecode_spike.distance.euclideanSquared(0, 0, dx, 0));
        }
        comparisons += 2L * 4294967296L;
        if (hJava != hRust) {
            for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
                int dx = (int) u;
                int e1 = Distance.euclidean(0, 0, dx, 0);
                int e2 = bytecode_spike.distance.euclidean(0, 0, dx, 0);
                if (e1 != e2) fail("euclidean(0,0,dx,0)", "dx=" + dx, e1, e2);
                int s1 = Distance.euclideanSquared(0, 0, dx, 0);
                int s2 = bytecode_spike.distance.euclideanSquared(0, 0, dx, 0);
                if (s1 != s2) fail("euclideanSquared(0,0,dx,0)", "dx=" + dx, s1, s2);
            }
            fail("distance dx sweep hash", "hash", hJava, hRust);
        }
        System.out.println("distance dx sweep: 4294967296 inputs x2 fns ok");
    }

    private static void distanceRandomQuadruples() {
        final int n = 200_000_000;
        long hJava = 0;
        Random r = new Random(42L);
        for (int i = 0; i < n; i++) {
            int x1 = r.nextInt(), y1 = r.nextInt(), x2 = r.nextInt(), y2 = r.nextInt();
            hJava = mix(hJava, Distance.euclidean(x1, y1, x2, y2));
            hJava = mix(hJava, Distance.manhattan(x1, y1, x2, y2));
            hJava = mix(hJava, Distance.chebyshev(x1, y1, x2, y2));
            hJava = mix(hJava, Distance.diagonal(x1, y1, x2, y2));
            hJava = mix(hJava, Distance.euclideanSquared(x1, y1, x2, y2));
        }
        long hRust = 0;
        r = new Random(42L);
        for (int i = 0; i < n; i++) {
            int x1 = r.nextInt(), y1 = r.nextInt(), x2 = r.nextInt(), y2 = r.nextInt();
            hRust = mix(hRust, bytecode_spike.distance.euclidean(x1, y1, x2, y2));
            hRust = mix(hRust, bytecode_spike.distance.manhattan(x1, y1, x2, y2));
            hRust = mix(hRust, bytecode_spike.distance.chebyshev(x1, y1, x2, y2));
            hRust = mix(hRust, bytecode_spike.distance.diagonal(x1, y1, x2, y2));
            hRust = mix(hRust, bytecode_spike.distance.euclideanSquared(x1, y1, x2, y2));
        }
        comparisons += 5L * n;
        if (hJava != hRust) {
            r = new Random(42L);
            for (int i = 0; i < n; i++) {
                int x1 = r.nextInt(), y1 = r.nextInt(), x2 = r.nextInt(), y2 = r.nextInt();
                String in = x1 + "," + y1 + "," + x2 + "," + y2;
                if (Distance.euclidean(x1, y1, x2, y2) != bytecode_spike.distance.euclidean(x1, y1, x2, y2))
                    fail("euclidean", in, Distance.euclidean(x1, y1, x2, y2), bytecode_spike.distance.euclidean(x1, y1, x2, y2));
                if (Distance.manhattan(x1, y1, x2, y2) != bytecode_spike.distance.manhattan(x1, y1, x2, y2))
                    fail("manhattan", in, Distance.manhattan(x1, y1, x2, y2), bytecode_spike.distance.manhattan(x1, y1, x2, y2));
                if (Distance.chebyshev(x1, y1, x2, y2) != bytecode_spike.distance.chebyshev(x1, y1, x2, y2))
                    fail("chebyshev", in, Distance.chebyshev(x1, y1, x2, y2), bytecode_spike.distance.chebyshev(x1, y1, x2, y2));
                if (Distance.diagonal(x1, y1, x2, y2) != bytecode_spike.distance.diagonal(x1, y1, x2, y2))
                    fail("diagonal", in, Distance.diagonal(x1, y1, x2, y2), bytecode_spike.distance.diagonal(x1, y1, x2, y2));
                if (Distance.euclideanSquared(x1, y1, x2, y2) != bytecode_spike.distance.euclideanSquared(x1, y1, x2, y2))
                    fail("euclideanSquared", in, Distance.euclideanSquared(x1, y1, x2, y2), bytecode_spike.distance.euclideanSquared(x1, y1, x2, y2));
            }
            fail("distance random hash", "hash", hJava, hRust);
        }
        System.out.println("distance random quadruples: " + n + " inputs x5 fns ok");
    }

    // ---- WorldPointUtil -------------------------------------------

    private static void worldPointGettersSweep() {
        long hJava = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int c = (int) u;
            hJava = mix(hJava, WorldPointUtil.getCompressedX(c));
            hJava = mix(hJava, WorldPointUtil.getCompressedY(c));
            hJava = mix(hJava, WorldPointUtil.getCompressedPlane(c));
            // fromJagexCoord allocates; its body is the three extractions
            // swept here, and the sampled check below calls it for real.
            hJava = mix(hJava, (c >>> 14) & 0x3FFF);
            hJava = mix(hJava, c & 0x3FFF);
            hJava = mix(hJava, (c >>> 28) & 0x3);
        }
        long hRust = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int c = (int) u;
            hRust = mix(hRust, bytecode_spike.worldpoint.getCompressedX(c));
            hRust = mix(hRust, bytecode_spike.worldpoint.getCompressedY(c));
            hRust = mix(hRust, bytecode_spike.worldpoint.getCompressedPlane(c));
            hRust = mix(hRust, bytecode_spike.worldpoint.jagexX(c));
            hRust = mix(hRust, bytecode_spike.worldpoint.jagexY(c));
            hRust = mix(hRust, bytecode_spike.worldpoint.jagexPlane(c));
        }
        comparisons += 6L * 4294967296L;
        if (hJava != hRust) {
            for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
                int c = (int) u;
                if (WorldPointUtil.getCompressedX(c) != bytecode_spike.worldpoint.getCompressedX(c))
                    fail("getCompressedX", "c=" + c, WorldPointUtil.getCompressedX(c), bytecode_spike.worldpoint.getCompressedX(c));
                if (WorldPointUtil.getCompressedY(c) != bytecode_spike.worldpoint.getCompressedY(c))
                    fail("getCompressedY", "c=" + c, WorldPointUtil.getCompressedY(c), bytecode_spike.worldpoint.getCompressedY(c));
                if (WorldPointUtil.getCompressedPlane(c) != bytecode_spike.worldpoint.getCompressedPlane(c))
                    fail("getCompressedPlane", "c=" + c, WorldPointUtil.getCompressedPlane(c), bytecode_spike.worldpoint.getCompressedPlane(c));
                if (((c >>> 14) & 0x3FFF) != bytecode_spike.worldpoint.jagexX(c))
                    fail("jagexX", "c=" + c, (c >>> 14) & 0x3FFF, bytecode_spike.worldpoint.jagexX(c));
                if ((c & 0x3FFF) != bytecode_spike.worldpoint.jagexY(c))
                    fail("jagexY", "c=" + c, c & 0x3FFF, bytecode_spike.worldpoint.jagexY(c));
                if (((c >>> 28) & 0x3) != bytecode_spike.worldpoint.jagexPlane(c))
                    fail("jagexPlane", "c=" + c, (c >>> 28) & 0x3, bytecode_spike.worldpoint.jagexPlane(c));
            }
            fail("worldpoint sweep hash", "hash", hJava, hRust);
        }
        System.out.println("worldpoint getters sweep: 4294967296 inputs x6 fns ok");
    }

    private static void worldPointRandom() {
        Random r = new Random(1234L);
        int n = 1_000_000;
        for (int i = 0; i < n; i++) {
            int x = r.nextInt(), y = r.nextInt(), z = r.nextInt();
            if (WorldPointUtil.compress(x, y, z) != bytecode_spike.worldpoint.compress(x, y, z))
                fail("compress", x + "," + y + "," + z, WorldPointUtil.compress(x, y, z), bytecode_spike.worldpoint.compress(x, y, z));
            int c = r.nextInt(), m = r.nextInt(), m2 = r.nextInt();
            if (WorldPointUtil.dx(c, m) != bytecode_spike.worldpoint.dx(c, m))
                fail("dx", c + "," + m, WorldPointUtil.dx(c, m), bytecode_spike.worldpoint.dx(c, m));
            if (WorldPointUtil.dy(c, m) != bytecode_spike.worldpoint.dy(c, m))
                fail("dy", c + "," + m, WorldPointUtil.dy(c, m), bytecode_spike.worldpoint.dy(c, m));
            if (WorldPointUtil.dxy(c, m, m2) != bytecode_spike.worldpoint.dxy(c, m, m2))
                fail("dxy", c + "," + m + "," + m2, WorldPointUtil.dxy(c, m, m2), bytecode_spike.worldpoint.dxy(c, m, m2));
            WorldPoint wp = WorldPointUtil.fromCompressed(c);
            WorldPoint jp = WorldPointUtil.fromJagexCoord(c);
            if (wp.getX() != bytecode_spike.worldpoint.getCompressedX(c)
                || wp.getY() != bytecode_spike.worldpoint.getCompressedY(c)
                || wp.getPlane() != bytecode_spike.worldpoint.getCompressedPlane(c))
                fail("fromCompressed getters", "c=" + c, wp.getX() + "," + wp.getY() + "," + wp.getPlane(),
                    bytecode_spike.worldpoint.getCompressedX(c) + "," + bytecode_spike.worldpoint.getCompressedY(c) + "," + bytecode_spike.worldpoint.getCompressedPlane(c));
            if (jp.getX() != bytecode_spike.worldpoint.jagexX(c)
                || jp.getY() != bytecode_spike.worldpoint.jagexY(c)
                || jp.getPlane() != bytecode_spike.worldpoint.jagexPlane(c))
                fail("fromJagexCoord getters", "c=" + c, jp.getX() + "," + jp.getY() + "," + jp.getPlane(),
                    bytecode_spike.worldpoint.jagexX(c) + "," + bytecode_spike.worldpoint.jagexY(c) + "," + bytecode_spike.worldpoint.jagexPlane(c));
            comparisons += 6;
        }
        System.out.println("worldpoint random+sampled originals: " + n + " inputs ok");
    }

    // ---- Compass ---------------------------------------------------

    private static void compassSweep() {
        long hJava = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int b = (int) u;
            hJava = mix(hJava, Compass.of(b));
            hJava = mix(hJava, Compass.bearingOf(b));
        }
        long hRust = 0;
        for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
            int b = (int) u;
            hRust = mix(hRust, bytecode_spike.compass.of(b));
            hRust = mix(hRust, bytecode_spike.compass.bearingOf(b));
        }
        comparisons += 2L * 4294967296L;
        if (hJava != hRust) {
            for (long u = 0; u <= 0xFFFF_FFFFL; u++) {
                int b = (int) u;
                if (Compass.of(b) != bytecode_spike.compass.of(b))
                    fail("of", "bearing=" + b, Compass.of(b), bytecode_spike.compass.of(b));
                if (Compass.bearingOf(b) != bytecode_spike.compass.bearingOf(b))
                    fail("bearingOf", "heading=" + b, Compass.bearingOf(b), bytecode_spike.compass.bearingOf(b));
            }
            fail("compass sweep hash", "hash", hJava, hRust);
        }
        System.out.println("compass of/bearingOf sweep: 4294967296 inputs x2 fns ok");
    }

    private static void compassShortestArcPairs() {
        long hJava = 0;
        for (int from = 0; from < 4096; from++) {
            for (int to = 0; to < 4096; to++) {
                hJava = mix(hJava, Compass.shortestArc(from, to));
            }
        }
        long hRust = 0;
        for (int from = 0; from < 4096; from++) {
            for (int to = 0; to < 4096; to++) {
                hRust = mix(hRust, bytecode_spike.compass.shortestArc(from, to));
            }
        }
        comparisons += 4096L * 4096L;
        if (hJava != hRust) {
            for (int from = 0; from < 4096; from++) {
                for (int to = 0; to < 4096; to++) {
                    if (Compass.shortestArc(from, to) != bytecode_spike.compass.shortestArc(from, to))
                        fail("shortestArc", from + "->" + to, Compass.shortestArc(from, to), bytecode_spike.compass.shortestArc(from, to));
                }
            }
            fail("shortestArc hash", "hash", hJava, hRust);
        }
        Random r = new Random(7L);
        int n = 10_000_000;
        for (int i = 0; i < n; i++) {
            int from = r.nextInt(), to = r.nextInt();
            if (Compass.shortestArc(from, to) != bytecode_spike.compass.shortestArc(from, to))
                fail("shortestArc random", from + "->" + to, Compass.shortestArc(from, to), bytecode_spike.compass.shortestArc(from, to));
        }
        comparisons += n;
        System.out.println("compass shortestArc: 4096x4096 residue pairs + " + n + " random pairs ok");
    }

    // ---- VarInt -----------------------------------------------------

    private static byte[] writeLong(long v) throws Exception {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        VarInt.writeVarLong(new DataOutputStream(out), v);
        return out.toByteArray();
    }

    private static void checkVarLongValue(long v) throws Exception {
        String in = "v=" + v;
        if (VarInt.varLongSize(v) != bytecode_spike.varint.varLongSize(v))
            fail("varLongSize", in, VarInt.varLongSize(v), bytecode_spike.varint.varLongSize(v));
        byte[] encoded = writeLong(v);
        int first = encoded[0] & 0xFF;
        if (first != bytecode_spike.varint.encodeByte(v))
            fail("encodeByte", in, first, bytecode_spike.varint.encodeByte(v));
        if ((v >>> 7) != bytecode_spike.varint.encodeNext(v))
            fail("encodeNext", in, v >>> 7, bytecode_spike.varint.encodeNext(v));
        long decoded = VarInt.readVarLong(new DataInputStream(new ByteArrayInputStream(encoded)));
        if (decoded != v) fail("readVarLong roundtrip (harness)", in, v, decoded);
        long result = 0;
        int shift = 0;
        for (byte b : encoded) {
            long expect = result | ((long) (b & 0x7F) << shift);
            long step = bytecode_spike.varint.decodeStep(result, shift, b);
            if (expect != step)
                fail("decodeStep", in + " result=" + result + " shift=" + shift + " b=" + b, expect, step);
            result = step;
            shift += 7;
            comparisons++;
        }
        comparisons += 3;
    }

    private static void varIntBands() throws Exception {
        long[] bands = new long[64 * 3 + 8];
        int i = 0;
        for (int k = 0; k < 64; k++) {
            bands[i++] = (1L << k) - 1;
            bands[i++] = 1L << k;
            bands[i++] = (1L << k) + 1;
        }
        bands[i++] = Long.MIN_VALUE;
        bands[i++] = Long.MAX_VALUE;
        bands[i++] = -1L;
        bands[i++] = -2L;
        bands[i++] = 0L;
        bands[i++] = 127L;
        bands[i++] = 128L;
        bands[i++] = -128L;
        for (long v : bands) {
            checkVarLongValue(v);
            int iv = (int) v;
            if (VarInt.varIntSize(iv) != bytecode_spike.varint.varIntSize(iv))
                fail("varIntSize", "v=" + iv, VarInt.varIntSize(iv), bytecode_spike.varint.varIntSize(iv));
            comparisons++;
        }
        Random r = new Random(99L);
        int n = 1_000_000;
        for (int j = 0; j < n; j++) {
            checkVarLongValue(r.nextLong());
        }
        System.out.println("varint bands+random: " + (bands.length + n) + " values ok");
    }

    // ---- TextUtil ---------------------------------------------------

    private static String decodeCp1252Composed(byte[] bytes, int offset, int length) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < length; i++) {
            int c = bytecode_spike.textutil.cp1252ByteToChar(bytes[offset + i] & 0xFF);
            if (c != -1) sb.append((char) c);
        }
        return sb.toString();
    }

    private static String decodeUtf8Composed(byte[] bytes, int offset, int length) {
        StringBuilder sb = new StringBuilder();
        int idx = offset;
        int end = offset + length;
        while (idx < end) {
            int avail = end - idx;
            int b1 = bytes[idx] & 0xFF;
            int b2 = idx + 1 < bytes.length ? bytes[idx + 1] & 0xFF : 0;
            int b3 = idx + 2 < bytes.length ? bytes[idx + 2] & 0xFF : 0;
            int b4 = idx + 3 < bytes.length ? bytes[idx + 3] & 0xFF : 0;
            long packed = bytecode_spike.textutil.utf8DecodeOne(b1, b2, b3, b4, avail);
            sb.append((char) (packed & 0xFFFF_FFFFL));
            idx += (int) (packed >> 32);
        }
        return sb.toString();
    }

    private static void checkUtf8Array(byte[] bs, String in) {
        String expect = TextUtil.decodeUtf8(bs, 0, bs.length);
        String actual = decodeUtf8Composed(bs, 0, bs.length);
        if (!expect.equals(actual))
            fail("decodeUtf8", in, escape(expect), escape(actual));
        comparisons++;
    }

    private static String escape(String s) {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c < 0x20 || c > 0x7E) sb.append(String.format("\\u%04x", (int) c));
            else sb.append(c);
        }
        return sb.toString();
    }

    private static void textUtilAllBytesAndUnits() {
        // Every byte value, single and in one array.
        byte[] all = new byte[256];
        for (int b = 0; b < 256; b++) {
            all[b] = (byte) b;
            String expect = TextUtil.decodeStringCp1252(new byte[]{(byte) b}, 0, 1);
            String actual = decodeCp1252Composed(new byte[]{(byte) b}, 0, 1);
            if (!expect.equals(actual))
                fail("decodeStringCp1252 single byte", "b=" + b, escape(expect), escape(actual));
            comparisons++;
            int step = bytecode_spike.textutil.cp1252ByteToChar(b);
            int want = b == 0 ? -1 : expect.isEmpty() ? -1 : expect.charAt(0);
            if (step != want) fail("cp1252ByteToChar", "b=" + b, want, step);
            comparisons++;
        }
        String expectAll = TextUtil.decodeStringCp1252(all, 0, 256);
        String actualAll = decodeCp1252Composed(all, 0, 256);
        if (!expectAll.equals(actualAll))
            fail("decodeStringCp1252 all bytes", "0..255", escape(expectAll), escape(actualAll));
        comparisons++;

        // Every code unit through both encoders, including lone surrogates.
        char[] units = new char[65536];
        for (int i = 0; i < 65536; i++) units[i] = (char) i;
        String allUnits = new String(units);

        byte[] expectCp = new byte[65536];
        int nCp = TextUtil.encodeStringCp1252(allUnits, 0, 65536, expectCp, 0);
        byte[] actualCp = new byte[nCp];
        for (int i = 0; i < 65536; i++) {
            actualCp[i] = (byte) bytecode_spike.textutil.cp1252CharToByte(units[i]);
        }
        for (int i = 0; i < nCp; i++) {
            if (expectCp[i] != actualCp[i])
                fail("encodeStringCp1252 unit", "unit=" + (units[i] & 0xFFFF), expectCp[i], actualCp[i]);
        }
        comparisons += 65536 + 1;

        byte[] expectU8 = new byte[3 * 65536 + 3];
        int nU8 = TextUtil.encodeUtf8(expectU8, 0, allUnits);
        byte[] actualU8 = new byte[nU8];
        int pos = 0;
        for (int i = 0; i < 65536; i++) {
            long packed = bytecode_spike.textutil.utf8EncodeChar(units[i]);
            int count = (int) (packed >> 24);
            for (int k = 0; k < count; k++) {
                actualU8[pos++] = (byte) (packed >> (8 * k));
            }
        }
        if (pos != nU8) fail("encodeUtf8 count", "all units", nU8, pos);
        for (int i = 0; i < nU8; i++) {
            if (expectU8[i] != actualU8[i])
                fail("encodeUtf8 byte", "index=" + i, expectU8[i], actualU8[i]);
        }
        comparisons += 65536 + nU8;
        System.out.println("textutil every byte + every code unit ok");
    }

    private static void textUtilUtf8Corpus() {
        // Every single byte.
        for (int b = 0; b < 256; b++) {
            checkUtf8Array(new byte[]{(byte) b}, "single b=" + b);
        }
        // Structured leads x tails x lengths (truncations are prefixes).
        int[] leads = {0x00, 0x41, 0x7F, 0x80, 0xBF, 0xC0, 0xC1, 0xC2, 0xDF,
            0xE0, 0xE1, 0xEC, 0xED, 0xEE, 0xEF, 0xF0, 0xF4, 0xF5, 0xF7, 0xF8, 0xFF};
        int[] tails = {0x00, 0x3F, 0x40, 0x7F, 0x80, 0xBF, 0xC0, 0xFF};
        for (int b1 : leads) {
            for (int b2 : tails) {
                checkUtf8Array(new byte[]{(byte) b1, (byte) b2}, "pair " + b1 + "," + b2);
                for (int b3 : new int[]{0x00, 0x80, 0xBF}) {
                    checkUtf8Array(new byte[]{(byte) b1, (byte) b2, (byte) b3},
                        "triple " + b1 + "," + b2 + "," + b3);
                    for (int b4 : new int[]{0x00, 0x80, 0xBF}) {
                        // Includes the 4-byte both-branches-65533 quirk
                        // (e.g. f0 9f 98 80 decodes to one U+FFFD char).
                        checkUtf8Array(new byte[]{(byte) b1, (byte) b2, (byte) b3, (byte) b4},
                            "quad " + b1 + "," + b2 + "," + b3 + "," + b4);
                    }
                }
            }
        }
        // Windowed decodes (offset/length inside a larger array).
        byte[] window = {(byte) 0x61, (byte) 0xC3, (byte) 0xA9, (byte) 0xF0,
            (byte) 0x9F, (byte) 0x98, (byte) 0x80, (byte) 0x62};
        for (int off = 0; off < window.length; off++) {
            for (int len = 0; len <= window.length - off; len++) {
                String expect = TextUtil.decodeUtf8(window, off, len);
                String actual = decodeUtf8Composed(window, off, len);
                if (!expect.equals(actual))
                    fail("decodeUtf8 window", "off=" + off + " len=" + len, escape(expect), escape(actual));
                comparisons++;
            }
        }
        // Seeded random arrays.
        Random r = new Random(2024L);
        int n = 200_000;
        for (int i = 0; i < n; i++) {
            int len = r.nextInt(41);
            byte[] bs = new byte[len];
            r.nextBytes(bs);
            checkUtf8Array(bs, "random#" + i + " len=" + len);
        }
        System.out.println("textutil utf8 corpus ok");
    }
}
