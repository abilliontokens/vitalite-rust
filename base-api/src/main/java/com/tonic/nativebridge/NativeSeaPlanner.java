package com.tonic.nativebridge;

/**
 * The boat's route planner and hull geometry in Rust (unit {@code sea-planner}): a planner is a handle over a loaded sea
 * map and web, and every query is one call, so a plan crosses once, however long the search.
 *
 * <p>Tiles cross as {@code [x, y, plane]} triples (the planner keeps only those of plane 0, as the original does) and
 * poses as {@code [fineX, fineY, angle]} triples. A hull rule crosses as its flags (1 {@code walkBlockedBlocks}, 2
 * {@code subCells}, 4 {@code wholeRectangle}) and its inset. A native throws the class and message the original throws:
 * {@code IllegalArgumentException} for what its constructors and checks refuse, {@code ArithmeticException},
 * {@code NegativeArraySizeException}, {@code IndexOutOfBoundsException} and {@code OutOfMemoryError} where a plan ends in
 * them, and {@code IllegalStateException} for a handle that is not open.
 */
public final class NativeSeaPlanner {
    private NativeSeaPlanner() {
    }

    /**
     * Makes a planner over a sea map and a web, for a kind of boat, under a hull rule. The planner keeps the map and the
     * web open for as long as it lives, whatever becomes of their own handles.
     *
     * @param seaHandle the sea map's handle ({@code NativeSea.loadSeaMap})
     * @param graphHandle the web's handle ({@code NativeSeaGraph.loadSeaGraph})
     * @param fullSpeed speed at full sail, in fine units a tick
     * @param slowSpeed speed at slow
     * @param ramp speed gained or lost a tick
     * @param speedCap the fastest the boat sails
     * @param ruleFlags the rule's flags: 1 walkBlockedBlocks, 2 subCells, 4 wholeRectangle, or-ed
     * @param ruleInset how far the hull is drawn in from its edge, in fine units
     * @return a handle for the other methods, freed by {@link #freePlanner}
     * @throws IllegalStateException when the sea map or the web is not open
     * @throws IllegalArgumentException with the message of {@code BoatProfile} or {@code HullRule} when either refuses
     */
    public static native long createPlanner(long seaHandle, long graphHandle,
                                            int fullSpeed, int slowSpeed, int ramp, int speedCap,
                                            int ruleFlags, int ruleInset);

    /**
     * Derives a planner from another, as {@code forProfile}, {@code forTrial}, {@code withLane} and {@code withFetid}
     * do: the same sea, web and rule, the parent's profile, bounds, lane and pools but for what is given. The two share
     * the line the planner keeps between plans and the count of lines it searched.
     *
     * @param parentHandle the planner to derive from
     * @param hasProfile whether the next four give the profile of the new planner
     * @param hasBounds whether the next four give the bounds of a trial, in tiles
     * @param laneXY the tiles of the lane as {@code [x, y]} pairs, null to keep the parent's
     * @param fetidXY the fetid pools' tiles as {@code [x, y]} pairs, null to keep the parent's
     * @return a handle for the other methods, freed by {@link #freePlanner}
     * @throws IllegalStateException when the parent is not open
     */
    public static native long derivePlanner(long parentHandle,
                                            boolean hasProfile, int fullSpeed, int slowSpeed, int ramp, int speedCap,
                                            boolean hasBounds, int minX, int minY, int maxX, int maxY,
                                            int[] laneXY, int[] fetidXY);

    /** Frees a planner. A handle that is not open is ignored. */
    public static native void freePlanner(long handle);

    /**
     * How many times a line over the whole sea was searched by this planner or any it shares its count with, as a
     * route through the web's corridor was not found; 0 for a handle that is not open.
     */
    public static native int seaLinesSearched(long handle);

    /**
     * Plans from a pose through one to four objectives in turn, as {@code SeaPlanner.planAhead} does and every other
     * plan funnels into.
     *
     * @param plannerHandle the planner to plan with
     * @param startFineX fine x of the pose the boat starts from
     * @param startFineY fine y of the pose
     * @param startAngle angle of the pose
     * @param speed speed the boat is moving at
     * @param mode throttle mode the boat is in
     * @param holdTicks ticks the boat keeps its throttle and heading before the plan may change them
     * @param rapidsPatches the rapids as {@code [x, y, sizeX, sizeY, stacks]} per patch, in order; null or empty for none
     * @param rapidsStacks stacks of the rapids boost the boat starts with
     * @param rapidsClock clock of that boost
     * @param rapidsEntering stacks the rapids the boat is entering at the start give
     * @param foulingMoves moves of fouling the fetid pools have left on the boat
     * @param foulingContact 1 when the boat lies on the pools, else 0
     * @param objectives {@code [x, y, plane, reach, byHull, swept]} per objective, byHull and swept 0 or 1
     * @param avoidedMask the water families to keep out of, bit {@code number - 1} of the numbers 1 to 13
     * @param avoidedTiles tiles that cost extra to cross, {@code [x, y, plane]} each; null or empty for none
     * @param obstacleAlways tiles the hull must never touch, {@code [x, y, plane]} each; null or empty for none
     * @param obstacleByTick tiles the hull must not touch at a tick, as {@code [count, x, y, plane, ...]} for each tick
     *     from the start; null or empty for none
     * @param anytime whether the best partial way is the answer when no full way is found
     * @return {@code {int[] poseTriples, int[] throttles, int[] speeds, int[] stats}}: the poses as
     *     {@code [fineX, fineY, angle]} each (none when no way was found), the throttle mode and the speed at each pose,
     *     and {@code {polls, expansions, hullFits, pushes, peakOpen, tiles, cost, heuristic}}
     */
    public static native Object[] planAhead(long plannerHandle,
                                            int startFineX, int startFineY, int startAngle,
                                            int speed, int mode, int holdTicks,
                                            int gustFrom, int gustMoves, int gustImmune,
                                            int[] rapidsPatches,
                                            int rapidsStacks, int rapidsClock, int rapidsEntering,
                                            int foulingMoves, int foulingContact,
                                            int[] objectives,
                                            boolean stop,
                                            int hullHalfAcross, int hullHalfAlong,
                                            int avoidedMask,
                                            int[] avoidedTiles,
                                            int[] obstacleAlways,
                                            int[] obstacleByTick,
                                            boolean anytime);

    /**
     * Whether a hull sailing poses a tick apart keeps off what lies in the way, tick by tick from one of them, as
     * {@code SeaPlanner.clearOf} does.
     *
     * @param poseTriples the poses as {@code [fineX, fineY, angle]} each
     * @param from index of the pose to check from
     * @param obstacleAlways tiles the hull must never touch, {@code [x, y, plane]} each; null or empty for none
     * @param obstacleByTick tiles the hull must not touch at a tick, as {@link #planAhead} takes them
     * @throws IllegalArgumentException when {@code from} is not the index of a pose
     */
    public static native boolean clearOf(int halfAcross, int halfAlong,
                                         int[] poseTriples, int from,
                                         int[] obstacleAlways, int[] obstacleByTick);

    /**
     * Whether every cell of the hull the rule tests is water the rule allows, as {@code BoatHull.fits} does.
     *
     * @throws IllegalStateException when the sea map is not open
     */
    public static native boolean hullFits(long seaHandle, int halfAcross, int halfAlong,
                                          int ruleFlags, int ruleInset,
                                          int fineX, int fineY, int angle);

    /**
     * The cells the rule tests that are not water it allows, nearest the stern first.
     *
     * @return {@code [cellX, cellY]} per cell, in cells of 32 fine units
     * @throws IllegalStateException when the sea map is not open
     */
    public static native int[] hullOffending(long seaHandle, int halfAcross, int halfAlong,
                                             int ruleFlags, int ruleInset,
                                             int fineX, int fineY, int angle);

    /**
     * The ground tiles any cell of the hull lies on, nearest the stern first, each once.
     *
     * @return {@code [x, y]} per tile
     */
    public static native int[] hullTiles(int halfAcross, int halfAlong, int fineX, int fineY, int angle);

    /**
     * Whether the hull fits at every sample of a move, 64 fine units apart, turning along the shortest arc.
     *
     * @throws IllegalStateException when the sea map is not open
     */
    public static native boolean hullSweptFits(long seaHandle, int halfAcross, int halfAlong,
                                               int ruleFlags, int ruleInset,
                                               int fromX, int fromY, int fromAngle,
                                               int toX, int toY, int toAngle);

    /** The least clearance a pivot's tile can have for the hull to be sure to fit at any pose on it. */
    public static native int hullClearanceToFit(int halfAcross, int halfAlong);
}
