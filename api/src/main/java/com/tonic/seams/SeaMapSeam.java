package com.tonic.seams;

import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.security.MessageDigest;
import java.util.Base64;
import java.util.List;

/**
 * The sea map ({@code SeaMap}, {@code SeaCodec} and the queries of {@code SeaView}) as one seam: a map is loaded from its
 * VSEA bytes, then asked about tiles and blocks of tiles. The original is reached by reflection: {@code SeaMap.load(int)}
 * for the bundled map, as {@code Sailing.sea()} calls it, and {@code SeaMap.load(InputStream)}, its public twin that
 * reads the same {@code SeaCodec.read} from other bytes; the queries of {@code SeaView}, {@code docks()} and
 * {@code regionCount()}; and the package-private {@code region}, {@code index} and {@code regionInfo} that the search's
 * grid reads the tiles with.
 */
public final class SeaMapSeam {
    private static final String SEA_PACKAGE = "com.tonic.services.pathfinder.sailing.sea.";
    private static final String SEA_MAP = SEA_PACKAGE + "SeaMap";
    /** The one map the repository bundles: a case may name it instead of carrying its 746,059 bytes as Base64. */
    private static final String RESOURCE = "sea-242.dat";
    private static final int REVISION = 242;
    private static final String RESOURCE_PATH = "/com/tonic/services/pathfinder/" + RESOURCE;
    /** The most tiles one block of a probe may hold (128 x 128): far above what a render loop asks for, and small enough to record at its limit. */
    private static final int MAX_BLOCK_TILES = 1 << 14;
    private static final int SUB_CELLS = 16;

    /** Where each reflected method sits in the table {@link #api()} makes. */
    private static final int FAMILY = 0;
    private static final int IS_WATER = 1;
    private static final int WALK_BLOCKED = 2;
    private static final int CLEARANCE = 3;
    private static final int CELLS = 4;
    private static final int FULL_WATER = 5;
    private static final int WATER_AT = 6;
    private static final int REGION_INFO = 7;
    private static final int REGION = 8;
    private static final int INDEX = 9;
    private static final int DOCKS = 10;
    private static final int REGION_COUNT = 11;
    private static final int NUMBER = 12;
    private static final int DOCK_ID = 13;
    private static final int LOC_ID = 14;
    private static final int LAND = 15;
    private static final int APPROACH = 16;
    private static final int POINT_X = 17;
    private static final int POINT_Y = 18;
    private static final int POINT_PLANE = 19;

    /** The bundled map and the digest of its bytes, loaded once: every case on the real file asks for the same. */
    private static Object bundledMap;
    private static String bundledSha256;

    private SeaMapSeam() {
    }

    /**
     * Loads a map and answers for the tiles and blocks asked about.
     *
     * @param vseaBase64 the map's VSEA file as Base64, or {@code sea-242.dat} for the bundled one
     * @param xyzFlat    tiles, three ints each (x, y, and a plane that the map, which is ground plane only, never reads)
     * @param blockRects blocks, four ints each (min x, min y, max x, max y)
     * @return the JSON of what the map says: per tile {@code [info, family, isWater, walkBlocked, clearance, cells,
     * fullWater, waterAt]} (family is {@code {"error":…}} where {@code WaterFamily.of} refuses the number), per block its
     * {@code info} and {@code cells} by {@code (y - minY) * w + (x - minX)}, and the docks; or the exception the load ends in
     */
    public static String probe(String vseaBase64, int[] xyzFlat, int[] blockRects) {
        if (xyzFlat.length % 3 != 0) {
            return "{\"invalidInput\":\"xyz\"}";
        }
        if (!validRects(blockRects)) {
            return "{\"invalidInput\":\"rects\"}";
        }
        String sha256 = null;
        try {
            Object map;
            if (RESOURCE.equals(vseaBase64)) {
                Object[] bundled = bundled();
                map = bundled[0];
                sha256 = (String) bundled[1];
            } else {
                byte[] bytes;
                try {
                    bytes = Base64.getDecoder().decode(vseaBase64);
                } catch (IllegalArgumentException e) {
                    return "{\"invalidInput\":\"base64\"}";
                }
                sha256 = sha256Hex(bytes);
                map = load(bytes);
            }
            return render(map, sha256, xyzFlat, blockRects);
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + ",\"sha256\":" + SeamJson.escapeString(sha256)
                    + ",\"regionCount\":-1,\"docks\":[],\"tiles\":[],\"blocks\":[]}";
        }
    }

    /**
     * Loads a map from bytes that may not be one.
     *
     * @param badBase64 the bytes as Base64
     * @return the exception the load ends in, or the map's region and dock counts
     */
    public static String loadErrors(String badBase64) {
        byte[] bytes;
        try {
            bytes = Base64.getDecoder().decode(badBase64);
        } catch (IllegalArgumentException e) {
            return "{\"invalidInput\":\"base64\"}";
        }
        try {
            Object map = load(bytes);
            Method[] api = api();
            return "{\"error\":null,\"regionCount\":" + invoke(api[REGION_COUNT], map)
                    + ",\"dockCount\":" + ((List<?>) invoke(api[DOCKS], map)).size() + "}";
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + ",\"regionCount\":-1,\"dockCount\":-1}";
        }
    }

    /** The JSON of an exception. An ArrayIndexOutOfBoundsException has no stable message: JDK 11 says "Index N out of bounds for length L" until C2 compiles the code that throws it often, which then throws one without a message. */
    private static String errorOf(Throwable t) {
        Throwable shown = t.getClass() == ArrayIndexOutOfBoundsException.class ? new ArrayIndexOutOfBoundsException() : t;
        return SeamJson.errorObject(shown);
    }

    private static boolean validRects(int[] rects) {
        if (rects.length % 4 != 0) {
            return false;
        }
        for (int i = 0; i < rects.length; i += 4) {
            long w = (long) rects[i + 2] - rects[i] + 1;
            long h = (long) rects[i + 3] - rects[i + 1] + 1;
            if (w > 0 && h > 0 && (w > MAX_BLOCK_TILES || h > MAX_BLOCK_TILES || w * h > MAX_BLOCK_TILES)) {
                return false;
            }
        }
        return true;
    }

    private static String render(Object map, String sha256, int[] xyz, int[] rects) throws Throwable {
        Method[] api = api();
        StringBuilder sb = new StringBuilder(256 + xyz.length / 3 * 48);
        sb.append("{\"error\":null,\"sha256\":").append(SeamJson.escapeString(sha256))
                .append(",\"regionCount\":").append(invoke(api[REGION_COUNT], map)).append(",\"docks\":[");
        List<?> docks = (List<?>) invoke(api[DOCKS], map);
        for (int i = 0; i < docks.size(); i++) {
            Object dock = docks.get(i);
            sb.append(i > 0 ? "," : "").append('[').append(invoke(api[DOCK_ID], dock)).append(',')
                    .append(invoke(api[LOC_ID], dock)).append(',');
            point(sb, api, invoke(api[LAND], dock));
            sb.append(',');
            point(sb, api, invoke(api[APPROACH], dock));
            sb.append(']');
        }
        sb.append("],\"tiles\":[");
        for (int i = 0; i < xyz.length; i += 3) {
            sb.append(i > 0 ? "," : "");
            tile(sb, api, map, xyz[i], xyz[i + 1]);
        }
        sb.append("],\"blocks\":[");
        for (int i = 0; i < rects.length; i += 4) {
            sb.append(i > 0 ? "," : "");
            block(sb, api, map, rects[i], rects[i + 1], rects[i + 2], rects[i + 3]);
        }
        return sb.append("]}").toString();
    }

    private static void point(StringBuilder sb, Method[] api, Object point) throws Throwable {
        if (point == null) {
            sb.append("null");
            return;
        }
        sb.append('[').append(invoke(api[POINT_X], point)).append(',').append(invoke(api[POINT_Y], point)).append(',')
                .append(invoke(api[POINT_PLANE], point)).append(']');
    }

    /** One tile: the info byte, then what each query of the view says of it. */
    private static void tile(StringBuilder sb, Method[] api, Object map, int x, int y) throws Throwable {
        sb.append('[').append(info(api, map, x, y)).append(',');
        try {
            sb.append(invoke(api[NUMBER], invoke(api[FAMILY], map, x, y)));
        } catch (Throwable t) {
            sb.append("{\"error\":").append(SeamJson.errorObject(t)).append('}');
        }
        sb.append(',').append(invoke(api[IS_WATER], map, x, y)).append(',').append(invoke(api[WALK_BLOCKED], map, x, y))
                .append(',').append(invoke(api[CLEARANCE], map, x, y)).append(',').append(invoke(api[CELLS], map, x, y))
                .append(',').append(invoke(api[FULL_WATER], map, x, y)).append(',').append(waterAt(api, map, x, y)).append(']');
    }

    /** The sixteen sub-cells of a tile asked one by one through the fine position, a bit each; positions inside a cell differ from cell to cell. */
    private static int waterAt(Method[] api, Object map, int x, int y) throws Throwable {
        int mask = 0;
        for (int k = 0; k < SUB_CELLS; k++) {
            int fineX = (x << 7) + ((k & 3) << 5) + ((k * 7) & 31);
            int fineY = (y << 7) + ((k >> 2) << 5) + ((k * 13 + 5) & 31);
            if ((Boolean) invoke(api[WATER_AT], map, fineX, fineY)) {
                mask |= 1 << k;
            }
        }
        return mask;
    }

    /** A block of tiles, row by row from its first row: the info byte and the cells of each. */
    private static void block(StringBuilder sb, Method[] api, Object map, int minX, int minY, int maxX, int maxY) throws Throwable {
        long w = Math.max(0, (long) maxX - minX + 1);
        long h = Math.max(0, (long) maxY - minY + 1);
        sb.append("{\"w\":").append(w).append(",\"h\":").append(h).append(",\"info\":[");
        StringBuilder cells = new StringBuilder();
        for (long y = minY; h > 0 && y <= maxY; y++) {
            for (long x = minX; w > 0 && x <= maxX; x++) {
                boolean first = y == minY && x == minX;
                sb.append(first ? "" : ",").append(info(api, map, (int) x, (int) y));
                cells.append(first ? "" : ",").append(invoke(api[CELLS], map, (int) x, (int) y));
            }
        }
        sb.append("],\"cells\":[").append(cells).append("]}");
    }

    /** The tile's info byte as the search's grid reads it: its region's bytes at the tile's index, 0 for a region without water. */
    private static int info(Method[] api, Object map, int x, int y) throws Throwable {
        byte[] tiles = (byte[]) invoke(api[REGION_INFO], map, invoke(api[REGION], null, x, y));
        return tiles == null ? 0 : tiles[(Integer) invoke(api[INDEX], null, x, y)] & 0xFF;
    }

    /** The bundled map and the digest of its bytes. */
    private static synchronized Object[] bundled() throws Throwable {
        if (bundledMap == null) {
            Class<?> type = Class.forName(SEA_MAP);
            try (InputStream in = type.getResourceAsStream(RESOURCE_PATH)) {
                bundledSha256 = sha256Hex(in.readAllBytes());
            }
            bundledMap = invoke(type.getMethod("load", int.class), null, REVISION);
        }
        return new Object[]{bundledMap, bundledSha256};
    }

    private static Object load(byte[] gzip) throws Throwable {
        return invoke(Class.forName(SEA_MAP).getMethod("load", InputStream.class), null, new ByteArrayInputStream(gzip));
    }

    private static Method[] api() throws Exception {
        Class<?> map = Class.forName(SEA_MAP);
        Class<?> dock = Class.forName(SEA_MAP + "$Dock");
        Class<?> family = Class.forName(SEA_PACKAGE + "WaterFamily");
        Class<?> point = Class.forName("net.runelite.api.coords.WorldPoint");
        Method[] methods = {
                map.getMethod("family", int.class, int.class),
                map.getMethod("isWater", int.class, int.class),
                map.getMethod("walkBlocked", int.class, int.class),
                map.getMethod("clearance", int.class, int.class),
                map.getMethod("cells", int.class, int.class),
                map.getMethod("fullWater", int.class, int.class),
                map.getMethod("waterAt", int.class, int.class),
                map.getDeclaredMethod("regionInfo", int.class),
                map.getDeclaredMethod("region", int.class, int.class),
                map.getDeclaredMethod("index", int.class, int.class),
                map.getMethod("docks"),
                map.getMethod("regionCount"),
                family.getMethod("number"),
                dock.getMethod("dockId"),
                dock.getMethod("locId"),
                dock.getMethod("land"),
                dock.getMethod("approach"),
                point.getMethod("getX"),
                point.getMethod("getY"),
                point.getMethod("getPlane"),
        };
        for (Method method : methods) {
            method.setAccessible(true);
        }
        return methods;
    }

    private static Object invoke(Method method, Object target, Object... args) throws Throwable {
        try {
            return method.invoke(target, args);
        } catch (InvocationTargetException e) {
            throw e.getCause();
        }
    }

    private static String sha256Hex(byte[] data) throws Exception {
        byte[] digest = MessageDigest.getInstance("SHA-256").digest(data);
        StringBuilder hex = new StringBuilder(digest.length * 2);
        for (byte b : digest) {
            hex.append(Character.forDigit((b >> 4) & 0xF, 16)).append(Character.forDigit(b & 0xF, 16));
        }
        return hex.toString();
    }
}
