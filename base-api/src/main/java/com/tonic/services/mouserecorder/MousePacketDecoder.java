package com.tonic.services.mouserecorder;

import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeMouse;
import com.tonic.packets.PacketBuffer;
import io.netty.buffer.ByteBuf;
import lombok.Getter;
import java.util.ArrayList;
import java.util.List;

/**
 * Decodes OSRS mouse movement packets back into their original data.
 * Used for analyzing natural mouse movement patterns from logged client packets.
 */
public class MousePacketDecoder
{
    /** What the codes 0 to 3 of the Rust decoder's {@code kinds} stand for. */
    private static final String[] SAMPLE_KINDS = {"SMALL", "MEDIUM", "LARGE", "XLARGE"};

    /**
     * Tests if a packet buffer contains mouse movement data.
     * Does NOT modify the buffer's read position.
     *
     * Lightweight validation: simulates decode loop structure without actual decoding.
     * Verifies sample byte counts add up to exact dataLength and buffer has capacity.
     *
     * @param buffer The packet buffer to test
     * @return true if the buffer appears to contain valid mouse movement data, false otherwise
     */
    public static boolean test(PacketBuffer buffer)
    {
        if (buffer == null)
        {
            return false;
        }

        if (NativeBridge.use("mouse-packet"))
        {
            return testNative(buffer);
        }

        int originalOffset = buffer.getOffset();

        try
        {
            int bufferSize = buffer.getPayload().writerIndex();
            int remaining = bufferSize - originalOffset;

            if (remaining < 5)
            {
                return false;
            }

            int totalLength = buffer.readByte() & 0xFF;
            int avgMillisDelta = buffer.readByte() & 0xFF;
            int remainderMillisDelta = buffer.readByte() & 0xFF;

            if (totalLength < 2 || totalLength > 248)
            {
                return false;
            }

            // Validate time values to filter out REFLECTION_CHECK_REPLY packets
            // Mouse movements take time - avgMillisDelta CANNOT be 0 for real movement
            // All REFLECTION_CHECK_REPLY packets have avgDelta=0, remainder=0
            // Real mouse: avgMillisDelta is 1-100ms (typically 4-13ms from logs)
            // Real mouse: remainderMillisDelta is 0-19ms (one game tick)
            if (avgMillisDelta < 1 || avgMillisDelta > 100 || remainderMillisDelta > 20)
            {
                return false;
            }

            int dataLength = totalLength - 2;

            remaining = bufferSize - buffer.getOffset();
            if (remaining < dataLength)
            {
                return false;
            }

            if (dataLength >= 2)
            {
                int firstSampleByte = buffer.getPayload().getByte(buffer.getOffset()) & 0xFF;

                // Determine expected sample size based on compression scheme
                // Small: 0-127 (2 bytes), Medium: 128-191 (3 bytes)
                // Large: 192-223 (5 bytes), XLarge: 224-255 (6 bytes)
                int expectedFirstSampleSize;
                if (firstSampleByte < 128)
                {
                    expectedFirstSampleSize = 2;
                }
                else if (firstSampleByte < 192)
                {
                    expectedFirstSampleSize = 3;
                }
                else if (firstSampleByte < 224)
                {
                    expectedFirstSampleSize = 5;
                }
                else
                {
                    expectedFirstSampleSize = 6;
                }

                if (dataLength < expectedFirstSampleSize)
                {
                    return false;
                }
            }

            // Simulate decode loop: verify sample structure adds up to exact dataLength
            int bytesRead = 0;
            int currentPos = buffer.getOffset();
            int sampleCount = 0;

            while (bytesRead < dataLength)
            {
                if (currentPos >= bufferSize)
                {
                    return false;
                }

                int firstByte = buffer.getPayload().getByte(currentPos) & 0xFF;

                int sampleSize;
                if (firstByte < 128)
                {
                    sampleSize = 2;
                }
                else if (firstByte < 192)
                {
                    sampleSize = 3;
                }
                else if (firstByte < 224)
                {
                    sampleSize = 5;
                }
                else
                {
                    sampleSize = 6;
                }

                if (bytesRead + sampleSize > dataLength)
                {
                    return false;
                }

                for (int i = 0; i < sampleSize; i++)
                {
                    if (currentPos + i >= bufferSize)
                    {
                        return false;
                    }
                }

                bytesRead += sampleSize;
                currentPos += sampleSize;
                sampleCount++;
            }

            if (bytesRead != dataLength)
            {
                return false;
            }

            return sampleCount >= 1 && sampleCount <= 63;
        }
        catch (Exception e)
        {
            return false;
        }
        finally
        {
            buffer.setOffset(originalOffset);
        }
    }

    /**
     * {@link #test} through the Rust decoder. The buffer's own array goes over as it is, with where the buffer starts
     * in it and how much of it is written, so nothing is copied in Java; a buffer without an array is copied once. The
     * cursor is never moved, as the original's {@code finally} puts it back. A buffer that cannot be read (released,
     * say) is no packet, as it is for the original, which answers false to every exception.
     */
    private static boolean testNative(PacketBuffer buffer)
    {
        try
        {
            ByteBuf buf = buffer.getPayload();
            if (buf == null)
            {
                return false;
            }

            int writerIdx = buf.writerIndex();
            int startOffset = buffer.getOffset();
            if (buf.hasArray())
            {
                return NativeMouse.decoderTest(buf.array(), buf.arrayOffset(), writerIdx, startOffset);
            }

            byte[] copy = new byte[writerIdx];
            buf.getBytes(0, copy);
            return NativeMouse.decoderTest(copy, 0, writerIdx, startOffset);
        }
        catch (Exception e)
        {
            return false;
        }
    }

    /**
     * Decodes a mouse movement packet buffer into structured data.
     *
     * @param buffer The packet buffer to decode
     * @return DecodedMousePacket containing all decoded samples and metadata
     */
    public static DecodedMousePacket decode(PacketBuffer buffer)
    {
        if (NativeBridge.use("mouse-packet"))
        {
            return decodeNative(buffer);
        }

        int totalLength = buffer.readByte() & 0xFF;
        int avgMillisDelta = buffer.readByte() & 0xFF;
        int remainderMillisDelta = buffer.readByte() & 0xFF;

        List<DecodedSample> samples = new ArrayList<>();
        DecodedMousePacket.CompressionStats stats = new DecodedMousePacket.CompressionStats();

        int currentX = 0;
        int currentY = 0;
        long currentTime = 0;

        int dataLength = totalLength - 2;
        int bytesRead = 0;

        while (bytesRead < dataLength)
        {
            int startOffset = buffer.getOffset();

            int firstByte = buffer.readByte() & 0xFF;
            buffer.setOffset(startOffset);

            DecodedSample sample;

            if (firstByte < 128)
            {
                // Small delta (2 bytes)
                sample = decodeSmallDelta(buffer, currentX, currentY, currentTime);
                stats.smallDelta++;
                bytesRead += 2;
            }
            else if (firstByte < 192)
            {
                // Medium delta (3 bytes)
                sample = decodeMediumDelta(buffer, currentX, currentY, currentTime);
                stats.mediumDelta++;
                bytesRead += 3;
            }
            else if (firstByte < 224)
            {
                // Large delta (5 bytes)
                sample = decodeLargeDelta(buffer, currentTime);
                stats.largeDelta++;
                bytesRead += 5;
            }
            else
            {
                // XLarge delta (6 bytes)
                sample = decodeXLargeDelta(buffer, currentTime);
                stats.xlargeDelta++;
                bytesRead += 6;
            }

            samples.add(sample);
            currentX = sample.x;
            currentY = sample.y;
            currentTime = sample.timestampMillis;
        }

        return new DecodedMousePacket(samples, stats, avgMillisDelta, remainderMillisDelta);
    }

    /**
     * {@link #decode} through the Rust decoder: one crossing for the whole packet. Reads stop at the buffer's capacity,
     * as {@code getByte} does, and the cursor ends where the reader stopped. A read past the capacity throws the
     * array's {@code ArrayIndexOutOfBoundsException} and leaves the cursor where it was, where the original leaves it
     * partway; the only caller decodes a fresh buffer and drops it on an exception. A buffer that is not a plain heap
     * buffer (a slice, a composite, a direct one) makes the original throw Netty's own {@code IndexOutOfBoundsException}
     * instead, of which the array's exception is a subclass.
     */
    private static DecodedMousePacket decodeNative(PacketBuffer buffer)
    {
        ByteBuf buf = buffer.getPayload();
        int capacity = buf.capacity();
        int startOffset = buffer.getOffset();

        Object[] result;
        if (buf.hasArray())
        {
            result = NativeMouse.decoderDecode(buf.array(), buf.arrayOffset(), capacity, startOffset);
        }
        else
        {
            byte[] copy = new byte[capacity];
            buf.getBytes(0, copy);
            result = NativeMouse.decoderDecode(copy, 0, capacity, startOffset);
        }

        int[] xs = (int[]) result[0];
        int[] ys = (int[]) result[1];
        long[] times = (long[]) result[2];
        int[] deltaXs = (int[]) result[3];
        int[] deltaYs = (int[]) result[4];
        int[] deltaTicks = (int[]) result[5];
        byte[] kinds = (byte[]) result[6];
        int[] meta = (int[]) result[7];

        List<DecodedSample> samples = new ArrayList<>(xs.length);
        for (int i = 0; i < xs.length; i++)
        {
            samples.add(new DecodedSample(xs[i], ys[i], times[i], deltaXs[i], deltaYs[i], deltaTicks[i],
                SAMPLE_KINDS[kinds[i]]));
        }

        DecodedMousePacket.CompressionStats stats = new DecodedMousePacket.CompressionStats();
        stats.smallDelta = meta[2];
        stats.mediumDelta = meta[3];
        stats.largeDelta = meta[4];
        stats.xlargeDelta = meta[5];

        buffer.setOffset(meta[6]);
        return new DecodedMousePacket(samples, stats, meta[0], meta[1]);
    }

    /**
     * Decodes small delta compression (2 bytes).
     * Format: [deltaTicks:3][offsetX:6][offsetY:6][unused:1]
     */
    private static DecodedSample decodeSmallDelta(PacketBuffer buffer, int lastX, int lastY, long lastTime)
    {
        int encoded = buffer.readUnsignedShort();

        int deltaTicks = (encoded >> 12) & 0x7;
        int offsetX = (encoded >> 6) & 0x3F;
        int offsetY = encoded & 0x3F;

        int deltaX = offsetX - 32;
        int deltaY = offsetY - 32;

        int x = lastX + deltaX;
        int y = lastY + deltaY;
        long time = lastTime + (deltaTicks * 20);

        return new DecodedSample(x, y, time, deltaX, deltaY, deltaTicks, "SMALL");
    }

    /**
     * Decodes medium delta compression (3 bytes).
     * Format: [deltaTicks+128:8][offsetX:8][offsetY:8]
     */
    private static DecodedSample decodeMediumDelta(PacketBuffer buffer, int lastX, int lastY, long lastTime)
    {
        int deltaTicksPlusOffset = buffer.readByte() & 0xFF;
        int deltaTicks = deltaTicksPlusOffset - 128;

        int combined = buffer.readUnsignedShort();
        int offsetX = (combined >> 8) & 0xFF;
        int offsetY = combined & 0xFF;

        int deltaX = offsetX - 128;
        int deltaY = offsetY - 128;

        int x = lastX + deltaX;
        int y = lastY + deltaY;
        long time = lastTime + (deltaTicks * 20);

        return new DecodedSample(x, y, time, deltaX, deltaY, deltaTicks, "MEDIUM");
    }

    /**
     * Decodes large delta compression (5 bytes).
     * Format: [deltaTicks+192:8][absX:16][absY:16]
     */
    private static DecodedSample decodeLargeDelta(PacketBuffer buffer, long lastTime)
    {
        int deltaTicksPlusOffset = buffer.readByte() & 0xFF;
        int deltaTicks = deltaTicksPlusOffset - 192;

        int packed = buffer.readInt();

        if (packed == Integer.MIN_VALUE)
        {
            return new DecodedSample(-1, -1, lastTime + (deltaTicks * 20), 0, 0, deltaTicks, "LARGE");
        }

        int x = packed & 0xFFFF;
        int y = (packed >> 16) & 0xFFFF;
        long time = lastTime + (deltaTicks * 20);

        return new DecodedSample(x, y, time, 0, 0, deltaTicks, "LARGE");
    }

    /**
     * Decodes xlarge delta compression (6 bytes).
     * Format: [deltaTicks+57344:16][absX:16][absY:16]
     */
    private static DecodedSample decodeXLargeDelta(PacketBuffer buffer, long lastTime)
    {
        int deltaTicksPlusOffset = buffer.readUnsignedShort();
        int deltaTicks = (deltaTicksPlusOffset - 57344) & 8191;

        int packed = buffer.readInt();

        if (packed == Integer.MIN_VALUE)
        {
            return new DecodedSample(-1, -1, lastTime + (deltaTicks * 20), 0, 0, deltaTicks, "XLARGE");
        }

        int x = packed & 0xFFFF;
        int y = (packed >> 16) & 0xFFFF;
        long time = lastTime + (deltaTicks * 20);

        return new DecodedSample(x, y, time, 0, 0, deltaTicks, "XLARGE");
    }

    /**
     * Represents a single decoded mouse sample.
     */
    @Getter
    public static class DecodedSample
    {
        private final int x;
        private final int y;
        private final long timestampMillis;
        private final int deltaX;
        private final int deltaY;
        private final int deltaTicks;
        private final String compressionType;

        public DecodedSample(int x, int y, long timestampMillis, int deltaX, int deltaY, int deltaTicks, String compressionType)
        {
            this.x = x;
            this.y = y;
            this.timestampMillis = timestampMillis;
            this.deltaX = deltaX;
            this.deltaY = deltaY;
            this.deltaTicks = deltaTicks;
            this.compressionType = compressionType;
        }

        @Override
        public String toString()
        {
            return String.format("%s[x=%d, y=%d, time=%d, dx=%d, dy=%d, dt=%d]",
                compressionType, x, y, timestampMillis, deltaX, deltaY, deltaTicks);
        }
    }
}
