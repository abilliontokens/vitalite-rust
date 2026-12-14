package com.tonic.services.pathfinder.sailing.sea;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeSea;
import it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap;
import it.unimi.dsi.fastutil.shorts.Short2ShortOpenHashMap;
import net.runelite.api.coords.WorldPoint;

import java.io.IOException;
import java.io.InputStream;
import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.atomic.AtomicReferenceArray;

/**
 * What the world's water is like for a boat, tile by tile on the ground plane, dumped from the cache
 */
public final class SeaMap implements SeaView
{
    /**
     * Tiles along a map region's side
     */
    public static final int REGION_SIZE = 64;
    /**
     * The most clearance the map records
     */
    public static final int MOST_CLEARANCE = 7;
    static final int FAMILY_MASK = 0xF;
    static final int WALK_BLOCKED = 0x10;
    static final int CLEARANCE_SHIFT = 5;
    private static final int FINE_SHIFT = 7;
    private static final int CELL_SHIFT = 5;
    /**
     * Sub-cells along a tile's side
     */
    public static final int CELLS = 4;
    /**
     * The cell mask of a tile that is all water
     */
    public static final int ALL_CELLS = 0xFFFF;
    /**
     * Tiles along the side of the largest square a block of tiles can be
     */
    public static final int BLOCK_SIDE = 128;
    /**
     * The most tiles a block holds
     */
    public static final int MAX_BLOCK_TILES = BLOCK_SIDE * BLOCK_SIDE;
    private static final int CELL_MASK = CELLS - 1;
    private static final int OLDEST_FALLBACK = 20;

    private static final int REGIONS = 1 << 16;
    private static final int REGION_SHIFT = 6;
    private static final int TILES = REGION_SIZE * REGION_SIZE;
    /**
     * The x that a file gives a dock's tile it leaves out
     */
    private static final int NO_TILE = -1;
    private static final int[] NO_VALUES = new int[0];
    private static final Region NO_WATER = new Region(new byte[0], new short[0]);

    private final byte[][] info;
    private final Int2ObjectOpenHashMap<Short2ShortOpenHashMap> masks;
    private final AtomicReferenceArray<short[]> cells;
    private final int regionCount;
    private final List<Dock> docks;

    /**
     * The native map this one answers from, 0 when it is read by Java
     */
    private final long handle;

    /**
     * What the native map says of each region, filed when the region is first asked for; null when it is read by Java
     */
    private final AtomicReferenceArray<Region> regions;

    SeaMap(Int2ObjectOpenHashMap<byte[]> info, Int2ObjectOpenHashMap<Short2ShortOpenHashMap> masks, List<Dock> docks)
    {
        byte[][] tiles = new byte[REGIONS][];
        info.int2ObjectEntrySet().forEach(entry -> tiles[entry.getIntKey()] = entry.getValue());
        this.info = tiles;
        this.regionCount = info.size();
        this.masks = masks;
        this.cells = new AtomicReferenceArray<>(REGIONS);
        this.docks = Collections.unmodifiableList(docks);
        this.handle = 0;
        this.regions = null;
    }

    private SeaMap(long handle)
    {
        this.handle = handle;
        this.info = null;
        this.masks = null;
        this.cells = null;
        this.regionCount = 0;
        this.regions = new AtomicReferenceArray<>(REGIONS);
        this.docks = Collections.unmodifiableList(nativeDocks(handle));
        Cleaning.CLEANER.register(this, new Release(handle));
    }

    /**
     * Holds the cleaner that frees the native map of an owner nothing refers to any more. It is created with the first
     * native-backed map, so a client that reads the map in Java never starts its thread.
     */
    private static final class Cleaning
    {
        static final Cleaner CLEANER = Cleaner.create();
    }

    /**
     * What the cleaner does for one native map. It holds the handle and nothing else, so it never keeps its owner alive;
     * freeing a handle that was freed already is harmless.
     */
    private static final class Release implements Runnable
    {
        private final long handle;

        Release(long handle)
        {
            this.handle = handle;
        }

        @Override
        public void run()
        {
            NativeSea.freeSeaMap(handle);
        }
    }

    /**
     * Gets the native map this one answers from, for the planner and the hulls that work over it
     * @return the handle, 0 when the map is read by Java
     */
    long nativeHandle()
    {
        return handle;
    }

    /**
     * Finds the newest revision at or below the given one that a bundled sea map exists for
     * @param revision Game revision
     * @return the revision found, or -1
     */
    public static int available(int revision)
    {
        for (int candidate = revision; candidate > revision - OLDEST_FALLBACK; candidate--)
        {
            if (SeaMap.class.getResource(resource(candidate)) != null)
            {
                return candidate;
            }
        }
        return -1;
    }

    /**
     * Reads the bundled sea map of a revision
     * @param revision Game revision
     * @return the sea map
     */
    public static SeaMap load(int revision) throws IOException
    {
        InputStream stream = SeaMap.class.getResourceAsStream(resource(revision));
        if (stream == null)
        {
            throw new IOException(resource(revision) + " not found on classpath");
        }
        try (stream)
        {
            return read(stream);
        }
    }

    private static String resource(int revision)
    {
        return "/com/tonic/services/pathfinder/sea-" + revision + ".dat";
    }

    /**
     * Reads a sea map
     * @param stream Stream holding the map in VSEA form
     * @return the sea map
     */
    public static SeaMap load(InputStream stream) throws IOException
    {
        return read(stream);
    }

    private static SeaMap read(InputStream stream) throws IOException
    {
        if (!NativeBridge.use("sea-map"))
        {
            return SeaCodec.read(stream);
        }
        byte[] bytes;
        try (stream)
        {
            bytes = stream.readAllBytes();
        }
        long handle = NativeSea.loadSeaMap(bytes);
        try
        {
            return new SeaMap(handle);
        }
        catch (Throwable t)
        {
            NativeSea.freeSeaMap(handle);
            throw t;
        }
    }

    @Override
    public WaterFamily family(int x, int y)
    {
        return WaterFamily.of(infoAt(x, y) & FAMILY_MASK);
    }

    @Override
    public boolean isWater(int x, int y)
    {
        return (infoAt(x, y) & FAMILY_MASK) != 0;
    }

    @Override
    public boolean walkBlocked(int x, int y)
    {
        return (infoAt(x, y) & WALK_BLOCKED) != 0;
    }

    @Override
    public int clearance(int x, int y)
    {
        return (infoAt(x, y) & 0xFF) >>> CLEARANCE_SHIFT;
    }

    @Override
    public int cells(int x, int y)
    {
        if (handle != 0)
        {
            try
            {
                return NativeSea.seaCells(handle, x, y);
            }
            finally
            {
                Reference.reachabilityFence(this);
            }
        }
        if (!isWater(x, y))
        {
            return 0;
        }
        Short2ShortOpenHashMap partial = masks.get(region(x, y));
        if (partial == null)
        {
            return SeaMap.ALL_CELLS;
        }
        short index = (short) index(x, y);
        return partial.containsKey(index) ? partial.get(index) & SeaMap.ALL_CELLS : SeaMap.ALL_CELLS;
    }

    @Override
    public boolean fullWater(int x, int y)
    {
        return cells(x, y) == SeaMap.ALL_CELLS;
    }

    @Override
    public boolean waterAt(int fineX, int fineY)
    {
        int column = (fineX >> CELL_SHIFT) & CELL_MASK;
        int row = (fineY >> CELL_SHIFT) & CELL_MASK;
        return (cells(fineX >> FINE_SHIFT, fineY >> FINE_SHIFT) & 1 << (row * SeaMap.CELLS + column)) != 0;
    }

    /**
     * Gets the info bytes and cell masks of a rectangle of tiles in one go, for a loop that reads many neighbouring
     * tiles; what the block says of a tile is what {@link #isWater}, {@link #walkBlocked}, {@link #clearance} and
     * {@link #cells} say of it
     * @param minX First tile x
     * @param minY First tile y
     * @param maxX Last tile x
     * @param maxY Last tile y
     * @return the block, with no tiles when a side runs backwards
     * @throws IllegalArgumentException if the block holds more than MAX_BLOCK_TILES tiles
     */
    public Block queryBlock(int minX, int minY, int maxX, int maxY)
    {
        long width = Math.max(0, (long) maxX - minX + 1);
        long height = Math.max(0, (long) maxY - minY + 1);
        if (width == 0 || height == 0)
        {
            return new Block(minX, minY, 0, NO_VALUES, NO_VALUES);
        }
        if (width > MAX_BLOCK_TILES || height > MAX_BLOCK_TILES || width * height > MAX_BLOCK_TILES)
        {
            throw new IllegalArgumentException("a block holds at most " + MAX_BLOCK_TILES + " tiles, not " + width + " x " + height);
        }
        int w = (int) width;
        int h = (int) height;
        if (handle != 0)
        {
            Object[] block = nativeBlock(minX, minY, maxX, maxY);
            return new Block(minX, minY, w, (int[]) block[0], (int[]) block[1]);
        }
        int[] tileInfo = new int[w * h];
        int[] tileCells = new int[w * h];
        for (int row = 0; row < h; row++)
        {
            for (int column = 0; column < w; column++)
            {
                int x = minX + column;
                int y = minY + row;
                tileInfo[row * w + column] = infoAt(x, y) & 0xFF;
                tileCells[row * w + column] = cells(x, y);
            }
        }
        return new Block(minX, minY, w, tileInfo, tileCells);
    }

    /**
     * Gets every dock the map found a gangplank or mooring for
     * @return the docks
     */
    public List<Dock> docks()
    {
        return docks;
    }

    /**
     * Gets how many regions carry water
     * @return the region count
     */
    public int regionCount()
    {
        if (handle != 0)
        {
            try
            {
                return NativeSea.seaRegionCount(handle);
            }
            finally
            {
                Reference.reachabilityFence(this);
            }
        }
        return regionCount;
    }

    private int infoAt(int x, int y)
    {
        if (handle != 0)
        {
            try
            {
                return NativeSea.seaInfo(handle, x, y);
            }
            finally
            {
                Reference.reachabilityFence(this);
            }
        }
        byte[] tiles = regionInfo(region(x, y));
        return tiles == null ? 0 : tiles[index(x, y)];
    }

    /**
     * Gets a region's tile info bytes
     * @param region Region id
     * @return the info bytes, null for a region without water
     */
    byte[] regionInfo(int region)
    {
        if (handle != 0)
        {
            Region known = nativeRegion(region);
            return known == null ? null : known.info;
        }
        return region >= 0 && region < REGIONS ? info[region] : null;
    }

    /**
     * Gets a region's cell masks by tile index, worked out once and shared
     * @param region Region id
     * @return the cell masks, null for a region without water
     */
    short[] regionCells(int region)
    {
        if (handle != 0)
        {
            Region known = nativeRegion(region);
            return known == null ? null : known.cells;
        }
        byte[] tiles = regionInfo(region);
        if (tiles == null)
        {
            return null;
        }
        short[] known = cells.get(region);
        if (known == null)
        {
            known = densify(tiles, masks.get(region));
            cells.set(region, known);
        }
        return known;
    }

    private static short[] densify(byte[] info, Short2ShortOpenHashMap partial)
    {
        short[] cells = new short[TILES];
        for (int index = 0; index < TILES; index++)
        {
            if ((info[index] & FAMILY_MASK) == 0)
            {
                continue;
            }
            short tile = (short) index;
            cells[index] = partial != null && partial.containsKey(tile) ? (short) (partial.get(tile) & ALL_CELLS) : (short) ALL_CELLS;
        }
        return cells;
    }

    static int region(int x, int y)
    {
        return (x >> 6) << 8 | (y >> 6);
    }

    static int index(int x, int y)
    {
        return (x & (REGION_SIZE - 1)) * REGION_SIZE + (y & (REGION_SIZE - 1));
    }

    /**
     * Gets what the native map says of a region, asked of it once and kept
     * @param region Region id
     * @return the region, null for a region without water
     */
    private Region nativeRegion(int region)
    {
        if (region < 0 || region >= REGIONS)
        {
            return null;
        }
        Region known = regions.get(region);
        if (known == null)
        {
            known = readRegion(region);
            if (!regions.compareAndSet(region, null, known))
            {
                known = regions.get(region);
            }
        }
        return known == NO_WATER ? null : known;
    }

    /**
     * Reads a region as one block of its 64 x 64 tiles, turning the block's rows, which run along x, into the columns
     * that the tile index counts by
     * @param region Region id
     * @return the region, NO_WATER when none of its tiles has a bit set in its info byte
     */
    private Region readRegion(int region)
    {
        int minX = (region >> 8) << REGION_SHIFT;
        int minY = (region & 0xFF) << REGION_SHIFT;
        Object[] block = nativeBlock(minX, minY, minX + REGION_SIZE - 1, minY + REGION_SIZE - 1);
        int[] blockInfo = (int[]) block[0];
        int[] blockCells = (int[]) block[1];
        byte[] tiles = new byte[TILES];
        short[] cellMasks = new short[TILES];
        boolean any = false;
        for (int x = 0; x < REGION_SIZE; x++)
        {
            for (int y = 0; y < REGION_SIZE; y++)
            {
                int row = y * REGION_SIZE + x;
                int index = x * REGION_SIZE + y;
                tiles[index] = (byte) blockInfo[row];
                cellMasks[index] = (short) blockCells[row];
                any |= blockInfo[row] != 0;
            }
        }
        return any ? new Region(tiles, cellMasks) : NO_WATER;
    }

    private Object[] nativeBlock(int minX, int minY, int maxX, int maxY)
    {
        Object[] block;
        try
        {
            block = NativeSea.seaQueryBlock(handle, minX, minY, maxX, maxY);
        }
        finally
        {
            Reference.reachabilityFence(this);
        }
        if (block == null)
        {
            throw new IllegalStateException("the native sea map is not open");
        }
        return block;
    }

    private static List<Dock> nativeDocks(long handle)
    {
        Object[] columns = NativeSea.seaDocks(handle);
        if (columns == null)
        {
            throw new IllegalStateException("the native sea map is not open");
        }
        int[] dockIds = (int[]) columns[0];
        int[] locIds = (int[]) columns[1];
        int[] land = (int[]) columns[2];
        int[] approach = (int[]) columns[3];
        List<Dock> docks = new ArrayList<>(dockIds.length);
        for (int dock = 0; dock < dockIds.length; dock++)
        {
            docks.add(new Dock(dockIds[dock], locIds[dock], tile(land, dock), tile(approach, dock)));
        }
        return docks;
    }

    /**
     * Gets a dock's tile out of the native arrays, which write a tile the file leaves out with the x of the file: none
     * of the tiles the file holds has it, so the x alone says whether the tile is missing
     */
    private static WorldPoint tile(int[] xyz, int dock)
    {
        int at = dock * 3;
        return xyz[at] == NO_TILE ? null : new WorldPoint(xyz[at], xyz[at + 1], xyz[at + 2]);
    }

    /**
     * One region as the native map told it
     */
    private static final class Region
    {
        private final byte[] info;
        private final short[] cells;

        Region(byte[] info, short[] cells)
        {
            this.info = info;
            this.cells = cells;
        }
    }

    /**
     * The info bytes and cell masks of a rectangle of tiles, as the sea map gives them tile by tile
     */
    public static final class Block
    {
        private final int minX;
        private final int minY;
        private final int width;
        private final int[] info;
        private final int[] cells;

        private Block(int minX, int minY, int width, int[] info, int[] cells)
        {
            this.minX = minX;
            this.minY = minY;
            this.width = width;
            this.info = info;
            this.cells = cells;
        }

        /**
         * Checks whether the tile carries water of any family
         * @param x Tile x, inside the block
         * @param y Tile y, inside the block
         * @return true if the tile is water
         */
        public boolean isWater(int x, int y)
        {
            return (info[at(x, y)] & FAMILY_MASK) != 0;
        }

        /**
         * Checks whether walking is blocked on the tile by its flags
         * @param x Tile x, inside the block
         * @param y Tile y, inside the block
         * @return true if walking is blocked
         */
        public boolean walkBlocked(int x, int y)
        {
            return (info[at(x, y)] & WALK_BLOCKED) != 0;
        }

        /**
         * Gets how many tiles of open water lie between the tile and the nearest obstacle
         * @param x Tile x, inside the block
         * @param y Tile y, inside the block
         * @return the clearance, up to MOST_CLEARANCE
         */
        public int clearance(int x, int y)
        {
            return (info[at(x, y)] & 0xFF) >>> CLEARANCE_SHIFT;
        }

        /**
         * Gets the tile's sub-cells that are water
         * @param x Tile x, inside the block
         * @param y Tile y, inside the block
         * @return the water cells, a bit per cell
         */
        public int cells(int x, int y)
        {
            return cells[at(x, y)];
        }

        private int at(int x, int y)
        {
            return (y - minY) * width + (x - minX);
        }
    }

    /**
     * A dock's place in the world
     */
    public static final class Dock
    {
        private final int dockId;
        private final int locId;
        private final WorldPoint land;
        private final WorldPoint approach;

        public Dock(int dockId, int locId, WorldPoint land, WorldPoint approach)
        {
            this.dockId = dockId;
            this.locId = locId;
            this.land = land;
            this.approach = approach;
        }

        public int dockId()
        {
            return dockId;
        }

        public int locId()
        {
            return locId;
        }

        public WorldPoint land()
        {
            return land;
        }

        public WorldPoint approach()
        {
            return approach;
        }

        @Override
        public boolean equals(Object o)
        {
            if (this == o)
            {
                return true;
            }
            if (!(o instanceof Dock))
            {
                return false;
            }
            Dock other = (Dock) o;
            return dockId == other.dockId && locId == other.locId && Objects.equals(land, other.land) && Objects.equals(approach, other.approach);
        }

        @Override
        public int hashCode()
        {
            return Objects.hash(dockId, locId, land, approach);
        }

        @Override
        public String toString()
        {
            return "Dock[" + "dockId=" + dockId + ", " + "locId=" + locId + ", " + "land=" + land + ", " + "approach=" + approach + "]";
        }
    }
}
