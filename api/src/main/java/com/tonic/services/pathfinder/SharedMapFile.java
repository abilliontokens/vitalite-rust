package com.tonic.services.pathfinder;

import com.tonic.Static;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.JarURLConnection;
import java.net.URISyntaxException;
import java.net.URL;
import java.net.URLConnection;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.channels.Channels;
import java.nio.channels.FileChannel;
import java.nio.channels.WritableByteChannel;
import java.nio.file.DirectoryStream;
import java.nio.file.FileSystemNotFoundException;
import java.nio.file.Files;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.nio.file.StandardOpenOption;
import java.util.jar.JarEntry;
import java.util.zip.CRC32;

/**
 * Read-only pathfinder data built once into a file under the VitaLite folder and memory-mapped, so every local client maps the same file and the operating system keeps one copy of its pages for all of them.
 */
public final class SharedMapFile
{
    private static final int MAGIC = 0x56504D46;
    private static final int HEADER = 8;
    private static final long STALE_TEMP_MILLIS = 3_600_000L;
    private static final Path DIRECTORY = Static.VITA_DIR.resolve("pathfinder");

    private SharedMapFile()
    {
    }

    /**
     * Writes a map's data.
     */
    @FunctionalInterface
    public interface Writer
    {
        /**
         * @param out where the data goes
         * @throws IOException when the data cannot be built or written
         */
        void write(Output out) throws IOException;
    }

    /**
     * Maps the file built from a walker resource, building it first when no client has yet.
     *
     * @param name the file's name
     * @param resource the walker resource it is built from
     * @param format the layout version, changed whenever the writer's layout changes
     * @param writer builds the data
     * @return the data, little-endian, starting at offset 0
     * @throws IOException when the file cannot be built or mapped
     */
    public static ByteBuffer open(String name, String resource, int format, Writer writer) throws IOException
    {
        return openIn(DIRECTORY, name, fileKey(resourceKey(resource), format), format, System.currentTimeMillis(), writer);
    }

    /**
     * Maps the file of a map a native library owns.
     */
    @FunctionalInterface
    public interface NativeOpener
    {
        /**
         * Maps the file when it is complete, else builds it from the resource when one is given.
         *
         * @param keyHex the file's key
         * @param directory the folder of the shared files
         * @param nowMillis the time the sweep of stale files judges their age by
         * @param jarPath the jar file the resource is an entry of, or null
         * @param bytes the resource, when it is not in a jar file on disk, else null
         * @return the native handle of the mapped file, or 0 when the file is not complete and neither {@code jarPath} nor {@code bytes} was given: nothing is built, written or swept then
         * @throws IOException when the resource is missing or the file cannot be built or mapped
         */
        long open(String keyHex, String directory, long nowMillis, String jarPath, byte[] bytes) throws IOException;
    }

    /**
     * Opens the file {@link #open} maps with a native opener. The walker resource is only keyed here, and the native
     * side maps the file when it is complete, so the common open is one call that neither reads the resource nor looks
     * for it. The opener is asked first with no resource; when it answers 0 the file has to be built, the resource is
     * located, as the entry of the jar file it is in when it is in one on disk, as the walker's classes are at run time,
     * else as its bytes, and the opener is asked again.
     *
     * @param resource the walker resource the file is built from
     * @param format the layout version, changed whenever the file's layout changes
     * @param opener maps the file
     * @return the opener's handle
     * @throws IOException when the resource is missing or cannot be read, or the opener fails
     */
    public static long openNative(String resource, int format, NativeOpener opener) throws IOException
    {
        String key = fileKey(resourceKey(resource), format);
        String directory = DIRECTORY.toString();
        long nowMillis = System.currentTimeMillis();
        long handle = opener.open(key, directory, nowMillis, null, null);
        if (handle != 0)
        {
            return handle;
        }
        String jarPath = jarFileOf(Walker.class.getResource(resource));
        if (jarPath != null)
        {
            return opener.open(key, directory, nowMillis, jarPath, null);
        }
        try (InputStream in = Walker.class.getResourceAsStream(resource))
        {
            if (in == null)
            {
                throw new IOException("Missing walker resource " + resource);
            }
            return opener.open(key, directory, nowMillis, null, in.readAllBytes());
        }
    }

    private static String jarFileOf(URL url)
    {
        if (url == null)
        {
            return null;
        }
        try
        {
            URLConnection connection = url.openConnection();
            if (!(connection instanceof JarURLConnection))
            {
                return null;
            }
            JarURLConnection jarConnection = (JarURLConnection) connection;
            if (jarConnection.getJarFile().isMultiRelease())
            {
                // the resource may have resolved to a versioned entry, and the native side reads the base entry
                return null;
            }
            Path jar = Paths.get(jarConnection.getJarFileURL().toURI());
            return Files.isRegularFile(jar) ? jar.toString() : null;
        }
        catch (IOException | URISyntaxException | IllegalArgumentException | FileSystemNotFoundException e)
        {
            return null;
        }
    }

    public static long resourceKeyBytes(byte[] bytes)
    {
        CRC32 crc = new CRC32();
        crc.update(bytes, 0, bytes.length);
        return crc.getValue() << 32 ^ (long) bytes.length;
    }

    public static String fileKey(long resourceKey, int format)
    {
        return Long.toHexString(resourceKey * 31L + format);
    }

    public static ByteBuffer openIn(Path directory, String name, String key, int format, long nowMillis, Writer writer) throws IOException
    {
        String prefix = name + "-";
        Path file = directory.resolve(prefix + key + ".bin");
        ByteBuffer data;
        try
        {
            data = buildAndMapIn(directory, file, prefix + key, format, writer);
        }
        catch (NoSuchFileException e)
        {
            data = buildAndMapIn(directory, file, prefix + key, format, writer);
        }
        removeStaleInDir(directory.toString(), prefix, file.getFileName().toString(), nowMillis);
        return data;
    }

    public static byte[] openInDir(String dirPath, String name, String key, int format, long nowMillis, byte[] payload) throws IOException
    {
        String prefix = name + "-";
        Path directory = java.nio.file.Paths.get(dirPath);
        String stem = prefix + key;
        Path file = directory.resolve(stem + ".bin");
        byte[] data = null;
        for (int attempt = 0; attempt < 2; attempt++)
        {
            try
            {
                if (!isCompleteFile(file.toString()))
                {
                    Files.createDirectories(directory);
                    Path temp = directory.resolve(stem + "." + ProcessHandle.current().pid() + ".tmp");
                    try (FileChannel channel = FileChannel.open(temp, StandardOpenOption.CREATE, StandardOpenOption.TRUNCATE_EXISTING, StandardOpenOption.WRITE))
                    {
                        ByteBuffer buf = ByteBuffer.allocate(HEADER + payload.length).order(ByteOrder.LITTLE_ENDIAN);
                        buf.putInt(MAGIC);
                        buf.putInt(format);
                        buf.put(payload);
                        buf.flip();
                        while (buf.hasRemaining())
                        {
                            channel.write(buf);
                        }
                        channel.force(true);
                    }
                    try
                    {
                        Files.move(temp, file, StandardCopyOption.ATOMIC_MOVE);
                    }
                    catch (IOException e)
                    {
                        Files.deleteIfExists(temp);
                        if (!isCompleteFile(file.toString()))
                        {
                            throw e;
                        }
                    }
                }
                try (FileChannel channel = FileChannel.open(file, StandardOpenOption.READ))
                {
                    ByteBuffer mapped = channel.map(FileChannel.MapMode.READ_ONLY, 0, channel.size());
                    int bodyLen = (int) channel.size() - HEADER;
                    ByteBuffer part = mapped.duplicate();
                    part.limit(HEADER + bodyLen).position(HEADER);
                    ByteBuffer sliced = part.slice().order(ByteOrder.LITTLE_ENDIAN);
                    data = new byte[sliced.remaining()];
                    sliced.get(data);
                }
                break;
            }
            catch (NoSuchFileException e)
            {
                if (attempt == 1)
                {
                    throw e;
                }
            }
        }
        removeStaleInDir(dirPath, prefix, stem + ".bin", nowMillis);
        return data;
    }

    private static ByteBuffer buildAndMapIn(Path directory, Path file, String stem, int format, Writer writer) throws IOException
    {
        if (!isCompleteFile(file.toString()))
        {
            Files.createDirectories(directory);
            Path temp = directory.resolve(stem + "." + ProcessHandle.current().pid() + ".tmp");
            try (FileChannel channel = FileChannel.open(temp, StandardOpenOption.CREATE, StandardOpenOption.TRUNCATE_EXISTING, StandardOpenOption.WRITE))
            {
                Output out = new Output(channel);
                out.writeInt(MAGIC);
                out.writeInt(format);
                writer.write(out);
                out.flush();
                channel.force(true);
            }
            try
            {
                Files.move(temp, file, StandardCopyOption.ATOMIC_MOVE);
            }
            catch (IOException e)
            {
                Files.deleteIfExists(temp);
                if (!isCompleteFile(file.toString()))
                {
                    throw e;
                }
            }
        }
        try (FileChannel channel = FileChannel.open(file, StandardOpenOption.READ))
        {
            ByteBuffer mapped = channel.map(FileChannel.MapMode.READ_ONLY, 0, channel.size());
            return slice(mapped, HEADER, (int) channel.size() - HEADER);
        }
    }

    /**
     * Builds a map's data in memory, for data that is not shared.
     *
     * @param writer builds the data
     * @return the data, little-endian, starting at offset 0
     * @throws IOException when the data cannot be built
     */
    public static ByteBuffer build(Writer writer) throws IOException
    {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        Output out = new Output(Channels.newChannel(bytes));
        writer.write(out);
        out.flush();
        return ByteBuffer.wrap(bytes.toByteArray()).order(ByteOrder.LITTLE_ENDIAN);
    }

    /**
     * @param data the data
     * @param offset where the part starts
     * @param length the part's length in bytes
     * @return that part of the data, little-endian
     */
    public static ByteBuffer slice(ByteBuffer data, int offset, int length)
    {
        ByteBuffer part = data.duplicate();
        part.limit(offset + length).position(offset);
        return part.slice().order(ByteOrder.LITTLE_ENDIAN);
    }

    private static boolean isCompleteFile(String filePath)
    {
        Path file = java.nio.file.Paths.get(filePath);
        if (!Files.isRegularFile(file))
        {
            return false;
        }
        try (FileChannel channel = FileChannel.open(file, StandardOpenOption.READ))
        {
            ByteBuffer header = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN);
            return channel.size() >= HEADER && channel.read(header, 0) == 4 && header.getInt(0) == MAGIC;
        }
        catch (IOException e)
        {
            return false;
        }
    }

    public static void removeStaleInDir(String dirPath, String prefix, String currentName, long nowMillis)
    {
        Path directory = java.nio.file.Paths.get(dirPath);
        Path current = directory.resolve(currentName);
        try (DirectoryStream<Path> files = Files.newDirectoryStream(directory, prefix + "*"))
        {
            for (Path file : files)
            {
                String name = file.getFileName().toString();
                boolean staleBin = name.endsWith(".bin") && !file.equals(current);
                boolean staleTemp = name.endsWith(".tmp") && nowMillis - Files.getLastModifiedTime(file).toMillis() > STALE_TEMP_MILLIS;
                if (staleBin || staleTemp)
                {
                    try
                    {
                        Files.deleteIfExists(file);
                    }
                    catch (IOException ignored)
                    {
                    }
                }
            }
        }
        catch (IOException ignored)
        {
        }
    }

    private static long resourceKey(String resource) throws IOException
    {
        URL url = Walker.class.getResource(resource);
        if (url != null)
        {
            URLConnection connection = url.openConnection();
            if (connection instanceof JarURLConnection)
            {
                JarEntry entry = ((JarURLConnection) connection).getJarEntry();
                if (entry != null && entry.getCrc() != -1)
                {
                    return entry.getCrc() << 32 ^ entry.getSize();
                }
            }
        }

        try (InputStream in = Walker.class.getResourceAsStream(resource))
        {
            if (in == null)
            {
                throw new IOException("Missing walker resource " + resource);
            }
            CRC32 crc = new CRC32();
            byte[] buffer = new byte[1 << 16];
            long size = 0;
            int read;
            while ((read = in.read(buffer)) != -1)
            {
                crc.update(buffer, 0, read);
                size += read;
            }
            return crc.getValue() << 32 ^ size;
        }
    }

    /**
     * Little-endian output for a map's data.
     */
    public static final class Output
    {
        private final WritableByteChannel channel;
        private final ByteBuffer buffer = ByteBuffer.allocate(1 << 20).order(ByteOrder.LITTLE_ENDIAN);

        private Output(WritableByteChannel channel)
        {
            this.channel = channel;
        }

        /**
         * @param value the int to write
         * @throws IOException when it cannot be written
         */
        public void writeInt(int value) throws IOException
        {
            if (buffer.remaining() < Integer.BYTES)
            {
                flush();
            }
            buffer.putInt(value);
        }

        /**
         * @param value the long to write
         * @throws IOException when it cannot be written
         */
        public void writeLong(long value) throws IOException
        {
            if (buffer.remaining() < Long.BYTES)
            {
                flush();
            }
            buffer.putLong(value);
        }

        private void flush() throws IOException
        {
            buffer.flip();
            while (buffer.hasRemaining())
            {
                channel.write(buffer);
            }
            buffer.clear();
        }
    }
}
