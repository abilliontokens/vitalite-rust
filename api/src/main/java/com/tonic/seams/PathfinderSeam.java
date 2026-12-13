package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.services.pathfinder.collision.CollisionMap;

import java.io.OutputStream;
import java.io.PrintStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Seam for the pathfinder unit: the breadth-first route search of {@code Pathfinder} (with its queue, route tree and
 * tile sets) and {@code BoundedReach}, driven through the entry points production calls plus constructors, all by
 * reflection. Two exports, one compact JSON document in and one out (ADR-018).
 *
 * <h3>{@code find(String inputJson)}</h3>
 * <pre>
 * {"start":int, "goals":[int...],
 *  "transports":{"from":[int...],"to":[int...],"duration":[int...]},
 *  "availability":[bool...], "teleportDests":[int...], "teleportPenalty":int,
 *  "mostTiles":int (optional), "single":bool,
 *  "live": null | {"baseX":int,"baseY":int,"sizeX":int,"sizeY":int,"margins":[W,S,E,N],
 *                  "flagsB64":s,"solidB64":s,"instanced":bool,"instBaseX":int,"instBaseY":int,
 *                  "chunkDims":[[dx,dy]...],"chunksB64":s},
 *  "collision": null | {"table":[[packed,all,walkable]...],"defaultAll":int,"defaultWalkable":0|1} | "walker"}
 * </pre>
 * Every tile is a {@code WorldPointUtil.compress} int. {@code transports} are parallel arrays; the transport at index
 * {@code i} leaves {@code from[i]} for {@code to[i]} and takes {@code duration[i]} ticks, and the transports leaving one
 * tile sit in that tile's list in index order. {@code availability[i]} says whether transport {@code i} may be taken.
 * {@code teleportDests} are the landing tiles of the teleports, in list order. {@code single} chooses the overload:
 * true calls {@code find(start, WorldPoint)} with {@code goals[0]} (no goal at all when {@code goals} is empty), so the
 * "blocked tile" branch that empties the goals is recorded; false calls {@code find(start, WorldArea...)} with one 1x1
 * area per goal. A {@code mostTiles} that is present and differs from {@code Pathfinder.MOST_TILES} calls
 * {@code limitedTo}, which throws for 0 or less (recorded as an error object); more than {@code MOST_TILES} is refused.
 *
 * <p>{@code live: null} is {@code LiveLayer.NONE}. Otherwise the layer is built through {@code LiveLayer}'s and
 * {@code InstanceMap}'s private constructors, with {@code origin} null: {@code flagsB64} and {@code solidB64} are the
 * Base64 of the four planes one after another, each indexed {@code x * sizeY + y} (so
 * {@code plane * sizeX * sizeY + x * sizeY + y} as a whole; {@code solid} is true for any non-zero byte), margins are
 * not negative, and {@code chunksB64} is the Base64 of the template chunks as big-endian ints, plane by plane, each
 * plane {@code dx} columns of {@code dy} chunks ({@code cx * dy + cy}), at most four planes of at most 256 by 256.
 * {@code instanced:false} is {@code InstanceMap.NONE} whatever the chunks are.
 *
 * <p>{@code collision} is the static map the original reaches through {@code Walker.getCollisionMap()} for tiles the
 * live layer does not cover. A table answers {@code all} with its tile's flags (0..255) and {@code walkable} with its
 * tile's 0|1, both the defaults for a tile it does not list; the seam swaps {@code Walker}'s private static field to
 * it for the call and restores the previous value afterwards. {@code null} swaps in a null map (the original's
 * "Collision map is null" branch). {@code "walker"} leaves the real map in place, for a shadow run; the Rust port
 * answers it with an error object and no recorded case uses it.
 *
 * <p>Output: {@code {"path":[int...],"transportIdx":[int...],"tilesReached":int,"teleportIndex":int}}.
 * {@code transportIdx[i]} is the index in the parallel arrays of the transport taken from step {@code i}, -1 when
 * none; {@code teleportIndex} is the index in {@code teleportDests} of the teleport the route starts with, -1 for
 * none. An exception of the original is {@code {"error":{"class":..,"message":..}}}; input the seam refuses is
 * {@code {"invalidInput":"<field>"}}, named in the order the fields are checked above (a malformed document is
 * "json"). Nothing the original prints is returned.
 *
 * <h3>{@code boundedReach(String inputJson)}</h3>
 * <pre>
 * {"start":int, "goals":[int...], "transports":{..}, "availability":[bool...],
 *  "west":int, "south":int, "size":int (at most 512), "collision": null | {table} | "walker"}
 * </pre>
 * as {@code find}, calling {@code BoundedReach.anyReachable} over one 1x1 {@code WorldArea} per goal, with the table
 * (or null) handed to the constructor. Output: {@code {"reached":bool}} or an error object.
 */
public final class PathfinderSeam {
    private static final String PF = "com.tonic.services.pathfinder.";
    private static final String FASTUTIL = "it.unimi.dsi.fastutil.";
    private static final String POINT = "net.runelite.api.coords.WorldPoint";
    private static final String AREA = "net.runelite.api.coords.WorldArea";
    private static final int TILES_LIMIT = 10_000_000;
    private static final int MAX_SIDE = 512;
    private static final int PLANES = 4;
    private static final int TABLE = 1;
    private static final int WALKER = 2;

    private PathfinderSeam() {
    }

    public static String find(String inputJson) {
        PrintStream out = System.out;
        PrintStream err = System.err;
        PrintStream quiet = new PrintStream(OutputStream.nullOutputStream());
        System.setOut(quiet);
        System.setErr(quiet);
        try {
            return search(inputJson);
        } catch (Bad bad) {
            return "{\"invalidInput\":" + SeamJson.escapeString(bad.getMessage()) + "}";
        } catch (Throwable t) {
            return "{\"error\":{\"class\":" + SeamJson.escapeString(t.getClass().getName()) + ",\"message\":" + SeamJson.escapeString(t.getMessage()) + "}}";
        } finally {
            System.setOut(out);
            System.setErr(err);
        }
    }

    public static String boundedReach(String inputJson) {
        try {
            return reach(inputJson);
        } catch (Bad bad) {
            return "{\"invalidInput\":" + SeamJson.escapeString(bad.getMessage()) + "}";
        } catch (Throwable t) {
            return "{\"error\":{\"class\":" + SeamJson.escapeString(t.getClass().getName()) + ",\"message\":" + SeamJson.escapeString(t.getMessage()) + "}}";
        }
    }

    private static String search(String inputJson) throws Throwable {
        JsonObject in = root(inputJson);
        int start = intOf(in.get("start"), "start");
        int[] goals = ints(in.get("goals"), "goals");
        Transports transports = transports(in.get("transports"));
        boolean[] availability = bools(in.get("availability"), "availability");
        if (availability.length != transports.from.length) {
            throw new Bad("availability");
        }
        int[] teleportDests = ints(in.get("teleportDests"), "teleportDests");
        int teleportPenalty = intOf(in.get("teleportPenalty"), "teleportPenalty");
        boolean limited = in.has("mostTiles");
        int mostTiles = limited ? intOf(in.get("mostTiles"), "mostTiles") : 0;
        if (limited && mostTiles > TILES_LIMIT) {
            throw new Bad("mostTiles");
        }
        boolean single = boolOf(in.get("single"), "single");
        Live live = live(in.get("live"));
        Collision collision = collision(in.get("collision"));

        Class<?> pathfinderClass = Class.forName(PF + "impl.Pathfinder");
        Object[] edges = new Object[transports.from.length];
        Object table = fastutil("ints.Int2ObjectOpenHashMap");
        List<Object> blocked = new ArrayList<>();
        newTransports(transports, edges, table);
        for (int i = 0; i < edges.length; i++) {
            if (!availability[i]) {
                blocked.add(edges[i]);
            }
        }
        Class<?> availabilityClass = Class.forName(PF + "transports.TransportAvailability");
        Object all = availabilityClass.getField("ALL").get(null);
        Object allowed = invoke(availabilityClass.getMethod("without", java.util.Collection.class), all, blocked);
        List<Object> teleports = new ArrayList<>();
        Constructor<?> teleportConstructor = Class.forName(PF + "teleports.Teleport").getConstructor(String.class, Class.forName(POINT), int.class, Runnable.class);
        Runnable fire = () -> {
        };
        for (int i = 0; i < teleportDests.length; i++) {
            teleports.add(create(teleportConstructor, "t" + i, point(teleportDests[i]), 0, fire));
        }
        Class<?> layerClass = Class.forName(PF + "impl.LiveLayer");
        Object layer = live == null ? layerClass.getField("NONE").get(null) : layer(layerClass, live);
        Constructor<?> constructor = pathfinderClass.getConstructor(Class.forName(FASTUTIL + "ints.Int2ObjectOpenHashMap"), availabilityClass, List.class, int.class, layerClass);
        Object engine = create(constructor, table, allowed, teleports, teleportPenalty, layer);
        if (limited && mostTiles != pathfinderClass.getField("MOST_TILES").getInt(null)) {
            invoke(pathfinderClass.getMethod("limitedTo", int.class), engine, mostTiles);
        }

        Class<?> pointClass = Class.forName(POINT);
        Object origin = point(start);
        List<?> steps;
        Field field = null;
        Object previous = null;
        if (collision.mode != WALKER) {
            field = Class.forName(PF + "Walker").getDeclaredField("collisionMap");
            field.setAccessible(true);
            previous = field.get(null);
            field.set(null, collision.mode == TABLE ? collision.map : null);
        }
        try {
            if (single) {
                Method find = pathfinderClass.getMethod("find", pointClass, pointClass);
                steps = (List<?>) invoke(find, engine, origin, goals.length == 0 ? null : point(goals[0]));
            } else {
                Class<?> areaClass = Class.forName(AREA);
                Object areas = java.lang.reflect.Array.newInstance(areaClass, goals.length);
                Constructor<?> areaConstructor = areaClass.getConstructor(int.class, int.class, int.class, int.class, int.class);
                for (int i = 0; i < goals.length; i++) {
                    java.lang.reflect.Array.set(areas, i, create(areaConstructor, goals[i] & 0x3FFF, (goals[i] >>> 14) & 0x7FFF, 1, 1, (goals[i] >>> 29) & 7));
                }
                steps = (List<?>) invoke(pathfinderClass.getMethod("find", pointClass, areas.getClass()), engine, origin, areas);
            }
        } finally {
            if (field != null) {
                field.set(null, previous);
            }
            if (collision.map != null) {
                collision.map.close();
            }
        }

        Class<?> stepClass = Class.forName(PF + "impl.Step");
        Method packed = stepClass.getMethod("getPackedPosition");
        Method transport = stepClass.getMethod("getTransport");
        Map<Object, Integer> indexOf = new IdentityHashMap<>();
        for (int i = 0; i < edges.length; i++) {
            indexOf.put(edges[i], i);
        }
        int[] path = new int[steps.size()];
        int[] used = new int[steps.size()];
        for (int i = 0; i < path.length; i++) {
            path[i] = (Integer) invoke(packed, steps.get(i));
            Object taken = invoke(transport, steps.get(i));
            used[i] = taken == null ? -1 : indexOf.get(taken);
        }
        Object teleport = invoke(pathfinderClass.getMethod("getTeleport"), engine);
        int teleportIndex = -1;
        for (int i = 0; i < teleports.size(); i++) {
            if (teleports.get(i) == teleport) {
                teleportIndex = i;
                break;
            }
        }
        Map<String, Object> result = new LinkedHashMap<>();
        result.put("path", path);
        result.put("transportIdx", used);
        result.put("tilesReached", invoke(pathfinderClass.getMethod("tilesReached"), engine));
        result.put("teleportIndex", teleportIndex);
        return SeamJson.toJson(result);
    }

    private static String reach(String inputJson) throws Throwable {
        JsonObject in = root(inputJson);
        int start = intOf(in.get("start"), "start");
        int[] goals = ints(in.get("goals"), "goals");
        Transports transports = transports(in.get("transports"));
        boolean[] availability = bools(in.get("availability"), "availability");
        if (availability.length != transports.from.length) {
            throw new Bad("availability");
        }
        int west = intOf(in.get("west"), "west");
        int south = intOf(in.get("south"), "south");
        int size = intOf(in.get("size"), "size");
        if (size > MAX_SIDE) {
            throw new Bad("size");
        }
        Collision collision = collision(in.get("collision"));

        Object[] edges = new Object[transports.from.length];
        Object table = fastutil("ints.Int2ObjectOpenHashMap");
        newTransports(transports, edges, table);
        List<Object> blocked = new ArrayList<>();
        for (int i = 0; i < edges.length; i++) {
            if (!availability[i]) {
                blocked.add(edges[i]);
            }
        }
        Class<?> availabilityClass = Class.forName(PF + "transports.TransportAvailability");
        Object allowed = invoke(availabilityClass.getMethod("without", java.util.Collection.class), availabilityClass.getField("ALL").get(null), blocked);
        Object map = collision.mode == TABLE ? collision.map : null;
        if (collision.mode == WALKER) {
            map = invoke(Class.forName(PF + "Walker").getMethod("getCollisionMap"), null);
        }
        Class<?> reachClass = Class.forName(PF + "impl.BoundedReach");
        Constructor<?> constructor = reachClass.getConstructor(CollisionMap.class, Class.forName(FASTUTIL + "ints.Int2ObjectMap"), availabilityClass, int.class, int.class, int.class);
        Object bounded = create(constructor, map, table, allowed, west, south, size);
        Class<?> areaClass = Class.forName(AREA);
        Constructor<?> areaConstructor = areaClass.getConstructor(int.class, int.class, int.class, int.class, int.class);
        List<Object> targets = new ArrayList<>();
        for (int goal : goals) {
            targets.add(create(areaConstructor, goal & 0x3FFF, (goal >>> 14) & 0x7FFF, 1, 1, (goal >>> 29) & 7));
        }
        Object reached;
        try {
            reached = invoke(reachClass.getMethod("anyReachable", Class.forName(POINT), List.class), bounded, point(start), targets);
        } finally {
            if (collision.map != null) {
                collision.map.close();
            }
        }
        return "{\"reached\":" + reached + "}";
    }

    private static final class Bad extends Exception {
        Bad(String field) {
            super(field, null, false, false);
        }
    }

    private static final class Transports {
        int[] from;
        int[] to;
        int[] duration;
    }

    private static final class Collision {
        int mode;
        Table map;
    }

    private static final class Live {
        int baseX;
        int baseY;
        int sizeX;
        int sizeY;
        int[] margins;
        byte[] flags;
        byte[] solid;
        boolean instanced;
        int instBaseX;
        int instBaseY;
        int[][][] chunks;
    }

    /**
     * The static map as a table. Only {@code all(short, short, byte)} and {@code walkable(int)} are called by the
     * search, by {@code LiveLayer.walkable} and by {@code BoundedReach}; the other methods answer from the same table
     * (the edge bits of {@code all}) for completeness, and nothing recorded reaches them.
     */
    private static final class Table implements CollisionMap {
        private final Map<Integer, Integer> entries = new HashMap<>();
        private int defaultAll;
        private int defaultWalkable;

        private int entry(int packed) {
            Integer entry = entries.get(packed);
            return entry == null ? defaultAll | defaultWalkable << 8 : entry;
        }

        @Override
        public boolean walkable(int packed) {
            return (entry(packed) >> 8) != 0;
        }

        @Override
        public boolean walkable(short x, short y, byte z) {
            return walkable(x | y << 14 | z << 29);
        }

        @Override
        public byte all(short x, short y, byte z) {
            return (byte) entry(x | y << 14 | z << 29);
        }

        @Override
        public byte n(short x, short y, byte z) {
            return (byte) (entry(x | y << 14 | z << 29) >> 1 & 1);
        }

        @Override
        public byte e(short x, short y, byte z) {
            return (byte) (entry(x | y << 14 | z << 29) >> 4 & 1);
        }

        /** The table as registered with the native search, 0 until it is asked for. */
        private long view;
        private java.lang.ref.Cleaner.Cleanable cleanable;
        /** Registers the table with the native search the first time it is asked for, so a run that reads it in Java never does. */
        @Override
        public long nativeView() {
            if (view == 0) {
                int count = entries.size();
                int[] packed = new int[count];
                byte[] all = new byte[count];
                boolean[] walkable = new boolean[count];
                int at = 0;
                for (Map.Entry<Integer, Integer> entry : entries.entrySet()) {
                    packed[at] = entry.getKey();
                    all[at] = (byte) (int) entry.getValue();
                    walkable[at] = (entry.getValue() >> 8) != 0;
                    at++;
                }
                view = com.tonic.nativebridge.NativePathfinder.registerCollisionTable(packed, all, walkable, (byte) defaultAll, defaultWalkable != 0);
                cleanable = Cleaning.CLEANER.register(this, new Release(view));
            }
            return view;
        }

        /** Frees the registered table when the seam is done with it; the cleaner frees one nothing closed. */
        void close() {
            if (cleanable != null) {
                cleanable.clean();
                cleanable = null;
            }
            view = 0;
        }

        /** Holds the cleaner, made with the first registered table, so a run that never registers one starts no thread. */
        private static final class Cleaning {
            static final java.lang.ref.Cleaner CLEANER = java.lang.ref.Cleaner.create();
        }

        /** What the cleaner does for one table: it holds the handle and nothing else, and freeing a handle twice is harmless. */
        private static final class Release implements Runnable {
            private final long handle;

            Release(long handle) {
                this.handle = handle;
            }

            @Override
            public void run() {
                com.tonic.nativebridge.NativePathfinder.freeCollisionTable(handle);
            }
        }
    }

    private static JsonObject root(String json) throws Bad {
        if (!SeamJson.isStrictJson(json)) {
            throw new Bad("json");
        }
        JsonElement element = new JsonParser().parse(json);
        if (!element.isJsonObject()) {
            throw new Bad("json");
        }
        return element.getAsJsonObject();
    }

    private static int intOf(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonPrimitive() || !element.getAsJsonPrimitive().isNumber()) {
            throw new Bad(field);
        }
        String text = element.getAsString();
        if (text.equals("-0")) {
            throw new Bad(field);
        }
        try {
            return Integer.parseInt(text);
        } catch (NumberFormatException e) {
            throw new Bad(field);
        }
    }

    private static boolean boolOf(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonPrimitive() || !element.getAsJsonPrimitive().isBoolean()) {
            throw new Bad(field);
        }
        return element.getAsBoolean();
    }

    private static int[] ints(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonArray()) {
            throw new Bad(field);
        }
        JsonArray array = element.getAsJsonArray();
        int[] values = new int[array.size()];
        for (int i = 0; i < values.length; i++) {
            values[i] = intOf(array.get(i), field);
        }
        return values;
    }

    private static boolean[] bools(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonArray()) {
            throw new Bad(field);
        }
        JsonArray array = element.getAsJsonArray();
        boolean[] values = new boolean[array.size()];
        for (int i = 0; i < values.length; i++) {
            values[i] = boolOf(array.get(i), field);
        }
        return values;
    }

    private static byte[] base64(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonPrimitive() || !element.getAsJsonPrimitive().isString()) {
            throw new Bad(field);
        }
        try {
            return Base64.getDecoder().decode(element.getAsString());
        } catch (IllegalArgumentException e) {
            throw new Bad(field);
        }
    }

    private static Transports transports(JsonElement element) throws Bad {
        if (element == null || !element.isJsonObject()) {
            throw new Bad("transports");
        }
        JsonObject object = element.getAsJsonObject();
        Transports transports = new Transports();
        transports.from = ints(object.get("from"), "transports");
        transports.to = ints(object.get("to"), "transports");
        transports.duration = ints(object.get("duration"), "transports");
        if (transports.to.length != transports.from.length || transports.duration.length != transports.from.length) {
            throw new Bad("transports");
        }
        return transports;
    }

    private static Collision collision(JsonElement element) throws Bad {
        Collision collision = new Collision();
        if (element == null) {
            throw new Bad("collision");
        }
        if (element.isJsonNull()) {
            return collision;
        }
        if (element.isJsonPrimitive()) {
            if (!element.getAsJsonPrimitive().isString() || !element.getAsString().equals("walker")) {
                throw new Bad("collision");
            }
            collision.mode = WALKER;
            return collision;
        }
        if (!element.isJsonObject()) {
            throw new Bad("collision");
        }
        JsonObject object = element.getAsJsonObject();
        Table table = new Table();
        table.defaultAll = intOf(object.get("defaultAll"), "collision");
        table.defaultWalkable = intOf(object.get("defaultWalkable"), "collision");
        if (table.defaultAll < 0 || table.defaultAll > 255 || table.defaultWalkable < 0 || table.defaultWalkable > 1) {
            throw new Bad("collision");
        }
        JsonElement rows = object.get("table");
        if (rows == null || !rows.isJsonArray()) {
            throw new Bad("collision");
        }
        for (JsonElement row : rows.getAsJsonArray()) {
            if (!row.isJsonArray() || row.getAsJsonArray().size() != 3) {
                throw new Bad("collision");
            }
            int[] cells = ints(row, "collision");
            if (cells[1] < 0 || cells[1] > 255 || cells[2] < 0 || cells[2] > 1) {
                throw new Bad("collision");
            }
            table.entries.put(cells[0], cells[1] | cells[2] << 8);
        }
        collision.mode = TABLE;
        collision.map = table;
        return collision;
    }

    private static Live live(JsonElement element) throws Bad {
        if (element == null) {
            throw new Bad("live");
        }
        if (element.isJsonNull()) {
            return null;
        }
        if (!element.isJsonObject()) {
            throw new Bad("live");
        }
        JsonObject object = element.getAsJsonObject();
        Live live = new Live();
        live.baseX = intOf(object.get("baseX"), "live");
        live.baseY = intOf(object.get("baseY"), "live");
        live.sizeX = intOf(object.get("sizeX"), "live");
        live.sizeY = intOf(object.get("sizeY"), "live");
        if (live.sizeX < 0 || live.sizeX > MAX_SIDE || live.sizeY < 0 || live.sizeY > MAX_SIDE) {
            throw new Bad("live");
        }
        live.margins = ints(object.get("margins"), "live");
        if (live.margins.length != 4 || live.margins[0] < 0 || live.margins[1] < 0 || live.margins[2] < 0 || live.margins[3] < 0) {
            throw new Bad("live");
        }
        live.flags = base64(object.get("flagsB64"), "live");
        live.solid = base64(object.get("solidB64"), "live");
        int cells = PLANES * live.sizeX * live.sizeY;
        if (live.flags.length != cells || live.solid.length != cells) {
            throw new Bad("live");
        }
        live.instanced = boolOf(object.get("instanced"), "live");
        live.instBaseX = intOf(object.get("instBaseX"), "live");
        live.instBaseY = intOf(object.get("instBaseY"), "live");
        JsonElement dims = object.get("chunkDims");
        if (dims == null || !dims.isJsonArray() || dims.getAsJsonArray().size() > PLANES) {
            throw new Bad("live");
        }
        int planes = dims.getAsJsonArray().size();
        int[][] sizes = new int[planes][];
        long chunkCount = 0;
        for (int plane = 0; plane < planes; plane++) {
            sizes[plane] = ints(dims.getAsJsonArray().get(plane), "live");
            if (sizes[plane].length != 2 || sizes[plane][0] < 0 || sizes[plane][0] > 256 || sizes[plane][1] < 0 || sizes[plane][1] > 256) {
                throw new Bad("live");
            }
            chunkCount += (long) sizes[plane][0] * sizes[plane][1];
        }
        byte[] raw = base64(object.get("chunksB64"), "live");
        if (raw.length != chunkCount * 4) {
            throw new Bad("live");
        }
        ByteBuffer chunks = ByteBuffer.wrap(raw);
        live.chunks = new int[planes][][];
        for (int plane = 0; plane < planes; plane++) {
            live.chunks[plane] = new int[sizes[plane][0]][sizes[plane][1]];
            for (int x = 0; x < sizes[plane][0]; x++) {
                for (int y = 0; y < sizes[plane][1]; y++) {
                    live.chunks[plane][x][y] = chunks.getInt();
                }
            }
        }
        return live;
    }

    private static Object layer(Class<?> layerClass, Live live) throws Throwable {
        int cells = live.sizeX * live.sizeY;
        byte[][] flags = new byte[PLANES][];
        boolean[][] solid = new boolean[PLANES][];
        for (int plane = 0; plane < PLANES; plane++) {
            flags[plane] = Arrays.copyOfRange(live.flags, plane * cells, (plane + 1) * cells);
            solid[plane] = new boolean[cells];
            for (int i = 0; i < cells; i++) {
                solid[plane][i] = live.solid[plane * cells + i] != 0;
            }
        }
        Class<?> marginsClass = Class.forName(PF + "impl.LiveLayer$Margins");
        Object margins = create(marginsClass.getDeclaredConstructor(int.class, int.class, int.class, int.class), live.margins[0], live.margins[1], live.margins[2], live.margins[3]);
        Class<?> mapClass = Class.forName(PF + "impl.InstanceMap");
        Object map = live.instanced
                ? create(mapClass.getDeclaredConstructor(int.class, int.class, int[][][].class), live.instBaseX, live.instBaseY, live.chunks)
                : mapClass.getField("NONE").get(null);
        return create(layerClass.getDeclaredConstructor(int.class, int.class, int.class, int.class, marginsClass, byte[][].class, boolean[][].class, mapClass, Class.forName(POINT)),
                live.baseX, live.baseY, live.sizeX, live.sizeY, margins, flags, solid, map, null);
    }

    private static void newTransports(Transports transports, Object[] edges, Object table) throws Throwable {
        Class<?> pointClass = Class.forName(POINT);
        Constructor<?> constructor = Class.forName(PF + "transports.Transport")
                .getConstructor(String.class, int.class, boolean.class, pointClass, pointClass, int.class, String[].class, int.class, Class.forName(PF + "requirements.Requirements"));
        Class<?> mapClass = table.getClass();
        Method get = mapClass.getMethod("get", int.class);
        Method put = mapClass.getMethod("put", int.class, Object.class);
        for (int i = 0; i < edges.length; i++) {
            edges[i] = create(constructor, "t" + i, i, true, point(transports.from[i]), point(transports.to[i]), 1, null, transports.duration[i], null);
            Object list = invoke(get, table, transports.from[i]);
            if (list == null) {
                list = fastutil("objects.ObjectArrayList");
                invoke(put, table, transports.from[i], list);
            }
            invoke(list.getClass().getMethod("add", Object.class), list, edges[i]);
        }
    }

    private static Object fastutil(String name) throws Throwable {
        return Class.forName(FASTUTIL + name).getConstructor().newInstance();
    }

    private static Object point(int packed) throws Throwable {
        return create(Class.forName(POINT).getConstructor(int.class, int.class, int.class), packed & 0x3FFF, (packed >>> 14) & 0x7FFF, (packed >>> 29) & 7);
    }

    private static Object create(Constructor<?> constructor, Object... arguments) throws Throwable {
        constructor.setAccessible(true);
        try {
            return constructor.newInstance(arguments);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static Object invoke(Method method, Object target, Object... arguments) throws Throwable {
        try {
            return method.invoke(target, arguments);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }
}
