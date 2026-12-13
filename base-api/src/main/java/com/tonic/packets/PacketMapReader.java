package com.tonic.packets;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.reflect.TypeToken;
import com.tonic.Static;
import com.tonic.api.TClient;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativePackets;
import com.tonic.packets.types.MapEntry;
import com.tonic.packets.types.PacketDefinition;
import com.tonic.util.StaticIntFinder;
import io.netty.buffer.ByteBuf;
import net.runelite.api.gameval.*;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Collectors;

public class PacketMapReader
{
    private static List<MapEntry> defs;
    private static final Gson gson = new GsonBuilder().create();
    private static Map<Integer, MapEntry> idToEntryMap;
    /** The index of each of {@link #defs}, by identity: the number the native side knows a definition by. */
    private static IdentityHashMap<MapEntry, Integer> entryToIndex;
    /** Whether the native side holds {@link #defs}. {@link #fillMaps} reads them again, and so clears it. */
    private static volatile boolean nativeLoaded = false;

    // what a caller's map holds under the name of a write's argument, as NativePackets.createBuffer takes it
    private static final byte KIND_ABSENT = 0;
    private static final byte KIND_INT = 1;
    private static final byte KIND_LONG = 2;
    private static final byte KIND_STRING = 3;
    private static final byte KIND_OTHER = 4;

    public static List<MapEntry> get()
    {
        if(defs == null)
        {
            fillMaps();
        }
        return defs;
    }

    public static MapEntry get(String packet)
    {
        if(defs == null)
        {
            fillMaps();
        }
        int clientVersion = clientVersion();
        return defs.stream()
                .filter(e -> e.getName().equals(packet) && e.appliesTo(clientVersion))
                .findFirst().orElse(null);
    }

    public static int getId(String packet)
    {
        var entry = get(packet);
        if(entry == null)
            return -1;
        return entry.getPacket().getId();
    }

    private static int clientVersion()
    {
        TClient client = Static.getClient();
        return client == null ? -1 : client.getServerRevision();
    }

    public static MapEntry get(int id)
    {
        if(defs == null)
        {
            fillMaps();
        }
        return defs.stream()
                .filter(e -> e.getPacket().getId() == id)
                .findFirst().orElse(null);
    }

    public static String prettify(PacketBuffer buffer)
    {
        if(defs == null)
        {
            fillMaps();
        }

        if(!idToEntryMap.containsKey(buffer.getPacketId()))
        {
            return "[UNKNOWN(" + buffer.getPacketId() + ")] " + buffer;
        }

        MapEntry entry = idToEntryMap.get(buffer.getPacketId());
        if(entry.getName().equals("OP_MOUSE_MOVEMENT"))
            return "[UNKNOWN(" + buffer.getPacketId() + ")] " + buffer;

        long[] values = NativeBridge.use("packet-map") ? readNative(buffer) : null;

        StringBuilder out = new StringBuilder("[" + entry.getName() + "(" + entry.getPacket().getId() + ")] ");
        long num;
        String name;
        for(int i = 0; i < entry.getReads().size(); i++)
        {
            if(isParsableAsNumber(entry.getArgs().get(i)))
            {
                read(buffer, values, entry, i);
            }
            else
            {
                num = read(buffer, values, entry, i);
                if(num == 65535)
                {
                    num = -1;
                }
                if(Static.getVitaConfig().shouldLogNames())
                {
                    if(entry.getArgs().get(i).toLowerCase().contains("widgetid"))
                    {
                        name = StaticIntFinder.find(InterfaceID.class, (int) num);
                        out.append(entry.getArgs().get(i)).append("=").append(name).append(", ");
                        continue;
                    }
                    if(entry.getArgs().get(i).toLowerCase().contains("itemid"))
                    {
                        name = StaticIntFinder.find(ItemID.class, (int) num);
                        out.append(entry.getArgs().get(i)).append("=").append(name).append(", ");
                        continue;
                    }
                    if(entry.getName().startsWith("OP_GAME_OBJECT_ACTION_") && entry.getArgs().get(i).equals("identifier"))
                    {
                        name = StaticIntFinder.find(ObjectID.class, (int) num);
                        out.append(entry.getArgs().get(i)).append("=").append(name).append(", ");
                        continue;
                    }
                }
                out.append(entry.getArgs().get(i)).append("=").append(num).append(", ");
            }
        }
        buffer.setOffset(0);
        return out.toString();
    }

    /**
     * Analyzes a packet buffer and returns a packet definition.
     *
     * @param buffer The packet buffer to analyze.
     * @return The packet definition.
     */
    public static PacketDefinition analyze(PacketBuffer buffer)
    {
        if(NativeBridge.use("packet-map"))
        {
            return analyzeNative(buffer);
        }

        MapEntry entry = get().stream()
                .filter(e -> e.getPacket().getId() == buffer.getPacketId())
                .findFirst().orElse(null);

        if(entry == null)
        {
            return null;
        }

        PacketDefinition definition = new PacketDefinition(entry.getName(), buffer);

        for(int i = 0; i < entry.getReads().size(); i++)
        {
            if(isParsableAsNumber(entry.getArgs().get(i)))
            {
                doRead(buffer, entry.getReads().get(i)); //shit to ignore
                continue;
            }
            definition.getMap().put(entry.getArgs().get(i), doRead(buffer, entry.getReads().get(i)));
        }
        buffer.setOffset(0);
        return definition;
    }

    /**
     * The value of read {@code i} of {@code entry}: from {@code values}, which {@link #readNative} read in one
     * crossing, or, when there are none, by the read itself.
     */
    private static long read(PacketBuffer buffer, long[] values, MapEntry entry, int i)
    {
        return values != null ? values[i] : doRead(buffer, entry.getReads().get(i));
    }

    /**
     * Every read of the definition of the packet id of {@code buffer}, through Rust. The cursor stays where it is when
     * they all pass; for a read that goes past the buffer see {@link #checkRead}.
     */
    private static long[] readNative(PacketBuffer buffer)
    {
        Object[] result = analyzeBuffer(buffer);
        checkRead(buffer, (int[]) result[1]);
        return (long[]) result[0];
    }

    /**
     * {@link #analyze} through Rust: one crossing reads the whole packet, and what is left is the map of the values the
     * definition names.
     */
    private static PacketDefinition analyzeNative(PacketBuffer buffer)
    {
        if(defs == null)
        {
            fillMaps();
        }

        Object[] result = analyzeBuffer(buffer);
        if(result == null)
        {
            return null;
        }

        int[] meta = (int[]) result[1];
        checkRead(buffer, meta);
        long[] values = (long[]) result[0];
        MapEntry entry = defs.get(meta[0]);
        PacketDefinition definition = new PacketDefinition(entry.getName(), buffer);
        for(int i = 0; i < entry.getReads().size(); i++)
        {
            if(isParsableAsNumber(entry.getArgs().get(i)))
            {
                continue;
            }
            definition.getMap().put(entry.getArgs().get(i), values[i]);
        }
        buffer.setOffset(0);
        return definition;
    }

    /**
     * What a read that went past the buffer leaves, as the original's reads leave it: the cursor partway, where the
     * read that threw was, and the array's {@code ArrayIndexOutOfBoundsException}. The message the JVM gives that
     * exception, and C2 stops giving, is not reproduced.
     */
    private static void checkRead(PacketBuffer buffer, int[] meta)
    {
        if(meta[1] != 0)
        {
            buffer.setOffset(meta[2]);
            throw new ArrayIndexOutOfBoundsException();
        }
    }

    /**
     * Reads {@code buffer} from its cursor through Rust, with the definitions loaded first. The buffer's own array
     * goes over as it is, with where the buffer starts in it and its capacity, so nothing is copied in Java; a buffer
     * without an array is copied once. Reads stop at the capacity, as {@code getByte} stops at the array's end.
     *
     * @return {@code null} for a packet id no definition has; else the values and the meta ints of
     * {@link NativePackets#analyzeRaw}
     */
    private static Object[] analyzeBuffer(PacketBuffer buffer)
    {
        ensureNativeLoaded();
        ByteBuf buf = buffer.getPayload();
        int capacity = buf.capacity();
        int packetId = buffer.getPacketId();
        int startOffset = buffer.getOffset();
        if(buf.hasArray())
        {
            return NativePackets.analyzeRaw(packetId, buf.array(), buf.arrayOffset(), capacity, startOffset);
        }

        byte[] copy = new byte[capacity];
        buf.getBytes(0, copy);
        return NativePackets.analyzeRaw(packetId, copy, 0, capacity, startOffset);
    }

    private static long doRead(PacketBuffer buffer, String method)
    {
        switch (method) {
            case "readByte":
                return buffer.readByte();
            case "readByteAdd":
                return buffer.readByteAdd();
            case "readByteNeg":
                return buffer.readByteNeg();
            case "readByteSub":
                return buffer.readByteSub();
            case "readLengthByte":
                return buffer.readLengthByte();
            case "readBoolean":
                return buffer.readBoolean() ? 1 : 0;
            case "readBooleanAdd":
                return buffer.readBooleanAdd() ? 1 : 0;
            case "readBooleanNeg":
                return buffer.readBooleanNeg() ? 1 : 0;
            case "readBooleanSub":
                return buffer.readBooleanSub() ? 1 : 0;
            case "readShort":
                return buffer.readUnsignedShort();
            case "readShortAdd":
                return buffer.readUnsignedShortAdd();
            case "readShortLE":
                return buffer.readUnsignedShortLE();
            case "readShortAddLE":
                return buffer.readUnsignedShortAddLE();
            case "readLengthShort":
                return buffer.readLengthShort();
            case "readMedium":
                return buffer.readMedium();
            case "readMediumHlm":
                return buffer.readMediumHlm();
            case "readMediumMhl":
                return buffer.readMediumMhl();
            case "readInt":
                return buffer.readInt();
            case "readIntME":
                return buffer.readIntME();
            case "readIntLE":
                return buffer.readIntLE();
            case "readIntIME":
                return buffer.readIntIME();
            case "readVarInt":
                return buffer.readVarInt();
            case "readLengthInt":
                return buffer.readLengthInt();
            case "readLong":
                return buffer.readLong();
            case "readFloat":
                return (int) buffer.readFloat();
            default:
                return -1;
        }
    }

    public static PacketBuffer createBuffer(MapEntry entry, Map<String,Object> args)
    {
        if(NativeBridge.use("packet-map"))
        {
            PacketBuffer made = createBufferNative(entry, args);
            if(made != null)
            {
                return made;
            }
        }

        PacketBuffer buffer = new PacketBuffer(entry.getPacket().getId(), entry.getPacket().getLength());
        for(int i = 0; i < entry.getWrites().size(); i++)
        {
            if (args.get(entry.getArgs().get(i)) != null)
            {
                Object object = args.get(entry.getArgs().get(i));
                if(object instanceof Integer)
                {
                    int number = (int) object;
                    doWrite(buffer, entry.getWrites().get(i), number);
                }
                else if(object instanceof Long)
                {
                    doWriteLong(buffer, entry.getWrites().get(i), (long) object);
                }
                else if(object instanceof String)
                {
                    String string = (String) object;
                    doWriteStr(buffer, entry.getWrites().get(i), string);
                }

            }
            else if(isParsableAsNumber(entry.getArgs().get(i)))
            {
                doWrite(buffer, entry.getWrites().get(i), Integer.parseInt(entry.getArgs().get(i)));
            }
            else if(entry.getArgs().get(i).equals("true") || entry.getArgs().get(i).equals("false"))
            {
                doWrite(buffer, entry.getWrites().get(i), (entry.getArgs().get(i).equals("true") ? 1 : 0));
            }
        }
        return buffer;
    }

    /**
     * {@link #createBuffer} through Rust: what the map holds for each write crosses in parallel arrays, in one call, and
     * the packet's bytes come back in one array. The map is read here, in the original's order, so a short
     * {@code args} list or a missing map fails with the original's exception before anything crosses.
     *
     * @return the buffer, which is the one the original builds in every respect that can be seen: its array, capacity
     * and writer index, its cursor and its {@code trueLength}; or {@code null} when the original has to build it, for
     * an entry that is not one of the definitions (one the caller made) and for a string that is not well-formed UTF-16,
     * which does not survive the crossing as the text it is
     */
    private static PacketBuffer createBufferNative(MapEntry entry, Map<String,Object> args)
    {
        int index = indexOf(entry);
        if(index < 0)
        {
            return null;
        }

        int count = entry.getWrites().size();
        byte[] kinds = new byte[count];
        int[] ints = new int[count];
        long[] longs = new long[count];
        String[] strings = null;
        for(int i = 0; i < count; i++)
        {
            Object object = args.get(entry.getArgs().get(i));
            if(object == null)
            {
                kinds[i] = KIND_ABSENT;
            }
            else if(object instanceof Integer)
            {
                kinds[i] = KIND_INT;
                ints[i] = (int) object;
            }
            else if(object instanceof Long)
            {
                kinds[i] = KIND_LONG;
                longs[i] = (long) object;
            }
            else if(object instanceof String)
            {
                if(!isWellFormed((String) object))
                {
                    return null;
                }
                kinds[i] = KIND_STRING;
                if(strings == null)
                {
                    strings = new String[count];
                }
                strings[i] = (String) object;
            }
            else
            {
                kinds[i] = KIND_OTHER;
            }
        }

        ensureNativeLoaded();
        Object[] result = NativePackets.createBuffer(index, kinds, ints, longs, strings);
        byte[] bytes = (byte[]) result[0];
        int[] meta = (int[]) result[1];
        PacketBuffer buffer = new PacketBuffer(meta[0], bytes.length);
        buffer.getPayload().setBytes(0, bytes);
        buffer.setTrueLength(meta[1]);
        buffer.setOffset(meta[2]);
        return buffer;
    }

    /** The index of {@code entry} among the definitions, or -1 when it is not one of them. */
    private static int indexOf(MapEntry entry)
    {
        IdentityHashMap<MapEntry, Integer> indexes = entryToIndex;
        Integer index = indexes != null ? indexes.get(entry) : null;
        if(index != null)
        {
            return index;
        }
        return defs != null ? defs.indexOf(entry) : -1;
    }

    /** Whether every surrogate of {@code text} is one half of a pair. */
    private static boolean isWellFormed(String text)
    {
        for(int i = 0; i < text.length(); i++)
        {
            char c = text.charAt(i);
            if(Character.isHighSurrogate(c))
            {
                if(i + 1 == text.length() || !Character.isLowSurrogate(text.charAt(i + 1)))
                {
                    return false;
                }
                i++;
            }
            else if(Character.isLowSurrogate(c))
            {
                return false;
            }
        }
        return true;
    }

    private static void doWriteLong(PacketBuffer buffer, String method, long value)
    {
        if ("writeLong".equals(method))
        {
            buffer.writeLong(value);
            return;
        }
        doWrite(buffer, method, (int) value);
    }

    private static void doWriteStr(PacketBuffer buffer, String method, String value) {
        switch (method) {
            case "writeStringCp1252NullTerminated":
                buffer.writeStringCp1252NullTerminated(value);
                break;
            case "writeStringCp1252NullCircumfixed":
                buffer.writeStringCp1252NullCircumfixed(value);
                break;
            case "writeCESU8":
                buffer.writeCESU8(value);
                break;
        }
    }

    private static void doWrite(PacketBuffer buffer, String method, int value) {
        switch (method) {
            case "writeByte":
                buffer.writeByte(value);
                break;
            case "writeByteAdd":
                buffer.writeByteAdd(value);
                break;
            case "writeByteNeg":
                buffer.writeByteNeg(value);
                break;
            case "writeByteSub":
                buffer.writeByteSub(value);
                break;
            case "writeLengthByte":
                buffer.writeLengthByte(value);
                break;
            case "writeShort":
                buffer.writeShort(value);
                break;
            case "writeShortAdd":
                buffer.writeShortAdd(value);
                break;
            case "writeShortLE":
                buffer.writeShortLE(value);
                break;
            case "writeShortAddLE":
                buffer.writeShortAddLE(value);
                break;
            case "writeLengthShort":
                buffer.writeLengthShort(value);
                break;
            case "writeMedium":
                buffer.writeMedium(value);
                break;
            case "writeMediumHlm":
                buffer.writeMediumHlm(value);
                break;
            case "writeMediumMhl":
                buffer.writeMediumMhl(value);
                break;
            case "writeInt":
                buffer.writeInt(value);
                break;
            case "writeIntME":
                buffer.writeIntME(value);
                break;
            case "writeIntLE":
                buffer.writeIntLE(value);
                break;
            case "writeIntIME":
                buffer.writeIntIME(value);
                break;
            case "writeVarInt":
                buffer.writeVarInt(value);
                break;
            case "writeLengthInt":
                buffer.writeLengthInt(value);
                break;
            case "writeLong":
                buffer.writeLong(value);
                break;
            case "writeFloat":
                buffer.writeFloat(value);
                break;
            default:
                break;
        }
    }

    private static boolean isParsableAsNumber(String str) {
        if (str == null || str.isEmpty()) return false;

        int start = 0;
        if (str.charAt(0) == '-') {
            if (str.length() == 1) return false;
            start = 1;
        }

        for (int i = start; i < str.length(); i++) {
            char c = str.charAt(i);
            if (c < '0' || c > '9') return false;
        }
        return true;
    }

    public static void fillMaps()
    {
        try
        {
            try (InputStream inputStream = PacketMapReader.class.getResourceAsStream("packets.json")) {
                assert inputStream != null;
                BufferedReader bufferedReader = new BufferedReader(new InputStreamReader(inputStream, StandardCharsets.UTF_8));
                String fileContent = bufferedReader.lines().collect(Collectors.joining(System.lineSeparator()));
                defs = gson.fromJson(fileContent, new TypeToken<ArrayList<MapEntry>>(){}.getType());
            }

            idToEntryMap = defs.stream()
                    .collect(Collectors.toMap(
                            e -> e.getPacket().getId(),
                            e -> e,
                            (e1, e2) -> e1
                    ));
            IdentityHashMap<MapEntry, Integer> indexes = new IdentityHashMap<>();
            for(int i = 0; i < defs.size(); i++)
            {
                indexes.put(defs.get(i), i);
            }
            entryToIndex = indexes;
            nativeLoaded = false;
            System.out.println("Loaded " + defs.size() + " packet definitions.");
        }
        catch (IOException e)
        {
            System.err.println("PacketMapReader::fillMaps // " + e.getMessage());
            System.exit(0);
            defs = new ArrayList<>();
        }
    }

    private static void ensureNativeLoaded()
    {
        if(!nativeLoaded)
        {
            loadNative();
        }
    }

    /** Hands the definitions to the native side once, flattened in the order of {@link #defs}. */
    private static synchronized void loadNative()
    {
        if(nativeLoaded)
        {
            return;
        }

        int count = defs.size();
        String[] names = new String[count];
        int[] ids = new int[count];
        int[] lengths = new int[count];
        int[] mins = new int[count];
        int[] maxs = new int[count];
        List<String> args = new ArrayList<>();
        List<String> reads = new ArrayList<>();
        List<String> writes = new ArrayList<>();
        int[] argOffsets = new int[count + 1];
        int[] readOffsets = new int[count + 1];
        int[] writeOffsets = new int[count + 1];
        for(int i = 0; i < count; i++)
        {
            MapEntry e = defs.get(i);
            names[i] = e.getName();
            ids[i] = e.getPacket().getId();
            lengths[i] = e.getPacket().getLength();
            mins[i] = e.getMinClientVersion() != null ? e.getMinClientVersion() : Integer.MIN_VALUE;
            maxs[i] = e.getMaxClientVersion() != null ? e.getMaxClientVersion() : Integer.MAX_VALUE;
            args.addAll(e.getArgs());
            reads.addAll(e.getReads());
            writes.addAll(e.getWrites());
            argOffsets[i + 1] = args.size();
            readOffsets[i + 1] = reads.size();
            writeOffsets[i + 1] = writes.size();
        }

        NativePackets.load(names, ids, lengths, mins, maxs,
                args.toArray(new String[0]), argOffsets,
                reads.toArray(new String[0]), readOffsets,
                writes.toArray(new String[0]), writeOffsets);
        nativeLoaded = true;
    }
}