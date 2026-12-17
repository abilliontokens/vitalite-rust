package com.tonic.services.ground;

import net.runelite.api.Scene;
import net.runelite.api.WorldView;
import java.lang.ref.WeakReference;

/**
 * The ground of one world view as the renderers draw it: its corner heights and which level each tile's floor is on.
 */
final class GroundSurface
{
    private static final int EXTENDED_OFFSET = 40;
    private static final int CACHE_SLOTS = 8;
    @SuppressWarnings("unchecked")
    private static final WeakReference<WorldView>[] CACHE_VIEWS = new WeakReference[CACHE_SLOTS];
    private static final GroundSurface[] CACHE_SURFACES = new GroundSurface[CACHE_SLOTS];
    static final int PLANES = 4;

    private static final int MAX_PLANE = PLANES - 1;

    private final int sizeX;
    private final int sizeY;
    private final int baseX;
    private final int baseY;
    private final int offset;
    private final int[][][] heights;
    private final byte[][][] settings;

    private GroundSurface(int sizeX, int sizeY, int baseX, int baseY, int offset, int[][][] heights, byte[][][] settings)
    {
        this.sizeX = sizeX;
        this.sizeY = sizeY;
        this.baseX = baseX;
        this.baseY = baseY;
        this.offset = offset;
        this.heights = heights;
        this.settings = settings;
    }

    static GroundSurface of(WorldView worldView)
    {
        if (worldView == null)
        {
            return null;
        }
        Scene scene = worldView.getScene();
        if (scene == null || scene.getTileHeights() == null || scene.getExtendedTileSettings() == null)
        {
            return null;
        }
        int offset = worldView.isTopLevel() ? EXTENDED_OFFSET : 0;
        int sizeX = worldView.getSizeX();
        int sizeY = worldView.getSizeY();
        int baseX = worldView.getBaseX();
        int baseY = worldView.getBaseY();
        int[][][] heights = scene.getTileHeights();
        byte[][][] settings = scene.getExtendedTileSettings();
        int hash = System.identityHashCode(worldView);
        int start = (hash ^ (hash >>> 16)) & (CACHE_SLOTS - 1);
        int empty = -1;
        for (int probe = 0; probe < CACHE_SLOTS; probe++)
        {
            int slot = (start + probe) & (CACHE_SLOTS - 1);
            GroundSurface cached = CACHE_SURFACES[slot];
            WeakReference<WorldView> cachedView = CACHE_VIEWS[slot];
            WorldView view = cachedView == null ? null : cachedView.get();
            if (cached == null || view == null)
            {
                if (empty < 0)
                {
                    empty = slot;
                }
                continue;
            }
            if (view != worldView)
            {
                continue;
            }
            if (cached.heights == heights && cached.settings == settings && cached.sizeX == sizeX && cached.sizeY == sizeY && cached.baseX == baseX && cached.baseY == baseY && cached.offset == offset)
            {
                return cached;
            }
            GroundSurface rebuilt = new GroundSurface(sizeX, sizeY, baseX, baseY, offset, heights, settings);
            CACHE_SURFACES[slot] = rebuilt;
            return rebuilt;
        }
        GroundSurface surface = new GroundSurface(sizeX, sizeY, baseX, baseY, offset, heights, settings);
        int slot = empty >= 0 ? empty : start;
        CACHE_VIEWS[slot] = new WeakReference<>(worldView);
        CACHE_SURFACES[slot] = surface;
        return surface;
    }

    int minTile()
    {
        return -offset;
    }

    int maxTileX()
    {
        return sizeX + offset;
    }

    int maxTileY()
    {
        return sizeY + offset;
    }

    int baseX()
    {
        return baseX;
    }

    int baseY()
    {
        return baseY;
    }

    int height(int plane, int cornerX, int cornerY)
    {
        int[][] level = heights[plane];
        int x = Math.min(Math.max(cornerX + offset, 0), level.length - 1);
        int y = Math.min(Math.max(cornerY + offset, 0), level[x].length - 1);
        return level[x][y];
    }

    boolean containsTile(int tileX, int tileY)
    {
        byte[][] bridges = settings[1];
        int x = tileX + offset;
        int y = tileY + offset;
        return x >= 0 && y >= 0 && x < bridges.length && y < bridges[x].length;
    }

    int surfacePlane(int plane, int tileX, int tileY)
    {
        if (plane >= MAX_PLANE)
        {
            return plane;
        }
        byte[][] bridges = settings[1];
        int x = tileX + offset;
        int y = tileY + offset;
        if (x < 0 || y < 0 || x >= bridges.length || y >= bridges[x].length)
        {
            return plane;
        }
        return (bridges[x][y] & 2) == 2 ? plane + 1 : plane;
    }
}
