package com.tonic.services.pathfinder.collision;

import net.runelite.api.coords.WorldPoint;

public interface CollisionMap {
    boolean walkable(int packed);
    boolean walkable(short x, short y, byte z);
    byte all(short x, short y, byte z);
    byte n(short x, short y, byte z);
    byte e(short x, short y, byte z);

    default byte s(short x, short y, byte z) {
        return n(x, (short) (y - 1), z);
    }

    default byte w(short x, short y, byte z) {
        return e((short)(x - 1), y, z);
    }

    default byte ne(short x, short y, byte z) {
        return (byte)(n(x, y, z) & e(x, y, z) & e(x, (short)(y + 1), z) & n((short)(x + 1), y, z));
    }

    default byte nw(short x, short y, byte z) {
        return (byte)(n(x, y, z) & w(x, y, z) & w(x, (short)(y + 1), z) & n((short)(x - 1), y, z));
    }

    default byte se(short x, short y, byte z) {
        return (byte)(s(x, y, z) & e(x, y, z) & e(x, (short)(y - 1), z) & s((short)(x + 1), y, z));
    }

    default byte sw(short x, short y, byte z) {
        return (byte)(s(x, y, z) & w(x, y, z) & w(x, (short)(y - 1), z) & s((short)(x - 1), y, z));
    }

    /**
     * The native view a search runs over: the handle of this map in the native collision registry, or of a table
     * registered there. Opening it is the implementation's business; a map reads through Java when it has none.
     *
     * @return the native view a search runs over, 0 when there is none
     */
    default long nativeView() {
        return 0;
    }

    /**
     * Finds the nearest walkable point using Euclidean distance priority.
     * @param start The starting WorldPoint
     * @param maxRadius Maximum distance to search
     * @return The nearest walkable WorldPoint, or null if none found
     */
    default WorldPoint nearestWalkableEuclidean(WorldPoint start, int maxRadius) {
        int x = start.getX();
        int y = start.getY();
        byte z = (byte) start.getPlane();

        int[] found = nearestWalkableXY(x, y, z, maxRadius);
        if (found == null) {
            return null;
        }
        return found[0] == x && found[1] == y ? start : new WorldPoint(found[0], found[1], z);
    }

    /**
     * Finds the nearest walkable tile of a plane using Euclidean distance priority: the tile itself when it is walkable,
     * else the closest walkable tile of the rings around it, the first of equally close ones in scan order (x, then y).
     * @param x The starting x
     * @param y The starting y
     * @param z The plane
     * @param maxRadius Maximum distance to search
     * @return The nearest walkable tile as {x, y}, or null if none found
     */
    default int[] nearestWalkableXY(int x, int y, byte z, int maxRadius) {
        if (walkable((short) x, (short) y, z)) {
            return new int[]{x, y};
        }

        boolean found = false;
        int bestX = 0;
        int bestY = 0;
        int bestDistSq = Integer.MAX_VALUE;

        for (int r = 1; r <= maxRadius; r++) {
            // If we found something and current ring can't beat it, stop
            if (found && r * r > bestDistSq) {
                break;
            }

            for (int dx = -r; dx <= r; dx++) {
                for (int dy = -r; dy <= r; dy++) {
                    // Only check perimeter of this ring
                    if (Math.abs(dx) != r && Math.abs(dy) != r) {
                        continue;
                    }

                    int distSq = dx * dx + dy * dy;
                    if (distSq < bestDistSq && walkable((short) (x + dx), (short) (y + dy), z)) {
                        bestDistSq = distSq;
                        bestX = x + dx;
                        bestY = y + dy;
                        found = true;
                    }
                }
            }
        }

        return found ? new int[]{bestX, bestY} : null;
    }
}