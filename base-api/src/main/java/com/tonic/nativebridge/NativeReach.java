package com.tonic.nativebridge;

/**
 * Scene-local searches of the loaded scene, one native call each (unit {@code scene-reach}).
 */
public final class NativeReach {
    private NativeReach() {
    }

    /** Floods a scene plane from a tile; {@code flags} is the plane without its inset, indexed {@code x * sizeY + y}. */
    public static native boolean[] flood(int[] flags, int sizeX, int sizeY, int startX, int startY);

    /** Step counts of the walk from a tile to each tile of a scene plane, {@code -1} where it cannot be reached. */
    public static native int[] walkDistances(int[] flags, int sizeX, int sizeY, int startX, int startY);

    /**
     * The strategic path from a tile to the nearest of a set, as {@code packCoords} values without the start, or
     * {@code null} when there is none. {@code localFlags} is the player view's raw flags, indexed
     * {@code x * localH + y}, or {@code null} when the view has none ({@code localW} and {@code localH} are then ignored).
     */
    public static native long[] strategicPath(int sceneSize, int baseX, int baseY, int plane,
        int[] localFlags, int localW, int localH, int localBaseX, int localBaseY, int localPlane,
        int startX, int startY, long[] goals, long[] dangerous, long[] impassible);
}
