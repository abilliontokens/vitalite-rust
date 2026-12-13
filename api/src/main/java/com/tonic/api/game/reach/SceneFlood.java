package com.tonic.api.game.reach;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeReach;
import it.unimi.dsi.fastutil.ints.IntArrayFIFOQueue;
import net.runelite.api.CollisionDataFlag;
/**
 * The tiles of a scene that can be walked to from one tile, stepping straight across edges with no wall onto tiles nothing takes up
 */
public final class SceneFlood
{
    private static final int[][] STEPS = {
            {0, -1, CollisionDataFlag.BLOCK_MOVEMENT_SOUTH},
            {0, 1, CollisionDataFlag.BLOCK_MOVEMENT_NORTH},
            {-1, 0, CollisionDataFlag.BLOCK_MOVEMENT_WEST},
            {1, 0, CollisionDataFlag.BLOCK_MOVEMENT_EAST}
    };

    private SceneFlood()
    {
    }

    /**
     * Floods the scene from a tile
     * @param map the plane's collision
     * @param x the scene column walked from
     * @param y the scene row walked from
     * @return the walkable tiles by scene column then row, the start included, all false when the start lies outside the scene
     */
    public static boolean[][] flood(SceneCollision map, int x, int y)
    {
        int sizeX = map.getSizeX();
        int sizeY = map.getSizeY();
        boolean[][] visited = new boolean[sizeX][sizeY];
        if (!map.inside(x, y))
        {
            return visited;
        }
        int[] flatFlags = new int[sizeX * sizeY];
        for (int cx = 0; cx < sizeX; cx++)
        {
            for (int cy = 0; cy < sizeY; cy++)
            {
                flatFlags[cx * sizeY + cy] = map.flags(cx, cy);
            }
        }
        boolean[] flat = floodFlat(flatFlags, sizeX, sizeY, 0, sizeX, sizeY, x, y);
        for (int cx = 0; cx < sizeX; cx++)
        {
            System.arraycopy(flat, cx * sizeY, visited[cx], 0, sizeY);
        }
        return visited;
    }

    public static boolean[] floodFlat(int[] flags, int width, int height, int inset, int sizeX, int sizeY, int startX, int startY)
    {
        if (NativeBridge.use("scene-reach")
                && width >= 0 && height >= 0 && inset >= 0 && sizeX >= 0 && sizeY >= 0
                && sizeX <= 65535 && sizeY <= 65535
                && (long) width * height == flags.length
                && (long) inset + sizeX <= width && (long) inset + sizeY <= height)
        {
            int[] packed;
            if (inset == 0 && width == sizeX && height == sizeY)
            {
                packed = flags;
            }
            else
            {
                packed = new int[sizeX * sizeY];
                for (int cx = 0; cx < sizeX; cx++)
                {
                    System.arraycopy(flags, (cx + inset) * height + inset, packed, cx * sizeY, sizeY);
                }
            }
            return NativeReach.flood(packed, sizeX, sizeY, startX, startY);
        }
        boolean[] visited = new boolean[sizeX * sizeY];
        if (startX < 0 || startY < 0 || startX >= sizeX || startY >= sizeY)
        {
            return visited;
        }
        IntArrayFIFOQueue queue = new IntArrayFIFOQueue();
        visited[startX * sizeY + startY] = true;
        queue.enqueue(startX << 16 | startY);
        while (!queue.isEmpty())
        {
            int point = queue.dequeueInt();
            int fromX = point >>> 16;
            int fromY = point & 0xFFFF;
            int from = flags[(fromX + inset) * height + (fromY + inset)];
            for (int[] step : STEPS)
            {
                int toX = fromX + step[0];
                int toY = fromY + step[1];
                if (toX < 0 || toY < 0 || toX >= sizeX || toY >= sizeY)
                {
                    continue;
                }
                int idx = toX * sizeY + toY;
                if (visited[idx] || (from & step[2]) != 0 || (flags[(toX + inset) * height + (toY + inset)] & SceneCollision.BLOCK_TILE) != 0)
                {
                    continue;
                }
                visited[idx] = true;
                queue.enqueue(toX << 16 | toY);
            }
        }
        return visited;
    }
}
