package com.tonic.seams;

import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * The rapids as one seam: the reader of the bundled rapids file ({@code SeaRapids}), the tile map the planner looks
 * rapids up in ({@code Rapids}) and the boost the stacks the boat holds go through each tick ({@code RapidsBoost}). The
 * originals are reached by reflection: {@code SeaRapids.parse}, the part of {@code SeaRapids.read} that turns the bytes
 * of a file into patches (the reading of the resource stays in {@code read}); the constructors of {@code Rapids},
 * {@code Rapids.Patch} and {@code RapidsBoost}; and what the planner and the pilot call: {@code at}, {@code isEmpty},
 * {@code patchOf}, {@code stacksOf}, {@code entered} and {@code after}.
 */
public final class RapidsSeam {
    private static final String SAILING = "com.tonic.services.pathfinder.sailing.";
    private static final String SEA = SAILING + "sea.";
    private static final String SEA_RAPIDS = SAILING + "SeaRapids";
    /** The name {@code parse} gives a read that fails; a byte array cannot fail one. */
    private static final String RESOURCE = "rapids.tsv";
    /** The most tiles the patches of one call may cover: far above the real rapids (2,400), and small enough to build in a blink. */
    private static final long MOST_TILES = 1 << 16;
    /** The ints a patch takes in the flat arrays: x, y, size x, size y and stacks. */
    private static final int PATCH = 5;

    /** Where each reflected method sits in the table {@link #methods()} makes. */
    private static final int AT = 0;
    private static final int IS_EMPTY = 1;
    private static final int PATCH_OF = 2;
    private static final int STACKS_OF = 3;
    private static final int ENTERED = 4;
    private static final int AFTER = 5;
    private static final int BOOST_STACKS = 6;
    private static final int BOOST_CLOCK = 7;
    private static final int PARSE = 8;
    private static final int PLACED_X = 9;
    private static final int PLACED_Y = 10;
    private static final int PLACED_SIZE_X = 11;
    private static final int PLACED_SIZE_Y = 12;
    private static final int PLACED_TIER = 13;
    /** Where each reflected constructor sits in the table {@link #constructors()} makes. */
    private static final int NEW_PATCH = 0;
    private static final int NEW_RAPIDS = 1;
    private static final int NEW_BOOST = 2;

    private static Method[] methodTable;
    private static Constructor<?>[] constructorTable;

    private RapidsSeam() {
    }

    /**
     * Reads the text of a rapids file.
     *
     * @param content the file's text, which is read as its UTF-8 bytes
     * @return {@code {"patches":[[x,y,sizeX,sizeY,tier],...],"error":null}} in the file's order, or no patches and the
     * exception the read ends in
     */
    public static String parseTsv(String content) {
        return parse(content.getBytes(StandardCharsets.UTF_8));
    }

    /**
     * Reads a rapids file from its bytes, which need not be UTF-8: the reader replaces what is not.
     *
     * @param tsv the file's bytes
     * @return what {@link #parseTsv} answers
     */
    public static String parseTsvUtf8(byte[] tsv) {
        return parse(tsv);
    }

    /**
     * Looks tiles up in the rapids of some patches.
     *
     * @param flatPatches patches, five ints each (x, y, size x, size y, stacks), in the order they are given to {@code Rapids}
     * @param queryXY     tiles, two ints each
     * @return {@code {"isEmpty":b,"queries":[[packed,patch,stacks],...],"error":null}}, or the exception a patch is refused with
     * ({@code "isEmpty":null}), or {@code {"invalidInput":...}} for arrays of the wrong length or patches that cover more
     * than {@value #MOST_TILES} tiles
     */
    public static String lookup(int[] flatPatches, int[] queryXY) {
        if (flatPatches.length % PATCH != 0) {
            return invalid("patches");
        }
        if (queryXY.length % 2 != 0) {
            return invalid("queries");
        }
        try {
            Method[] api = methods();
            Object rapids = rapids(flatPatches);
            if (rapids == null) {
                return invalid("tiles");
            }
            StringBuilder sb = new StringBuilder(64 + queryXY.length * 12)
                    .append("{\"isEmpty\":").append(invoke(api[IS_EMPTY], rapids)).append(",\"queries\":[");
            for (int i = 0; i < queryXY.length; i += 2) {
                int packed = (Integer) invoke(api[AT], rapids, queryXY[i], queryXY[i + 1]);
                sb.append(i > 0 ? "," : "").append('[').append(packed).append(',').append(invoke(api[PATCH_OF], null, packed))
                        .append(',').append(invoke(api[STACKS_OF], null, packed)).append(']');
            }
            return sb.append("],\"error\":null}").toString();
        } catch (Throwable t) {
            return "{\"isEmpty\":null,\"queries\":[],\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Asks which stacks a boat entering a tile from another is given.
     *
     * @param flatPatches   patches, as {@link #lookup} takes them
     * @param queryPairsXY  moves, four ints each (x and y of the tile the boat is on, then of the tile it was on)
     * @return {@code {"entered":[[here,before,entered],...],"error":null}}, with the packed patch each tile is in, or the
     * exception a patch is refused with, or {@code {"invalidInput":...}} as {@link #lookup} does
     */
    public static String entered(int[] flatPatches, int[] queryPairsXY) {
        if (flatPatches.length % PATCH != 0) {
            return invalid("patches");
        }
        if (queryPairsXY.length % 4 != 0) {
            return invalid("pairs");
        }
        try {
            Method[] api = methods();
            Object rapids = rapids(flatPatches);
            if (rapids == null) {
                return invalid("tiles");
            }
            StringBuilder sb = new StringBuilder(32 + queryPairsXY.length * 8).append("{\"entered\":[");
            for (int i = 0; i < queryPairsXY.length; i += 4) {
                int here = (Integer) invoke(api[AT], rapids, queryPairsXY[i], queryPairsXY[i + 1]);
                int before = (Integer) invoke(api[AT], rapids, queryPairsXY[i + 2], queryPairsXY[i + 3]);
                sb.append(i > 0 ? "," : "").append('[').append(here).append(',').append(before).append(',')
                        .append(invoke(api[ENTERED], null, here, before)).append(']');
            }
            return sb.append("],\"error\":null}").toString();
        } catch (Throwable t) {
            return "{\"entered\":[],\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Takes packed patches apart and asks which stacks entering one from another gives, whatever the ints are.
     *
     * @param hereBefore pairs of ints, the packed patch of the tile the boat is on and of the one it was on
     * @return {@code {"entered":[[patchOfHere,stacksOfHere,patchOfBefore,stacksOfBefore,entered],...]}}
     */
    public static String enteredPacked(int[] hereBefore) {
        if (hereBefore.length % 2 != 0) {
            return invalid("pairs");
        }
        try {
            Method[] api = methods();
            StringBuilder sb = new StringBuilder(32 + hereBefore.length * 16).append("{\"entered\":[");
            for (int i = 0; i < hereBefore.length; i += 2) {
                int here = hereBefore[i];
                int before = hereBefore[i + 1];
                sb.append(i > 0 ? "," : "").append('[').append(invoke(api[PATCH_OF], null, here)).append(',')
                        .append(invoke(api[STACKS_OF], null, here)).append(',').append(invoke(api[PATCH_OF], null, before))
                        .append(',').append(invoke(api[STACKS_OF], null, before)).append(',')
                        .append(invoke(api[ENTERED], null, here, before)).append(']');
            }
            return sb.append("]}").toString();
        } catch (Throwable t) {
            return "{\"entered\":[],\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Takes a boost a tick on.
     *
     * @param stacks  the stacks the boat holds now
     * @param clock   the clock now
     * @param entered the stacks the patch entered this tick gives, 0 for none
     * @return {@code {"packed":p,"stacks":s,"clock":c,"error":null}} with the next boost and its packing, or the exception
     * the boost held now is refused with (all three {@code null})
     */
    public static String boostNext(int stacks, int clock, int entered) {
        try {
            Method[] api = methods();
            Object next = invoke(api[AFTER], create(constructors()[NEW_BOOST], stacks, clock), entered);
            int nextStacks = (Integer) invoke(api[BOOST_STACKS], next);
            int nextClock = (Integer) invoke(api[BOOST_CLOCK], next);
            return "{\"packed\":" + (nextStacks << Byte.SIZE | nextClock) + ",\"stacks\":" + nextStacks + ",\"clock\":"
                    + nextClock + ",\"error\":null}";
        } catch (Throwable t) {
            return "{\"packed\":null,\"stacks\":null,\"clock\":null,\"error\":" + errorOf(t) + "}";
        }
    }

    private static String parse(byte[] bytes) {
        try {
            Method[] api = methods();
            List<?> placed = (List<?>) invoke(api[PARSE], null, new ByteArrayInputStream(bytes), RESOURCE);
            StringBuilder sb = new StringBuilder(32 + placed.size() * 32).append("{\"patches\":[");
            for (int i = 0; i < placed.size(); i++) {
                Object patch = placed.get(i);
                sb.append(i > 0 ? "," : "").append('[').append(invoke(api[PLACED_X], patch)).append(',')
                        .append(invoke(api[PLACED_Y], patch)).append(',').append(invoke(api[PLACED_SIZE_X], patch)).append(',')
                        .append(invoke(api[PLACED_SIZE_Y], patch)).append(',').append(invoke(api[PLACED_TIER], patch)).append(']');
            }
            return sb.append("],\"error\":null}").toString();
        } catch (Throwable t) {
            return "{\"patches\":[],\"error\":" + errorOf(t) + "}";
        }
    }

    /**
     * Makes the tile map of flat patches, each one made by {@code Rapids.Patch}'s constructor, which refuses it unless its
     * sizes are positive and its stacks 1 to 3.
     *
     * @return the map, or null for patches that cover more than {@link #MOST_TILES} tiles, which no case asks for
     */
    private static Object rapids(int[] flat) throws Throwable {
        List<Object> patches = new ArrayList<>(flat.length / PATCH);
        long tiles = 0;
        for (int i = 0; i < flat.length; i += PATCH) {
            patches.add(create(constructors()[NEW_PATCH], flat[i], flat[i + 1], flat[i + 2], flat[i + 3], flat[i + 4]));
            tiles = Math.min(MOST_TILES + 1, tiles + (long) flat[i + 2] * flat[i + 3]);
        }
        return tiles > MOST_TILES ? null : create(constructors()[NEW_RAPIDS], patches);
    }

    private static String invalid(String what) {
        return "{\"invalidInput\":" + SeamJson.escapeString(what) + "}";
    }

    /** The JSON of an exception. An ArrayIndexOutOfBoundsException has no stable message: JDK 11 says "Index N out of bounds for length L" until C2 compiles the code that throws it often, which then throws one without a message. */
    private static String errorOf(Throwable t) {
        Throwable shown = t.getClass() == ArrayIndexOutOfBoundsException.class ? new ArrayIndexOutOfBoundsException() : t;
        return SeamJson.errorObject(shown);
    }

    private static synchronized Method[] methods() throws Exception {
        if (methodTable == null) {
            Class<?> rapids = Class.forName(SEA + "Rapids");
            Class<?> boost = Class.forName(SEA + "RapidsBoost");
            Class<?> seaRapids = Class.forName(SEA_RAPIDS);
            Class<?> placed = Class.forName(SEA_RAPIDS + "$Placed");
            Method[] table = {
                    rapids.getMethod("at", int.class, int.class),
                    rapids.getMethod("isEmpty"),
                    rapids.getMethod("patchOf", int.class),
                    rapids.getMethod("stacksOf", int.class),
                    rapids.getMethod("entered", int.class, int.class),
                    boost.getMethod("after", int.class),
                    boost.getMethod("stacks"),
                    boost.getMethod("clock"),
                    seaRapids.getDeclaredMethod("parse", InputStream.class, String.class),
                    placed.getMethod("x"),
                    placed.getMethod("y"),
                    placed.getMethod("sizeX"),
                    placed.getMethod("sizeY"),
                    placed.getMethod("tier"),
            };
            for (Method method : table) {
                method.setAccessible(true);
            }
            methodTable = table;
        }
        return methodTable;
    }

    private static synchronized Constructor<?>[] constructors() throws Exception {
        if (constructorTable == null) {
            Constructor<?>[] table = {
                    Class.forName(SEA + "Rapids$Patch").getConstructor(int.class, int.class, int.class, int.class, int.class),
                    Class.forName(SEA + "Rapids").getConstructor(List.class),
                    Class.forName(SEA + "RapidsBoost").getConstructor(int.class, int.class),
            };
            for (Constructor<?> constructor : table) {
                constructor.setAccessible(true);
            }
            constructorTable = table;
        }
        return constructorTable;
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
}
