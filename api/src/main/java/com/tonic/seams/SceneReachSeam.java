package com.tonic.seams;

import com.tonic.api.game.reach.SceneFlood;
import com.tonic.services.pathfinder.StrategicPathing;
import com.tonic.services.pathfinder.impl.WalkDistances;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class SceneReachSeam {
    private SceneReachSeam() {
    }

    public static boolean[] flood(int[] flags, int width, int height, int inset, int sizeX, int sizeY, int startX, int startY) {
        if (width < 0 || height < 0 || sizeX < 0 || sizeY < 0 || inset < 0
                || (long) width * height != flags.length
                || inset + sizeX > width || inset + sizeY > height) {
            throw new IllegalArgumentException("bad scene dimensions");
        }
        return SceneFlood.floodFlat(flags, width, height, inset, sizeX, sizeY, startX, startY);
    }

    public static int[] walkDistances(int[] flags, int sizeX, int sizeY, int startX, int startY) {
        if (sizeX <= 0 || sizeY <= 0 || (long) sizeX * sizeY != flags.length
                || startX < 0 || startY < 0 || startX >= sizeX || startY >= sizeY) {
            throw new IllegalArgumentException("bad walkDistances dimensions");
        }
        int[][] grid = new int[sizeX][sizeY];
        for (int x = 0; x < sizeX; x++) {
            System.arraycopy(flags, x * sizeY, grid[x], 0, sizeY);
        }
        return WalkDistances.searchFlags(grid, sizeX, sizeY, startX, startY);
    }

    public static String strategicPath(
            int sceneSize, int baseX, int baseY, int plane,
            int[] localFlags, int localW, int localH, int localBaseX, int localBaseY, int localPlane,
            int startX, int startY, long[] goals, long[] dangerous, long[] impassible) {
        if (sceneSize <= 0 || localW < -1 || (localW >= 0 && (localH < 0 || (long) localW * localH != localFlags.length))) {
            return "{\"invalidInput\":\"dims\"}";
        }
        try {
            long[] packed = StrategicPathing.searchFlagsFlat(
                    sceneSize, baseX, baseY, plane,
                    localFlags, localW, localH, localBaseX, localBaseY, localPlane,
                    startX, startY, goals, dangerous, impassible);
            Map<String, Object> out = new LinkedHashMap<>();
            if (packed == null) {
                out.put("path", null);
            } else {
                List<List<Integer>> pts = new ArrayList<>(packed.length);
                for (long v : packed) {
                    List<Integer> pair = new ArrayList<>(2);
                    pair.add((int) (v >>> 32));
                    pair.add((int) v);
                    pts.add(pair);
                }
                out.put("path", pts);
            }
            return SeamJson.toJson(out);
        } catch (Throwable t) {
            return "{\"error\":{\"class\":" + SeamJson.escapeString(t.getClass().getName())
                    + ",\"message\":" + SeamJson.escapeString(t.getMessage()) + "}}";
        }
    }
}
