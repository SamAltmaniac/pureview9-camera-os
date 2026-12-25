package au.pureview.appliance.stream

import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * PureView 9 Stream (`PV9S`) v1 binary framing protocol.
 *
 * Designed for ultra-low-latency USB-C (`adb forward tcp:9095 tcp:9095`) and 5 GHz Wi-Fi
 * streaming from the Nokia 9 PureView sensor head to a tethered Linux/NixOS GPU host.
 *
 * Fixed 24-byte big-endian header:
 *  - [0..3]   magic        : "PV9S"
 *  - [4]      version      : 1
 *  - [5]      packetType   : 1=VIDEO_CONFIG, 2=VIDEO_FRAME, 3=RAW_DNG, 4=GYRO_BATCH, 5=META_JSON
 *  - [6]      streamId     : 0=primary, 1..4=additional physical sensors
 *  - [7]      flags        : bit0=KEYFRAME, bit1=HEVC (0=H.264, 1=HEVC)
 *  - [8..15]  timestampNs  : int64 sensor/monotonic timestamp in nanoseconds
 *  - [16..19] payloadLen   : uint32 payload length in bytes
 *  - [20..23] sequence     : uint32 packet sequence number
 */
object Pv9sProtocol {

    val MAGIC = byteArrayOf('P'.code.toByte(), 'V'.code.toByte(), '9'.code.toByte(), 'S'.code.toByte())
    const val VERSION: Byte = 1
    const val HEADER_SIZE = 24
    const val MAX_PAYLOAD_BYTES = 256 * 1024 * 1024 // 256 MB cap (accommodates 5-cam 10-bit .lri containers)

    const val TYPE_VIDEO_CONFIG: Byte = 1
    const val TYPE_VIDEO_FRAME: Byte = 2
    const val TYPE_RAW_DNG: Byte = 3
    const val TYPE_GYRO_BATCH: Byte = 4
    const val TYPE_META_JSON: Byte = 5
    const val TYPE_LIGHT_LRI: Byte = 6

    const val FLAG_KEYFRAME: Int = 1 shl 0
    const val FLAG_HEVC: Int = 1 shl 1

    data class Packet(
        val type: Byte,
        val streamId: Byte,
        val flags: Byte,
        val timestampNs: Long,
        val sequence: Int,
        val payload: ByteArray,
        val sourceFile: java.io.File? = null,
        val fileLength: Int = payload.size
    )

    fun encodeHeader(
        type: Byte,
        streamId: Byte,
        flags: Byte,
        timestampNs: Long,
        payloadLen: Int,
        sequence: Int
    ): ByteArray {
        val buf = ByteBuffer.allocate(HEADER_SIZE).order(ByteOrder.BIG_ENDIAN)
        buf.put(MAGIC)
        buf.put(VERSION)
        buf.put(type)
        buf.put(streamId)
        buf.put(flags)
        buf.putLong(timestampNs)
        buf.putInt(payloadLen)
        buf.putInt(sequence)
        return buf.array()
    }

    fun writePacket(
        out: OutputStream,
        type: Byte,
        streamId: Byte,
        flags: Byte,
        timestampNs: Long,
        sequence: Int,
        payload: ByteArray
    ) {
        val hdr = encodeHeader(type, streamId, flags, timestampNs, payload.size, sequence)
        out.write(hdr)
        if (payload.isNotEmpty()) {
            out.write(payload)
        }
    }

    /** Streams a large file (e.g. 80-120 MB 5-sensor Light .lri) in 256 KB chunks without loading it into RAM. */
    fun writeFilePacket(
        out: OutputStream,
        type: Byte,
        streamId: Byte,
        flags: Byte,
        timestampNs: Long,
        sequence: Int,
        file: java.io.File,
        expectedLen: Int
    ) {
        val hdr = encodeHeader(type, streamId, flags, timestampNs, expectedLen, sequence)
        out.write(hdr)
        val buf = ByteArray(256 * 1024)
        var remaining = expectedLen
        java.io.FileInputStream(file).use { fis ->
            while (remaining > 0) {
                val n = fis.read(buf, 0, minOf(buf.size, remaining))
                if (n <= 0) break
                out.write(buf, 0, n)
                remaining -= n
            }
        }
        // Pad with zeros only if file unexpectedly shrank so framing stays intact
        if (remaining > 0) {
            val zero = ByteArray(minOf(buf.size, remaining))
            while (remaining > 0) {
                val chunk = minOf(zero.size, remaining)
                out.write(zero, 0, chunk)
                remaining -= chunk
            }
        }
    }

    fun readPacket(input: InputStream): Packet? {
        val dis = DataInputStream(input)
        val hdr = ByteArray(HEADER_SIZE)
        try {
            dis.readFully(hdr)
        } catch (_: EOFException) {
            return null
        }
        if (hdr[0] != MAGIC[0] || hdr[1] != MAGIC[1] || hdr[2] != MAGIC[2] || hdr[3] != MAGIC[3]) {
            throw IllegalStateException("Invalid PV9S magic header")
        }
        val bb = ByteBuffer.wrap(hdr).order(ByteOrder.BIG_ENDIAN)
        bb.position(4)
        val version = bb.get()
        if (version != VERSION) {
            throw IllegalStateException("Unsupported PV9S protocol version: $version")
        }
        val type = bb.get()
        val streamId = bb.get()
        val flags = bb.get()
        val timestampNs = bb.getLong()
        val payloadLen = bb.getInt()
        val sequence = bb.getInt()
        if (payloadLen < 0 || payloadLen > MAX_PAYLOAD_BYTES) {
            throw IllegalStateException("Invalid PV9S payload length: $payloadLen")
        }
        val payload = ByteArray(payloadLen)
        if (payloadLen > 0) {
            dis.readFully(payload)
        }
        return Packet(type, streamId, flags, timestampNs, sequence, payload)
    }

    /** Convenience helper for DataOutputStream callers. */
    fun writePacket(dos: DataOutputStream, packet: Packet) {
        writePacket(
            out = dos,
            type = packet.type,
            streamId = packet.streamId,
            flags = packet.flags,
            timestampNs = packet.timestampNs,
            sequence = packet.sequence,
            payload = packet.payload
        )
    }
}
