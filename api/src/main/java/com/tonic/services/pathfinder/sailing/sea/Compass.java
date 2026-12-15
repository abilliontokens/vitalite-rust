package com.tonic.services.pathfinder.sailing.sea;
import java.lang.invoke.MethodHandle;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;

/**
 * Boat angles in the client's 0..2047 units (0 south, 512 west, 1024 north, 1536 east) and the sixteen compass points
 */
public final class Compass
{
    public static final int POINTS = 16;
    public static final int TURN = 2048;
    public static final int STEP = TURN / POINTS;
    public static final int ANGLE_MASK = TURN - 1;
    public static final int FINE_SHIFT = 7;
    private static final double UNITS = TURN / (2 * Math.PI);
    private static final String[] NAMES = {"S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW", "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE"};

    private Compass()
    {
    }

    // Phase 7: of/bearingOf/shortestArc run their Rust originals compiled
    // to JVM bytecode (bytecode_spike.compass) when that class is present
    // and vitalite.unit.compass is not "java"; otherwise the Java bodies
    // run unchanged. bearing (atan2) and name (String table) stay Java.
    // Presence is checked once; the holder class is only initialised on
    // first use, so a jar without the generated classes never loads it.
    private static boolean useBytecode()
    {
        return Bytecode.PRESENT && !"java".equals(System.getProperty("vitalite.unit.compass"));
    }

    private static int call1(MethodHandle mh, int a)
    {
        try
        {
            return (int) mh.invokeExact(a);
        }
        catch (Throwable t)
        {
            throw new AssertionError("bytecode_spike.compass call failed", t);
        }
    }

    private static int call2(MethodHandle mh, int a, int b)
    {
        try
        {
            return (int) mh.invokeExact(a, b);
        }
        catch (Throwable t)
        {
            throw new AssertionError("bytecode_spike.compass call failed", t);
        }
    }

    private static final class Bytecode
    {
        static final boolean PRESENT;
        static final MethodHandle OF;
        static final MethodHandle BEARING_OF;
        static final MethodHandle SHORTEST_ARC;

        static
        {
            boolean present = false;
            MethodHandle of = null;
            MethodHandle bearingOf = null;
            MethodHandle shortestArc = null;
            try
            {
                Class<?> cls = Class.forName("bytecode_spike.compass");
                MethodHandles.Lookup lookup = MethodHandles.lookup();
                MethodType i1 = MethodType.methodType(int.class, int.class);
                MethodType i2 = MethodType.methodType(int.class, int.class, int.class);
                of = lookup.findStatic(cls, "of", i1);
                bearingOf = lookup.findStatic(cls, "bearingOf", i1);
                shortestArc = lookup.findStatic(cls, "shortestArc", i2);
                present = true;
            }
            catch (Throwable t)
            {
                of = null;
                bearingOf = null;
                shortestArc = null;
            }
            PRESENT = present;
            OF = of;
            BEARING_OF = bearingOf;
            SHORTEST_ARC = shortestArc;
        }
    }

    /**
     * Gets the bearing from one point to another, x east and y north
     * @param fromX Start x
     * @param fromY Start y
     * @param toX End x
     * @param toY End y
     * @return the bearing in angle units
     */
    public static int bearing(double fromX, double fromY, double toX, double toY)
    {
        return ((int) Math.round(Math.atan2(-(toX - fromX), -(toY - fromY)) * UNITS)) & ANGLE_MASK;
    }

    /**
     * Gets the compass point nearest a bearing
     * @param bearing Bearing in angle units
     * @return the compass point (0-15)
     */
    public static int of(int bearing)
    {
        if (useBytecode())
        {
            return call1(Bytecode.OF, bearing);
        }
        return ((bearing + STEP / 2) & ANGLE_MASK) / STEP;
    }

    /**
     * Gets the bearing at the centre of a compass point
     * @param heading Compass point (0-15)
     * @return the bearing in angle units
     */
    public static int bearingOf(int heading)
    {
        if (useBytecode())
        {
            return call1(Bytecode.BEARING_OF, heading);
        }
        return (heading * STEP) & ANGLE_MASK;
    }

    /**
     * Gets the signed shortest turn from one angle to another
     * @param from Angle turned from
     * @param to Angle turned to
     * @return the turn, in -1023..1024
     */
    public static int shortestArc(int from, int to)
    {
        if (useBytecode())
        {
            return call2(Bytecode.SHORTEST_ARC, from, to);
        }
        int arc = (to - from) & ANGLE_MASK;
        if (arc > TURN / 2)
        {
            arc = -(TURN - arc);
        }
        return arc;
    }

    /**
     * Gets the name of a compass point, S at 0 round through W, N and E
     * @param heading Compass point (0-15)
     * @return the point's name
     */
    public static String name(int heading)
    {
        if (heading < 0 || heading >= POINTS)
        {
            throw new IndexOutOfBoundsException("heading=" + heading);
        }
        return NAMES[heading];
    }
}
