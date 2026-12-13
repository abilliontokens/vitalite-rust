import com.tonic.services.pathfinder.SharedMapFile;
import com.tonic.services.pathfinder.collision.GlobalCollisionMap;
import com.tonic.services.pathfinder.collision.SparseBitSet;
import com.tonic.services.pathfinder.collision.VcolCodec;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.PrintStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;

/**
 * Dumps what the real collision map answers, for {@code rust/tools/inputs/pathfinder.py}.
 *
 * <p>The map is built in memory from the classpath resource {@code collision.dat} (the same steps as the shared
 * file's writer, nothing is read from or written to {@code ~/.runelite}) and asked what the pathfinder asks it:
 * {@code all} and {@code walkable} of a tile.
 *
 * <p>Run on the recording classpath with JDK 11:
 * {@code java -cp "$CLASSPATH" rust/tools/inputs/PathfinderDump.java < boxes.txt > dump.txt}.
 *
 * <p>Input, one box a line: {@code plane x0 y0 x1 y1} (inclusive). Output, per box: the line
 * {@code B plane x0 y0 x1 y1}, then one line a column {@code x} from {@code x0} to {@code x1} holding, for
 * {@code y} from {@code y0} to {@code y1}, the numbers {@code all | (walkable ? 256 : 0)} separated by spaces
 * ({@code all} as an unsigned byte).
 */
public final class PathfinderDump {
    private static final String RESOURCE = "/com/tonic/services/pathfinder/collision.dat";

    private PathfinderDump() {
    }

    public static void main(String[] args) throws Exception {
        GlobalCollisionMap map = build();
        PrintStream out = new PrintStream(System.out, false, "US-ASCII");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.US_ASCII));
        String line;
        while ((line = in.readLine()) != null) {
            line = line.trim();
            if (line.isEmpty()) {
                continue;
            }
            String[] part = line.split("\\s+");
            int plane = Integer.parseInt(part[0]);
            int x0 = Integer.parseInt(part[1]);
            int y0 = Integer.parseInt(part[2]);
            int x1 = Integer.parseInt(part[3]);
            int y1 = Integer.parseInt(part[4]);
            out.println("B " + plane + " " + x0 + " " + y0 + " " + x1 + " " + y1);
            for (int x = x0; x <= x1; x++) {
                StringBuilder row = new StringBuilder();
                for (int y = y0; y <= y1; y++) {
                    int all = map.all((short) x, (short) y, (byte) plane) & 0xFF;
                    int walkable = map.walkable((short) x, (short) y, (byte) plane) ? 256 : 0;
                    if (y > y0) {
                        row.append(' ');
                    }
                    row.append(all | walkable);
                }
                out.println(row);
            }
        }
        out.flush();
    }

    private static GlobalCollisionMap build() throws Exception {
        SparseBitSet bits;
        try (InputStream resource = PathfinderDump.class.getResourceAsStream(RESOURCE)) {
            if (resource == null) {
                throw new IOException("Missing walker resource " + RESOURCE);
            }
            bits = VcolCodec.readStream(resource);
        }
        Method write = GlobalCollisionMap.class.getDeclaredMethod("write", SparseBitSet.class, SharedMapFile.Output.class);
        write.setAccessible(true);
        ByteBuffer payload = SharedMapFile.build(out -> {
            try {
                write.invoke(null, bits, out);
            } catch (InvocationTargetException e) {
                Throwable cause = e.getCause();
                if (cause instanceof IOException) {
                    throw (IOException) cause;
                }
                throw new IOException(cause);
            } catch (IllegalAccessException e) {
                throw new IOException(e);
            }
        });
        Constructor<GlobalCollisionMap> constructor = GlobalCollisionMap.class.getDeclaredConstructor(ByteBuffer.class);
        constructor.setAccessible(true);
        return constructor.newInstance(payload);
    }
}
