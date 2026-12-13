package com.tonic.seams;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.PrintStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;

/**
 * The packet definitions of {@code packets.json} and what is done with them, as one seam: {@code createBuffer},
 * {@code analyze} and {@code prettify} of {@code PacketMapReader}, over its real definitions. The originals are reached
 * by reflection, through what production calls plus the constructor of {@code PacketBuffer}: the reader keeps what it
 * loaded in statics, which a bridge refuses an export to reach by a direct call. Every answer carries the SHA-256 of
 * the {@code packets.json} the original read ({@code store}), so a stale copy of it in the port cannot match.
 * <p>
 * Out of what the original does, four things stay out of the answers. The first call loads the definitions and prints
 * {@code Loaded N packet definitions.}, once per JVM, and Netty reports its platform once: both happen with the output
 * streams swapped and are not returned, so no case depends on which came first. An out of range read or write is the
 * array's own {@code ArrayIndexOutOfBoundsException}, whose message JDK 11 gives until C2 compiles the access, as it
 * does a {@code NullPointerException}'s: those two classes are returned without their message. {@code get(String)}
 * reads the live client's revision, which a headless run lacks, so the entry is found by name and the call's revision.
 * <p>
 * What {@code prettify} needs besides the definitions: {@code Static.getVitaConfig().shouldLogNames()} for every
 * argument that is not a literal, and, when it is true (its default), {@code StaticIntFinder.find} over the gameval
 * {@code InterfaceID}, {@code ItemID} and {@code ObjectID} of the RuneLite API for arguments named like a widget, an
 * item or an object. {@code Static}'s class initialiser builds a {@code ConfigManager} over
 * {@code ~/.runelite/vitalite/VitaLiteOptions}, which it creates when it is missing. The seam therefore initialises
 * {@code Static} once with {@code user.home} pointing at a scratch folder that holds {@code logNames=false}, restores
 * {@code user.home} and deletes the folder, so nothing under {@code ~/.runelite} is read or written, and the names
 * stay numbers. The reflective gameval lookups are formatting that stays Java.
 */
public final class PacketMapSeam {
    private static final String PACKETS = "com.tonic.packets.";

    private static Api api;

    private PacketMapSeam() {
    }

    /**
     * Builds a packet from the entry called {@code packetName} that applies to {@code clientVersion}.
     *
     * @param argNames the names of the values the caller has, as the mixin's map keys them
     * @param argKinds per name {@code int}, {@code long}, {@code string}, {@code boolean} (a {@code Boolean}, which
     *                 writes nothing) or {@code absent} (no entry in the map); the arrays after it are parallel to it
     * @return {@code {"store":s,"packetId":p,"trueLength":t,"hex":h,"offset":o,"error":e,"stdout":[],"stderr":[]}};
     * {@code packetId}, {@code trueLength}, {@code hex} and {@code offset} are null, and {@code error} the exception,
     * when the original throws (an unknown name is its {@code createBuffer(null)}); or {@code {"invalidInput":...}}
     * for arrays of different lengths or a kind that is none of the five
     */
    public static String createBuffer(String packetName, int clientVersion, String[] argNames, String[] argKinds,
                                      int[] intValues, long[] longValues, String[] stringValues) {
        String bad = badCreate(packetName, argNames, argKinds, intValues, longValues, stringValues);
        if (bad != null) {
            return invalid(bad);
        }
        return run(false, a -> {
            Map<String, Object> args = new HashMap<>();
            for (int i = 0; i < argNames.length; i++) {
                switch (argKinds[i]) {
                    case "int":
                        args.put(argNames[i], intValues[i]);
                        break;
                    case "long":
                        args.put(argNames[i], longValues[i]);
                        break;
                    case "string":
                        args.put(argNames[i], stringValues[i]);
                        break;
                    case "boolean":
                        args.put(argNames[i], Boolean.TRUE);
                        break;
                    default:
                        break;
                }
            }
            Object entry = null;
            for (Object e : (List<?>) invoke(a.get, null)) {
                if (packetName.equals(invoke(a.entryName, e)) && (Boolean) invoke(a.appliesTo, e, clientVersion)) {
                    entry = e;
                    break;
                }
            }
            Object buffer = null;
            try {
                buffer = invoke(a.createBuffer, null, entry, args);
                return "\"packetId\":" + invoke(a.packetId, buffer) + ",\"trueLength\":" + invoke(a.trueLength, buffer)
                        + ",\"hex\":" + SeamJson.escapeString(String.valueOf(buffer)) + ",\"offset\":"
                        + invoke(a.offset, buffer) + ",\"error\":null";
            } catch (Throwable t) {
                return "\"packetId\":null,\"trueLength\":null,\"hex\":null,\"offset\":null,\"error\":" + errorOf(t);
            } finally {
                dispose(a, buffer);
            }
        });
    }

    /**
     * Reads the packet {@code packetId} out of a fresh buffer of {@code payload}, as {@code PacketMapReader.analyze}.
     *
     * @return {@code {"store":s,"name":n,"fields":{name:value,...},"offsetAfter":o,"error":e,"stdout":[],"stderr":[]}} with
     * the fields sorted by name; the name and fields are null for an id no entry has (the original returns null) and
     * when it throws, and then {@code offsetAfter} is where the read stopped
     */
    public static String analyze(int packetId, byte[] payload) {
        if (payload == null) {
            return invalid("payload");
        }
        return run(false, a -> {
            Object buffer = a.newBuffer.newInstance(packetId, payload);
            try {
                Object definition = invoke(a.analyze, null, buffer);
                return "\"name\":" + (definition == null ? "null" : SeamJson.escapeString((String) invoke(a.defName, definition)))
                        + ",\"fields\":" + (definition == null ? "null"
                        : SeamJson.toJson(new TreeMap<>((Map<?, ?>) invoke(a.defMap, definition))))
                        + ",\"offsetAfter\":" + invoke(a.offset, buffer) + ",\"error\":null";
            } catch (Throwable t) {
                return "\"name\":null,\"fields\":null,\"offsetAfter\":" + invoke(a.offset, buffer) + ",\"error\":"
                        + errorOf(t);
            } finally {
                dispose(a, buffer);
            }
        });
    }

    /**
     * Formats the packet {@code packetId} of a fresh buffer of {@code payload}, as {@code PacketMapReader.prettify}
     * does with names off (see the class comment).
     *
     * @return {@code {"store":s,"text":t,"offsetAfter":o,"error":e,"stdout":[],"stderr":[]}}; the text is null when the
     * original throws, and {@code offsetAfter} is where the read stopped
     */
    public static String prettify(int packetId, byte[] payload) {
        if (payload == null) {
            return invalid("payload");
        }
        return run(true, a -> {
            Object buffer = a.newBuffer.newInstance(packetId, payload);
            try {
                return "\"text\":" + SeamJson.escapeString((String) invoke(a.prettify, null, buffer))
                        + ",\"offsetAfter\":" + invoke(a.offset, buffer) + ",\"error\":null";
            } catch (Throwable t) {
                return "\"text\":null,\"offsetAfter\":" + invoke(a.offset, buffer) + ",\"error\":" + errorOf(t);
            } finally {
                dispose(a, buffer);
            }
        });
    }

    private static String badCreate(String name, String[] names, String[] kinds, int[] ints, long[] longs,
                                    String[] strings) {
        if (name == null || names == null || kinds == null || ints == null || longs == null || strings == null) {
            return "arguments";
        }
        int n = names.length;
        if (kinds.length != n || ints.length != n || longs.length != n || strings.length != n) {
            return "lengths";
        }
        for (int i = 0; i < n; i++) {
            if (names[i] == null) {
                return "argNames";
            }
            if (kinds[i] == null || !kinds[i].matches("int|long|string|boolean|absent")) {
                return "argKinds";
            }
            if (kinds[i].equals("string") && strings[i] == null) {
                return "stringValues";
            }
        }
        return null;
    }

    private static String invalid(String what) {
        return "{\"invalidInput\":" + SeamJson.escapeString(what) + "}";
    }

    /** The JSON of an exception, without the message of one the VM raises itself, which C2 stops giving. */
    private static String errorOf(Throwable t) {
        return t instanceof IndexOutOfBoundsException || t instanceof NullPointerException
                ? "{\"class\":" + SeamJson.escapeString(t.getClass().getName()) + ",\"message\":null}"
                : SeamJson.errorObject(t);
    }

    private static void dispose(Api a, Object buffer) {
        if (buffer != null) {
            try {
                invoke(a.dispose, buffer);
            } catch (Throwable ignored) {
                // a buffer that was not made
            }
        }
    }

    /** What an answer is made of, once the originals are ready: its fields, up to {@code stdout}. */
    private interface Body {
        String fields(Api api) throws Throwable;
    }

    /** Runs {@code body} with the output streams swapped and closes the answer with what was printed. */
    private static String run(boolean names, Body body) {
        Api a = api(names);
        PrintStream out = System.out;
        PrintStream err = System.err;
        ByteArrayOutputStream printed = new ByteArrayOutputStream();
        ByteArrayOutputStream failed = new ByteArrayOutputStream();
        System.setOut(new PrintStream(printed, true, StandardCharsets.UTF_8));
        System.setErr(new PrintStream(failed, true, StandardCharsets.UTF_8));
        try {
            return "{\"store\":" + a.store + "," + body.fields(a) + ",\"stdout\":" + lines(printed) + ",\"stderr\":"
                    + lines(failed) + "}";
        } catch (Throwable t) {
            throw new IllegalStateException(t);
        } finally {
            System.setOut(out);
            System.setErr(err);
        }
    }

    private static String lines(ByteArrayOutputStream raw) {
        String text = raw.toString(StandardCharsets.UTF_8);
        StringBuilder sb = new StringBuilder("[");
        if (!text.isEmpty()) {
            String[] parts = text.split("\\r?\\n", -1);
            int end = parts[parts.length - 1].isEmpty() ? parts.length - 1 : parts.length;
            for (int i = 0; i < end; i++) {
                sb.append(i > 0 ? "," : "").append(SeamJson.escapeString(parts[i]));
            }
        }
        return sb.append(']').toString();
    }

    /** The originals, looked up and loaded once, and for {@code prettify} with {@code Static} set up, with the output swapped. */
    private static synchronized Api api(boolean names) {
        if (api != null && (api.namesOff || !names)) {
            return api;
        }
        PrintStream out = System.out;
        PrintStream err = System.err;
        PrintStream sink = new PrintStream(new ByteArrayOutputStream(), true);
        System.setOut(sink);
        System.setErr(sink);
        try {
            if (api == null) {
                api = new Api();
            }
            if (names) {
                api.namesOff();
            }
            return api;
        } catch (Exception e) {
            throw new IllegalStateException(e);
        } finally {
            System.setOut(out);
            System.setErr(err);
        }
    }

    private static Object invoke(Method method, Object target, Object... args) throws Throwable {
        try {
            return method.invoke(target, args);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    /** The originals' methods and constructors, and the quoted SHA-256 of the {@code packets.json} they loaded. */
    private static final class Api {
        final Method get;
        final Method createBuffer;
        final Method analyze;
        final Method prettify;
        final Method entryName;
        final Method appliesTo;
        final Method defName;
        final Method defMap;
        final Method packetId;
        final Method trueLength;
        final Method offset;
        final Method dispose;
        final Method config;
        final Method logNames;
        final Constructor<?> newBuffer;
        final String store;
        boolean namesOff;

        Api() throws Exception {
            Class<?> reader = Class.forName(PACKETS + "PacketMapReader");
            Class<?> buffer = Class.forName(PACKETS + "PacketBuffer");
            Class<?> entry = Class.forName(PACKETS + "types.MapEntry");
            Class<?> definition = Class.forName(PACKETS + "types.PacketDefinition");
            ClassLoader loader = PacketMapSeam.class.getClassLoader();
            get = reader.getMethod("get");
            createBuffer = reader.getMethod("createBuffer", entry, Map.class);
            analyze = reader.getMethod("analyze", buffer);
            prettify = reader.getMethod("prettify", buffer);
            entryName = entry.getMethod("getName");
            appliesTo = entry.getMethod("appliesTo", int.class);
            defName = definition.getMethod("getName");
            defMap = definition.getMethod("getMap");
            packetId = buffer.getMethod("getPacketId");
            trueLength = buffer.getMethod("getTrueLength");
            offset = buffer.getMethod("getOffset");
            dispose = buffer.getMethod("dispose");
            config = Class.forName("com.tonic.Static", false, loader).getMethod("getVitaConfig");
            logNames = Class.forName("com.tonic.util.ClientConfig", false, loader).getMethod("shouldLogNames");
            newBuffer = buffer.getConstructor(int.class, byte[].class);
            try {
                get.invoke(null);
                dispose.invoke(buffer.getConstructor(int.class, int.class).newInstance(0, 0));
            } catch (InvocationTargetException e) {
                throw new IllegalStateException(e.getCause());
            }
            try (InputStream in = reader.getResourceAsStream("packets.json")) {
                StringBuilder hex = new StringBuilder();
                for (byte b : MessageDigest.getInstance("SHA-256").digest(in.readAllBytes())) {
                    hex.append(String.format("%02x", b));
                }
                store = SeamJson.escapeString(hex.toString());
            }
        }

        /** Initialises {@code Static} over a scratch {@code user.home} whose {@code VitaLiteOptions} says {@code logNames=false}. */
        void namesOff() throws Exception {
            Path home = Files.createTempDirectory("packet-map-seam");
            Path folder = Files.createDirectories(home.resolve(".runelite").resolve("vitalite"));
            Path options = folder.resolve("VitaLiteOptions");
            Files.write(options, "logNames=false\n".getBytes(StandardCharsets.US_ASCII));
            String previous = System.getProperty("user.home");
            System.setProperty("user.home", home.toString());
            try {
                if ((Boolean) invoke(logNames, invoke(config, null))) {
                    throw new IllegalStateException("Static was initialised before the seam, over the real configuration");
                }
                namesOff = true;
            } catch (Throwable t) {
                throw new IllegalStateException(t);
            } finally {
                System.setProperty("user.home", previous);
                for (Path p : new Path[]{options, folder, folder.getParent(), home}) {
                    try {
                        Files.deleteIfExists(p);
                    } catch (IOException ignored) {
                        // a scratch folder under the temp directory
                    }
                }
            }
        }
    }
}
