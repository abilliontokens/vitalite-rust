package com.tonic.seams;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;

import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * Seam for the sea-planner unit: the boat's route search ({@code SeaPlanner} with its grid, passage, corridor, barrier
 * and heap helpers, and the {@code SeaRoute} it makes) and the hull geometry it stands on ({@code BoatHull},
 * {@code HullRule}, {@code BoatProfile}, {@code BoatKinematics}, {@code BoatPose}, {@code Compass}, {@code SeaArea},
 * {@code FetidWaters}, {@code Rapids}, {@code RapidsBoost}). Three exports, one compact JSON document in and one out
 * (ADR-018). Every class of the original is reached by reflection through its public constructors and methods, with the
 * one exception of {@code SeaPlanner.seaLinesSearched()}, which is package-private.
 *
 * <p>The sea and the web are the repository's own, loaded once as {@code Sailing.sea()} and {@code Sailing.graph()} load
 * them: {@code SeaMap.load(242)} and {@code SeaGraph.load()}. The port reads the same two files embedded in its crate
 * (the sea map byte for byte, the web as the version 2 file that {@code rust/tools/GraphV2Converter.java} makes).
 *
 * <h3>{@code plan(String scenarioJson)}</h3>
 * <pre>
 * {"rule":null|"STRICT"|"CALIBRATED"|[walkBlockedBlocks,subCells,wholeRectangle,inset],
 *  "profile":null|[full,slow,ramp,cap],
 *  "calls":[call,...]}
 * </pre>
 * The scenario makes one planner over the sea and the web, {@code new SeaPlanner(sea, graph, rule, profile)} (the
 * calibrated rule and the raft's profile for {@code null}), and runs its calls one after the other on planners derived
 * from it, so that the line the planner keeps between plans and the count of lines it searched are what a long-lived
 * planner has. A call:
 * <pre>
 * {"op":"plan"|"planSimple"|"planThrough"|"planWithin"|"planThroughAll"|"planAhead",
 *  "derive":null|{"profile":[full,slow,ramp,cap],"bounds":[minX,minY,maxX,maxY],"lane":[tile,...],"fetid":[tile,...]},
 *  "start":[fineX,fineY,angle], "speed":int, "mode":int, "holdTicks":int, "boost":int, "gust":[from,moves,immune],
 *  "rapids":[[x,y,sizeX,sizeY,stacks],...], "rapidsBoost":[stacks,clock], "entering":int, "fouling":[moves,contact],
 *  "goal":tile, "reach":int, "objectives":[[x,y,reach,byHull,swept(,plane)],...], "stop":bool,
 *  "hull":[halfAcross,halfAlong], "avoided":int, "avoidedTiles":[tile,...],
 *  "obstacles":{"always":[tile,...],"byTick":[[tile,...],...]}}
 * </pre>
 * A tile is {@code [x,y]} or {@code [x,y,plane]} (plane 0). A flag ({@code byHull}, {@code swept}, {@code contact}) is
 * 0 or 1. {@code avoided} is the families to keep out of as a mask, bit {@code number - 1} for the families numbered 1
 * to 13 ({@code NONE} is always in the set, as every set {@code WaterFamily.avoided} makes holds it). A planner is
 * derived in the order a production plan derives it: {@code forProfile}, {@code forTrial}, {@code withLane},
 * {@code withFetid}, each only when its key is given and not null. {@code planSimple} calls the five-argument
 * {@code plan} ({@code start}, {@code goal}, {@code hull}, {@code avoided}, {@code avoidedTiles}); {@code plan} the
 * twelve-argument one ({@code goal}, {@code boost} moves of gust, {@code rapids}); the others take the fields their
 * overloads take. A field a call does not name has its default (0, no rapids, no obstacles, no fouling, no gust), and a
 * key that is given with {@code null} is refused unless it is {@code derive}, {@code rule} or {@code profile}.
 * {@code planAhead} always plans ahead with {@code holdTicks} 0.
 *
 * <p>The arguments are built in this order, and the first constructor of the original to refuse ends the call with its
 * exception: the derivation, the start pose, the hull, then for {@code plan} the rapids, their boost and the goal, for
 * {@code planThroughAll} the rapids, their boost and the objectives, for {@code planAhead} the gust, the rapids, their
 * boost, the fouling, the objectives and the obstacles.
 *
 * <p>Output: {@code {"error":null,"results":[result,...],"seaLinesSearched":n}}, a result being
 * {@code {"error":null,"empty":bool,"goal":[x,y,plane]|null,"poses":[fineX,fineY,angle,...],"throttles":[...],
 * "speeds":[...],"stats":{"polls":..,"expansions":..,"hullFits":..,"pushes":..,"peakOpen":..,"tiles":..,"cost":..,
 * "heuristic":..}}} or {@code {"error":{"class":..,"message":..}}}; {@code Stats.millis} is left out (a clock). An
 * exception of the original in a call is that call's result; one in the planner's construction is the whole answer's
 * {@code error}. Input the seam refuses is {@code {"invalidInput":"<field>"}}, the first field refused in the order
 * rule, profile, calls, then per call op, derive, start, speed, mode, holdTicks, boost, gust, rapids, rapidsBoost,
 * entering, fouling, goal, reach, objectives, stop, hull, avoided, avoidedTiles, obstacles; a malformed document is
 * {@code "json"}.
 *
 * <h3>{@code clearOf(String scenarioJson)}</h3>
 * {@code {"hull":[halfAcross,halfAlong],"poses":[[fineX,fineY,angle],...],"from":int,"obstacles":{...}}} for the static
 * {@code SeaPlanner.clearOf}; output {@code {"error":null,"clear":bool}} or an {@code error} object. The hull, the poses
 * and the obstacles are built in that order.
 *
 * <h3>{@code hull(String scenarioJson)}</h3>
 * {@code {"op":"fits"|"offending"|"tiles"|"sweptFits"|"clearanceToFit","hull":[halfAcross,halfAlong],
 * "rule":null|"STRICT"|"CALIBRATED"|[...],"poses":[pose,...],"tos":[pose,...],"hulls":[[halfAcross,halfAlong],...]}}.
 * {@code fits}, {@code offending} and {@code tiles} take the hull and the poses; {@code sweptFits} the hull and the
 * poses moved from with the poses moved to ({@code tos}, as many); {@code clearanceToFit} the {@code hulls}. Output
 * {@code {"error":null,"fits":"0110..."}} (a digit a pose), {@code {"error":null,"cells":[[cellX,cellY,...],...]}},
 * {@code {"error":null,"tiles":[[x,y,...],...]}} or {@code {"error":null,"clearance":[...]}}, or an {@code error}
 * object. The hull is built first, then the rule.
 */
public final class SeaPlannerSeam {
    private static final String SEA = "com.tonic.services.pathfinder.sailing.sea.";
    private static final String POINT = "net.runelite.api.coords.WorldPoint";
    private static final int REVISION = 242;
    /** The families a mask can name: the numbers 1 to 13 that {@code WaterFamily} has, bits 0 to 12. */
    private static final int FAMILIES = 13;

    /** The reflected original, built once. */
    private static Api api;
    /** The bundled sea map and web, loaded once: every case asks the same ones. */
    private static Object bundledSea;
    private static Object bundledGraph;

    private SeaPlannerSeam() {
    }

    public static String plan(String scenarioJson) {
        try {
            JsonObject in = root(scenarioJson);
            RuleSpec rule = rule(in.get("rule"));
            int[] profile = nullable(in.get("profile")) ? null : ints(in.get("profile"), "profile", 4);
            List<Call> calls = new ArrayList<>();
            for (JsonElement element : array(in.get("calls"), "calls")) {
                calls.add(call(element));
            }
            return run(rule, profile, calls);
        } catch (Bad bad) {
            return invalid(bad);
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    public static String clearOf(String scenarioJson) {
        try {
            JsonObject in = root(scenarioJson);
            int[] hull = ints(in.get("hull"), "hull", 2);
            int[][] poses = rows(in.get("poses"), "poses", 3);
            int from = intOf(in.get("from"), "from");
            ObstacleSpec spec = obstacles(in.get("obstacles"));
            Api api = api();
            Object boatHull = newHull(api, hull);
            List<Object> list = new ArrayList<>();
            for (int[] pose : poses) {
                list.add(newPose(api, pose));
            }
            Object obstacles = newObstacles(api, spec);
            boolean clear = (Boolean) invoke(api.clearOf, null, list, from, boatHull, obstacles);
            return "{\"error\":null,\"clear\":" + clear + "}";
        } catch (Bad bad) {
            return invalid(bad);
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    public static String hull(String scenarioJson) {
        try {
            JsonObject in = root(scenarioJson);
            String op = opOf(in.get("op"));
            Api api = api();
            if (op.equals("clearanceToFit")) {
                int[][] hulls = rows(in.get("hulls"), "hulls", 2);
                List<Object> built = new ArrayList<>();
                for (int[] hull : hulls) {
                    built.add(newHull(api, hull));
                }
                StringBuilder sb = new StringBuilder(32 + hulls.length * 4).append("{\"error\":null,\"clearance\":[");
                for (int i = 0; i < built.size(); i++) {
                    sb.append(i > 0 ? "," : "").append(invoke(api.clearanceToFit, built.get(i)));
                }
                return sb.append("]}").toString();
            }
            int[] hull = ints(in.get("hull"), "hull", 2);
            RuleSpec ruleSpec = rule(in.get("rule"));
            int[][] poses = rows(in.get("poses"), "poses", 3);
            int[][] tos = op.equals("sweptFits") ? movedTo(in.get("tos"), poses.length) : null;
            Object boatHull = newHull(api, hull);
            Object rule = newRule(api, ruleSpec);
            Object sea = bundled(api)[0];
            StringBuilder sb = new StringBuilder(64 + poses.length * 8);
            switch (op) {
                case "fits":
                case "sweptFits": {
                    sb.append("{\"error\":null,\"fits\":\"");
                    for (int i = 0; i < poses.length; i++) {
                        Object from = newPose(api, poses[i]);
                        boolean fits = op.equals("fits")
                                ? (Boolean) invoke(api.fits, boatHull, sea, from, rule)
                                : (Boolean) invoke(api.sweptFits, boatHull, sea, from, newPose(api, tos[i]), rule);
                        sb.append(fits ? '1' : '0');
                    }
                    return sb.append("\"}").toString();
                }
                case "offending": {
                    sb.append("{\"error\":null,\"cells\":[");
                    for (int i = 0; i < poses.length; i++) {
                        List<?> cells = (List<?>) invoke(api.offendingCells, boatHull, sea, newPose(api, poses[i]), rule);
                        sb.append(i > 0 ? "," : "").append('[');
                        for (int c = 0; c < cells.size(); c++) {
                            sb.append(c > 0 ? "," : "").append(invoke(api.cellX, cells.get(c))).append(',').append(invoke(api.cellY, cells.get(c)));
                        }
                        sb.append(']');
                    }
                    return sb.append("]}").toString();
                }
                default: {
                    sb.append("{\"error\":null,\"tiles\":[");
                    for (int i = 0; i < poses.length; i++) {
                        List<?> tiles = (List<?>) invoke(api.hullTiles, boatHull, newPose(api, poses[i]));
                        sb.append(i > 0 ? "," : "").append('[');
                        for (int t = 0; t < tiles.size(); t++) {
                            sb.append(t > 0 ? "," : "").append(invoke(api.pointX, tiles.get(t))).append(',').append(invoke(api.pointY, tiles.get(t)));
                        }
                        sb.append(']');
                    }
                    return sb.append("]}").toString();
                }
            }
        } catch (Bad bad) {
            return invalid(bad);
        } catch (Throwable t) {
            return "{\"error\":" + errorOf(t) + "}";
        }
    }

    // ───────────────────────────────── the plan scenario ─────────────────────────────────

    private static String run(RuleSpec ruleSpec, int[] profileSpec, List<Call> calls) throws Throwable {
        Api api = api();
        Object[] bundled = bundled(api);
        Object rule = newRule(api, ruleSpec);
        Object profile = profileSpec == null ? api.raft : newProfile(api, profileSpec);
        Object base = create(api.planner, bundled[0], bundled[1], rule, profile);
        StringBuilder sb = new StringBuilder(256).append("{\"error\":null,\"results\":[");
        for (int i = 0; i < calls.size(); i++) {
            sb.append(i > 0 ? "," : "");
            try {
                sb.append(route(api, calls.get(i), base));
            } catch (Throwable t) {
                sb.append("{\"error\":").append(errorOf(t)).append('}');
            }
        }
        return sb.append("],\"seaLinesSearched\":").append(invoke(api.seaLinesSearched, base)).append('}').toString();
    }

    /** One call: the planner derived for it, the arguments built in the order the production caller builds them, the plan, and what it made. */
    private static String route(Api api, Call c, Object base) throws Throwable {
        Object planner = base;
        if (c.derive != null) {
            if (c.derive.profile != null) {
                planner = invoke(api.forProfile, planner, newProfile(api, c.derive.profile));
            }
            if (c.derive.bounds != null) {
                planner = invoke(api.forTrial, planner, create(api.area, c.derive.bounds[0], c.derive.bounds[1], c.derive.bounds[2], c.derive.bounds[3]));
            }
            if (c.derive.lane != null) {
                planner = invoke(api.withLane, planner, points(api, c.derive.lane));
            }
            if (c.derive.fetid != null) {
                planner = invoke(api.withFetid, planner, create(api.fetid, points(api, c.derive.fetid)));
            }
        }
        Object start = newPose(api, c.start);
        Object hull = newHull(api, c.hull);
        Object route;
        switch (c.op) {
            case "planSimple": {
                Object goal = create(api.point, c.goal[0], c.goal[1], c.goal[2]);
                route = invoke(api.plan5, planner, start, goal, hull, families(api, c.avoided), points(api, c.avoidedTiles));
                break;
            }
            case "plan":
            case "planThrough":
            case "planWithin": {
                Object rapids = newRapids(api, c.rapids);
                Object boost = create(api.boost, c.rapidsBoost[0], c.rapidsBoost[1]);
                Object goal = create(api.point, c.goal[0], c.goal[1], c.goal[2]);
                if (c.op.equals("plan")) {
                    route = invoke(api.plan12, planner, start, c.speed, c.mode, c.holdTicks, c.boost, rapids, boost, c.entering, goal, hull, families(api, c.avoided), points(api, c.avoidedTiles));
                } else {
                    route = invoke(c.op.equals("planThrough") ? api.planThrough : api.planWithin, planner, start, c.speed, c.mode, c.holdTicks, c.boost, rapids, boost, c.entering, goal, c.reach, hull, families(api, c.avoided), points(api, c.avoidedTiles));
                }
                break;
            }
            case "planThroughAll": {
                Object rapids = newRapids(api, c.rapids);
                Object boost = create(api.boost, c.rapidsBoost[0], c.rapidsBoost[1]);
                List<Object> objectives = newObjectives(api, c.objectives);
                route = invoke(api.planThroughAll, planner, start, c.speed, c.mode, c.holdTicks, c.boost, rapids, boost, c.entering, objectives, hull, families(api, c.avoided), points(api, c.avoidedTiles));
                break;
            }
            default: {
                Object gust = create(api.gust, c.gust[0], c.gust[1], c.gust[2]);
                Object rapids = newRapids(api, c.rapids);
                Object boost = create(api.boost, c.rapidsBoost[0], c.rapidsBoost[1]);
                Object fouling = create(api.fouling, c.fouling[0], c.fouling[1] != 0);
                List<Object> objectives = newObjectives(api, c.objectives);
                Object obstacles = newObstacles(api, c.obstacles);
                route = invoke(api.planAhead, planner, start, c.speed, c.mode, gust, rapids, boost, c.entering, fouling, objectives, c.stop, hull, families(api, c.avoided), points(api, c.avoidedTiles), obstacles);
                break;
            }
        }
        return render(api, route);
    }

    private static String render(Api api, Object route) throws Throwable {
        List<?> poses = (List<?>) invoke(api.routePoses, route);
        StringBuilder sb = new StringBuilder(160 + poses.size() * 24).append("{\"error\":null,\"empty\":")
                .append(invoke(api.routeEmpty, route)).append(",\"goal\":");
        Object goal = invoke(api.routeGoal, route);
        if (goal == null) {
            sb.append("null");
        } else {
            sb.append('[').append(invoke(api.pointX, goal)).append(',').append(invoke(api.pointY, goal)).append(',')
                    .append(invoke(api.pointPlane, goal)).append(']');
        }
        sb.append(",\"poses\":[");
        for (int i = 0; i < poses.size(); i++) {
            Object pose = poses.get(i);
            sb.append(i > 0 ? "," : "").append(invoke(api.poseX, pose)).append(',').append(invoke(api.poseY, pose)).append(',')
                    .append(invoke(api.poseAngle, pose));
        }
        sb.append("],\"throttles\":[");
        for (int i = 0; i < poses.size(); i++) {
            sb.append(i > 0 ? "," : "").append(invoke(api.throttleTo, route, i));
        }
        sb.append("],\"speeds\":[");
        for (int i = 0; i < poses.size(); i++) {
            sb.append(i > 0 ? "," : "").append(invoke(api.speedAt, route, i));
        }
        Object stats = invoke(api.routeStats, route);
        return sb.append("],\"stats\":{\"polls\":").append(invoke(api.polls, stats))
                .append(",\"expansions\":").append(invoke(api.expansions, stats))
                .append(",\"hullFits\":").append(invoke(api.hullFits, stats))
                .append(",\"pushes\":").append(invoke(api.pushes, stats))
                .append(",\"peakOpen\":").append(invoke(api.peakOpen, stats))
                .append(",\"tiles\":").append(invoke(api.tiles, stats))
                .append(",\"cost\":").append(invoke(api.cost, stats))
                .append(",\"heuristic\":").append(invoke(api.heuristic, stats)).append("}}").toString();
    }

    // ───────────────────────────────── building the original's objects ─────────────────────────────────

    private static Object newPose(Api api, int[] pose) throws Throwable {
        return create(api.pose, pose[0], pose[1], pose[2]);
    }

    private static Object newHull(Api api, int[] hull) throws Throwable {
        return create(api.hull, hull[0], hull[1]);
    }

    private static Object newProfile(Api api, int[] profile) throws Throwable {
        return create(api.profile, profile[0], profile[1], profile[2], profile[3]);
    }

    private static Object newRule(Api api, RuleSpec rule) throws Throwable {
        if (rule.name != null) {
            return api.ruleClass.getField(rule.name).get(null);
        }
        return create(api.ruleConstructor, rule.fields[0] != 0, rule.fields[1] != 0, rule.fields[2] != 0, rule.fields[3]);
    }

    /** The tiles as a set of points, in the order given (a repeated tile is one). */
    private static Set<Object> points(Api api, int[][] tiles) throws Throwable {
        Set<Object> set = new LinkedHashSet<>();
        for (int[] tile : tiles) {
            set.add(create(api.point, tile[0], tile[1], tile[2]));
        }
        return set;
    }

    private static Set<Object> families(Api api, int mask) throws Throwable {
        Set<Object> set = new LinkedHashSet<>();
        set.add(invoke(api.familyOf, null, 0));
        for (int bit = 0; bit < FAMILIES; bit++) {
            if ((mask & 1 << bit) != 0) {
                set.add(invoke(api.familyOf, null, bit + 1));
            }
        }
        return set;
    }

    private static Object newRapids(Api api, int[][] patches) throws Throwable {
        List<Object> list = new ArrayList<>();
        for (int[] patch : patches) {
            list.add(create(api.patch, patch[0], patch[1], patch[2], patch[3], patch[4]));
        }
        return create(api.rapids, list);
    }

    private static List<Object> newObjectives(Api api, int[][] objectives) throws Throwable {
        List<Object> list = new ArrayList<>();
        for (int[] objective : objectives) {
            list.add(create(api.objective, create(api.point, objective[0], objective[1], objective[5]), objective[2], objective[3] != 0, objective[4] != 0));
        }
        return list;
    }

    private static Object newObstacles(Api api, ObstacleSpec obstacles) throws Throwable {
        List<Set<Object>> byTick = new ArrayList<>();
        for (int[][] tick : obstacles.byTick) {
            byTick.add(points(api, tick));
        }
        return create(api.obstacles, points(api, obstacles.always), byTick);
    }

    // ───────────────────────────────── reading the scenario ─────────────────────────────────

    private static final class Bad extends Exception {
        Bad(String field) {
            super(field, null, false, false);
        }
    }

    private static String invalid(Bad bad) {
        return "{\"invalidInput\":" + SeamJson.escapeString(bad.getMessage()) + "}";
    }

    private static final class RuleSpec {
        /** STRICT or CALIBRATED, or null when the fields give the rule. */
        String name;
        int[] fields;
    }

    private static final class Derive {
        int[] profile;
        int[] bounds;
        int[][] lane;
        int[][] fetid;
    }

    private static final class ObstacleSpec {
        int[][] always = new int[0][];
        int[][][] byTick = new int[0][][];
    }

    private static final class Call {
        String op;
        Derive derive;
        int[] start;
        int speed;
        int mode;
        int holdTicks;
        int boost;
        int[] gust = {0, 0, 0};
        int[][] rapids = new int[0][];
        int[] rapidsBoost = {0, 0};
        int entering;
        int[] fouling = {0, 0};
        int[] goal;
        int reach;
        int[][] objectives = new int[0][];
        boolean stop;
        int[] hull;
        int avoided;
        int[][] avoidedTiles = new int[0][];
        ObstacleSpec obstacles = new ObstacleSpec();
    }

    private static Call call(JsonElement element) throws Bad {
        if (element == null || !element.isJsonObject()) {
            throw new Bad("calls");
        }
        JsonObject in = element.getAsJsonObject();
        Call c = new Call();
        JsonElement op = in.get("op");
        if (op == null || !op.isJsonPrimitive() || !op.getAsJsonPrimitive().isString()) {
            throw new Bad("op");
        }
        c.op = op.getAsString();
        switch (c.op) {
            case "plan":
            case "planSimple":
            case "planThrough":
            case "planWithin":
            case "planThroughAll":
            case "planAhead":
                break;
            default:
                throw new Bad("op");
        }
        if (!nullable(in.get("derive"))) {
            c.derive = derive(in.get("derive"));
        }
        c.start = ints(in.get("start"), "start", 3);
        c.speed = optInt(in, "speed", 0);
        c.mode = optInt(in, "mode", 0);
        c.holdTicks = optInt(in, "holdTicks", 0);
        c.boost = optInt(in, "boost", 0);
        if (in.has("gust")) {
            c.gust = ints(in.get("gust"), "gust", 3);
        }
        if (in.has("rapids")) {
            c.rapids = rows(in.get("rapids"), "rapids", 5);
        }
        if (in.has("rapidsBoost")) {
            c.rapidsBoost = ints(in.get("rapidsBoost"), "rapidsBoost", 2);
        }
        c.entering = optInt(in, "entering", 0);
        if (in.has("fouling")) {
            c.fouling = ints(in.get("fouling"), "fouling", 2);
            if (c.fouling[1] != 0 && c.fouling[1] != 1) {
                throw new Bad("fouling");
            }
        }
        boolean toGoal = !c.op.equals("planThroughAll") && !c.op.equals("planAhead");
        if (toGoal) {
            c.goal = tile(in.get("goal"), "goal");
        }
        if (c.op.equals("planThrough") || c.op.equals("planWithin")) {
            c.reach = intOf(in.get("reach"), "reach");
        }
        if (!toGoal) {
            c.objectives = rows(in.get("objectives"), "objectives", 5, 6);
            for (int[] objective : c.objectives) {
                if ((objective[3] != 0 && objective[3] != 1) || (objective[4] != 0 && objective[4] != 1)) {
                    throw new Bad("objectives");
                }
            }
        }
        if (in.has("stop")) {
            JsonElement stop = in.get("stop");
            if (!stop.isJsonPrimitive() || !stop.getAsJsonPrimitive().isBoolean()) {
                throw new Bad("stop");
            }
            c.stop = stop.getAsBoolean();
        }
        c.hull = ints(in.get("hull"), "hull", 2);
        c.avoided = optInt(in, "avoided", 0);
        if (c.avoided >>> FAMILIES != 0) {
            throw new Bad("avoided");
        }
        if (in.has("avoidedTiles")) {
            c.avoidedTiles = tiles(in.get("avoidedTiles"), "avoidedTiles");
        }
        if (in.has("obstacles")) {
            c.obstacles = obstacles(in.get("obstacles"));
        }
        return c;
    }

    private static Derive derive(JsonElement element) throws Bad {
        if (!element.isJsonObject()) {
            throw new Bad("derive");
        }
        JsonObject in = element.getAsJsonObject();
        Derive derive = new Derive();
        if (!nullable(in.get("profile"))) {
            derive.profile = ints(in.get("profile"), "derive", 4);
        }
        if (!nullable(in.get("bounds"))) {
            derive.bounds = ints(in.get("bounds"), "derive", 4);
        }
        if (!nullable(in.get("lane"))) {
            derive.lane = tiles(in.get("lane"), "derive");
        }
        if (!nullable(in.get("fetid"))) {
            derive.fetid = tiles(in.get("fetid"), "derive");
        }
        return derive;
    }

    private static RuleSpec rule(JsonElement element) throws Bad {
        RuleSpec rule = new RuleSpec();
        if (nullable(element)) {
            rule.name = "CALIBRATED";
        } else if (element.isJsonPrimitive() && element.getAsJsonPrimitive().isString()) {
            rule.name = element.getAsString();
            if (!rule.name.equals("STRICT") && !rule.name.equals("CALIBRATED")) {
                throw new Bad("rule");
            }
        } else {
            rule.fields = ints(element, "rule", 4);
            for (int i = 0; i < 3; i++) {
                if (rule.fields[i] != 0 && rule.fields[i] != 1) {
                    throw new Bad("rule");
                }
            }
        }
        return rule;
    }

    private static ObstacleSpec obstacles(JsonElement element) throws Bad {
        if (nullable(element) || !element.isJsonObject()) {
            throw new Bad("obstacles");
        }
        JsonObject in = element.getAsJsonObject();
        ObstacleSpec obstacles = new ObstacleSpec();
        obstacles.always = tiles(in.get("always"), "obstacles");
        JsonElement byTick = in.get("byTick");
        if (byTick == null || !byTick.isJsonArray()) {
            throw new Bad("obstacles");
        }
        JsonArray ticks = byTick.getAsJsonArray();
        obstacles.byTick = new int[ticks.size()][][];
        for (int i = 0; i < ticks.size(); i++) {
            obstacles.byTick[i] = tiles(ticks.get(i), "obstacles");
        }
        return obstacles;
    }

    private static JsonObject root(String json) throws Bad {
        if (json == null || !SeamJson.isStrictJson(json)) {
            throw new Bad("json");
        }
        JsonElement element = new JsonParser().parse(json);
        if (!element.isJsonObject()) {
            throw new Bad("json");
        }
        return element.getAsJsonObject();
    }

    private static JsonArray array(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonArray()) {
            throw new Bad(field);
        }
        return element.getAsJsonArray();
    }

    /** The operation of a hull case: a string, one of the five the seam runs. */
    private static String opOf(JsonElement element) throws Bad {
        if (element == null || !element.isJsonPrimitive() || !element.getAsJsonPrimitive().isString()) {
            throw new Bad("op");
        }
        String op = element.getAsString();
        if (!op.equals("fits") && !op.equals("offending") && !op.equals("tiles") && !op.equals("sweptFits") && !op.equals("clearanceToFit")) {
            throw new Bad("op");
        }
        return op;
    }

    private static boolean nullable(JsonElement element) {
        return element == null || element.isJsonNull();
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

    private static int optInt(JsonObject in, String field, int fallback) throws Bad {
        return in.has(field) ? intOf(in.get(field), field) : fallback;
    }

    private static int[] ints(JsonElement element, String field, int length) throws Bad {
        if (element == null || !element.isJsonArray() || element.getAsJsonArray().size() != length) {
            throw new Bad(field);
        }
        JsonArray array = element.getAsJsonArray();
        int[] values = new int[length];
        for (int i = 0; i < length; i++) {
            values[i] = intOf(array.get(i), field);
        }
        return values;
    }

    private static int[][] rows(JsonElement element, String field, int width) throws Bad {
        return rows(element, field, width, width);
    }

    /** The poses a swept hull moves to: three ints each, as many as the poses it moves from. */
    private static int[][] movedTo(JsonElement element, int count) throws Bad {
        int[][] tos = rows(element, "tos", 3);
        if (tos.length != count) {
            throw new Bad("tos");
        }
        return tos;
    }

    /** Rows of {@code width} to {@code widest} ints, each padded with zeros to {@code widest}. */
    private static int[][] rows(JsonElement element, String field, int width, int widest) throws Bad {
        if (element == null || !element.isJsonArray()) {
            throw new Bad(field);
        }
        JsonArray array = element.getAsJsonArray();
        int[][] values = new int[array.size()][];
        for (int i = 0; i < values.length; i++) {
            JsonElement row = array.get(i);
            if (!row.isJsonArray() || row.getAsJsonArray().size() < width || row.getAsJsonArray().size() > widest) {
                throw new Bad(field);
            }
            JsonArray cells = row.getAsJsonArray();
            values[i] = new int[widest];
            for (int j = 0; j < cells.size(); j++) {
                values[i][j] = intOf(cells.get(j), field);
            }
        }
        return values;
    }

    /** A tile as {@code [x, y, plane]}; the plane is 0 when only {@code [x, y]} is given. */
    private static int[] tile(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonArray() || element.getAsJsonArray().size() < 2 || element.getAsJsonArray().size() > 3) {
            throw new Bad(field);
        }
        JsonArray cells = element.getAsJsonArray();
        int[] tile = new int[3];
        for (int i = 0; i < cells.size(); i++) {
            tile[i] = intOf(cells.get(i), field);
        }
        return tile;
    }

    private static int[][] tiles(JsonElement element, String field) throws Bad {
        if (element == null || !element.isJsonArray()) {
            throw new Bad(field);
        }
        JsonArray array = element.getAsJsonArray();
        int[][] tiles = new int[array.size()][];
        for (int i = 0; i < tiles.length; i++) {
            tiles[i] = tile(array.get(i), field);
        }
        return tiles;
    }

    // ───────────────────────────────── reflection ─────────────────────────────────

    /** The classes, constructors and methods of the original the seam uses. */
    private static final class Api {
        final Class<?> ruleClass;
        final Constructor<?> ruleConstructor;
        final Object raft;
        final Constructor<?> planner;
        final Constructor<?> profile;
        final Constructor<?> area;
        final Constructor<?> fetid;
        final Constructor<?> pose;
        final Constructor<?> hull;
        final Constructor<?> point;
        final Constructor<?> gust;
        final Constructor<?> boost;
        final Constructor<?> fouling;
        final Constructor<?> patch;
        final Constructor<?> rapids;
        final Constructor<?> objective;
        final Constructor<?> obstacles;
        final Method familyOf;
        final Method seaLoad;
        final Method graphLoad;
        final Method forProfile;
        final Method forTrial;
        final Method withLane;
        final Method withFetid;
        final Method plan5;
        final Method plan12;
        final Method planThrough;
        final Method planWithin;
        final Method planThroughAll;
        final Method planAhead;
        final Method clearOf;
        final Method seaLinesSearched;
        final Method routePoses;
        final Method routeEmpty;
        final Method routeGoal;
        final Method routeStats;
        final Method throttleTo;
        final Method speedAt;
        final Method polls;
        final Method expansions;
        final Method hullFits;
        final Method pushes;
        final Method peakOpen;
        final Method tiles;
        final Method cost;
        final Method heuristic;
        final Method poseX;
        final Method poseY;
        final Method poseAngle;
        final Method pointX;
        final Method pointY;
        final Method pointPlane;
        final Method fits;
        final Method sweptFits;
        final Method offendingCells;
        final Method hullTiles;
        final Method clearanceToFit;
        final Method cellX;
        final Method cellY;

        Api() throws Exception {
            Class<?> map = Class.forName(SEA + "SeaMap");
            Class<?> graph = Class.forName(SEA + "SeaGraph");
            Class<?> planner = Class.forName(SEA + "SeaPlanner");
            Class<?> objective = Class.forName(SEA + "SeaPlanner$Objective");
            Class<?> gust = Class.forName(SEA + "SeaPlanner$Gust");
            Class<?> obstacles = Class.forName(SEA + "SeaPlanner$Obstacles");
            Class<?> route = Class.forName(SEA + "SeaRoute");
            Class<?> stats = Class.forName(SEA + "SeaRoute$Stats");
            Class<?> pose = Class.forName(SEA + "BoatPose");
            Class<?> hull = Class.forName(SEA + "BoatHull");
            Class<?> cell = Class.forName(SEA + "BoatHull$Cell");
            Class<?> rule = Class.forName(SEA + "HullRule");
            Class<?> profile = Class.forName(SEA + "BoatProfile");
            Class<?> area = Class.forName(SEA + "SeaArea");
            Class<?> fetid = Class.forName(SEA + "FetidWaters");
            Class<?> rapids = Class.forName(SEA + "Rapids");
            Class<?> patch = Class.forName(SEA + "Rapids$Patch");
            Class<?> boost = Class.forName(SEA + "RapidsBoost");
            Class<?> fouling = Class.forName(SEA + "BoatKinematics$Fouling");
            Class<?> family = Class.forName(SEA + "WaterFamily");
            Class<?> point = Class.forName(POINT);
            this.ruleClass = rule;
            this.ruleConstructor = rule.getConstructor(boolean.class, boolean.class, boolean.class, int.class);
            this.raft = profile.getField("RAFT").get(null);
            this.planner = planner.getConstructor(map, graph, rule, profile);
            this.profile = profile.getConstructor(int.class, int.class, int.class, int.class);
            this.area = area.getConstructor(int.class, int.class, int.class, int.class);
            this.fetid = fetid.getConstructor(Collection.class);
            this.pose = pose.getConstructor(int.class, int.class, int.class);
            this.hull = hull.getConstructor(int.class, int.class);
            this.point = point.getConstructor(int.class, int.class, int.class);
            this.gust = gust.getConstructor(int.class, int.class, int.class);
            this.boost = boost.getConstructor(int.class, int.class);
            this.fouling = fouling.getConstructor(int.class, boolean.class);
            this.patch = patch.getConstructor(int.class, int.class, int.class, int.class, int.class);
            this.rapids = rapids.getConstructor(List.class);
            this.objective = objective.getConstructor(point, int.class, boolean.class, boolean.class);
            this.obstacles = obstacles.getConstructor(Set.class, List.class);
            this.familyOf = family.getMethod("of", int.class);
            this.seaLoad = map.getMethod("load", int.class);
            this.graphLoad = graph.getMethod("load");
            this.forProfile = planner.getMethod("forProfile", profile);
            this.forTrial = planner.getMethod("forTrial", area);
            this.withLane = planner.getMethod("withLane", Set.class);
            this.withFetid = planner.getMethod("withFetid", fetid);
            this.plan5 = planner.getMethod("plan", pose, point, hull, Set.class, Set.class);
            this.plan12 = planner.getMethod("plan", pose, int.class, int.class, int.class, int.class, rapids, boost, int.class, point, hull, Set.class, Set.class);
            this.planThrough = planner.getMethod("planThrough", pose, int.class, int.class, int.class, int.class, rapids, boost, int.class, point, int.class, hull, Set.class, Set.class);
            this.planWithin = planner.getMethod("planWithin", pose, int.class, int.class, int.class, int.class, rapids, boost, int.class, point, int.class, hull, Set.class, Set.class);
            this.planThroughAll = planner.getMethod("planThroughAll", pose, int.class, int.class, int.class, int.class, rapids, boost, int.class, List.class, hull, Set.class, Set.class);
            this.planAhead = planner.getMethod("planAhead", pose, int.class, int.class, gust, rapids, boost, int.class, fouling, List.class, boolean.class, hull, Set.class, Set.class, obstacles);
            this.clearOf = planner.getMethod("clearOf", List.class, int.class, hull, obstacles);
            this.seaLinesSearched = planner.getDeclaredMethod("seaLinesSearched");
            this.seaLinesSearched.setAccessible(true);
            this.routePoses = route.getMethod("poses");
            this.routeEmpty = route.getMethod("isEmpty");
            this.routeGoal = route.getMethod("goal");
            this.routeStats = route.getMethod("stats");
            this.throttleTo = route.getMethod("throttleTo", int.class);
            this.speedAt = route.getMethod("speedAt", int.class);
            this.polls = stats.getMethod("polls");
            this.expansions = stats.getMethod("expansions");
            this.hullFits = stats.getMethod("hullFits");
            this.pushes = stats.getMethod("pushes");
            this.peakOpen = stats.getMethod("peakOpen");
            this.tiles = stats.getMethod("tiles");
            this.cost = stats.getMethod("cost");
            this.heuristic = stats.getMethod("heuristic");
            this.poseX = pose.getMethod("fineX");
            this.poseY = pose.getMethod("fineY");
            this.poseAngle = pose.getMethod("angle");
            this.pointX = point.getMethod("getX");
            this.pointY = point.getMethod("getY");
            this.pointPlane = point.getMethod("getPlane");
            this.fits = hull.getMethod("fits", map, pose, rule);
            this.sweptFits = hull.getMethod("sweptFits", map, pose, pose, rule);
            this.offendingCells = hull.getMethod("offendingCells", map, pose, rule);
            this.hullTiles = hull.getMethod("tiles", pose);
            this.clearanceToFit = hull.getMethod("clearanceToFit");
            this.cellX = cell.getMethod("cellX");
            this.cellY = cell.getMethod("cellY");
        }
    }

    private static synchronized Api api() throws Exception {
        if (api == null) {
            api = new Api();
        }
        return api;
    }

    /** The bundled sea map and web, as {@code Sailing.sea()} and {@code Sailing.graph()} load them. */
    private static synchronized Object[] bundled(Api api) throws Throwable {
        if (bundledSea == null) {
            bundledSea = invoke(api.seaLoad, null, REVISION);
            bundledGraph = invoke(api.graphLoad, null);
        }
        return new Object[]{bundledSea, bundledGraph};
    }

    private static Object create(Constructor<?> constructor, Object... arguments) throws Throwable {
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

    /** The JSON of an exception. An ArrayIndexOutOfBoundsException has no stable message: JDK 11 says "Index N out of bounds for length L" until C2 compiles the code that throws it often, which then throws one without a message. */
    private static String errorOf(Throwable t) {
        Throwable shown = t.getClass() == ArrayIndexOutOfBoundsException.class ? new ArrayIndexOutOfBoundsException() : t;
        return SeamJson.errorObject(shown);
    }
}
