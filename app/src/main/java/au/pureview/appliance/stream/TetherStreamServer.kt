package au.pureview.appliance.stream

import android.util.Log
import org.json.JSONObject
import java.io.BufferedOutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Multi-client binary TCP streaming server (`:9095`) for Tethered Sensor-Head Mode.
 *
 * Works identically over:
 *  - USB-C 3.1 Gen 1 via `adb forward tcp:9095 tcp:9095` (<2 ms latency, 150+ MB/s, zero Wi-Fi jitter)
 *  - 5 GHz 802.11ac Wi-Fi LAN (`<phone-ip>:9095`)
 *
 * Each connected Linux/NixOS client gets a bounded send queue so a slow consumer never blocks
 * the Camera2 / MediaCodec hardware pipeline. New clients immediately receive cached stream
 * metadata and SPS/PPS/VPS codec config, and trigger an immediate IDR keyframe request.
 */
class TetherStreamServer(
    val port: Int = DEFAULT_PORT,
    private val onClientConnected: (() -> Unit)? = null,
    private val onClientCountChanged: ((Int) -> Unit)? = null
) {

    private class ClientSession(
        val socket: Socket,
        val queue: LinkedBlockingQueue<Pv9sProtocol.Packet> = LinkedBlockingQueue(24)
    ) {
        val alive = AtomicBoolean(true)
    }

    private val running = AtomicBoolean(false)
    private var serverSocket: ServerSocket? = null
    private var acceptExecutor: ExecutorService? = null
    private var writerPool: ExecutorService? = null
    private val clients = CopyOnWriteArrayList<ClientSession>()

    private val seqGen = AtomicInteger(0)
    private val bytesSent = AtomicLong(0L)
    private val framesSent = AtomicLong(0L)
    private val rawFramesSent = AtomicLong(0L)

    @Volatile
    private var lastMetaPacket: Pv9sProtocol.Packet? = null

    @Volatile
    private var lastVideoConfigPacket: Pv9sProtocol.Packet? = null

    val isRunning: Boolean
        get() = running.get()

    val connectedClientCount: Int
        get() = clients.size

    fun getTotalBytesSent(): Long = bytesSent.get()
    fun getVideoFramesSent(): Long = framesSent.get()
    fun getRawFramesSent(): Long = rawFramesSent.get()

    fun start(): Boolean {
        if (running.getAndSet(true)) return true
        return try {
            val sock = ServerSocket().apply {
                reuseAddress = true
                bind(InetSocketAddress("0.0.0.0", port))
            }
            serverSocket = sock
            writerPool = Executors.newCachedThreadPool { r ->
                Thread(r, "Pv9sClientWriter").apply { isDaemon = true }
            }
            acceptExecutor = Executors.newSingleThreadExecutor { r ->
                Thread(r, "Pv9sAccept").apply { isDaemon = true }
            }.also { exec ->
                exec.execute { acceptLoop(sock) }
            }
            Log.i(TAG, "PV9S TetherStreamServer listening on port $port")
            true
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting PV9S server on port $port", e)
            running.set(false)
            false
        }
    }

    fun stop() {
        if (!running.getAndSet(false)) return
        try {
            serverSocket?.close()
        } catch (_: Throwable) {}
        serverSocket = null
        for (c in clients) {
            closeClient(c)
        }
        clients.clear()
        acceptExecutor?.shutdownNow()
        acceptExecutor = null
        writerPool?.shutdownNow()
        writerPool = null
        onClientCountChanged?.invoke(0)
    }

    fun publishMetadata(meta: JSONObject, streamId: Int = 0) {
        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_META_JSON,
            streamId = streamId.toByte(),
            flags = 0,
            timestampNs = System.nanoTime(),
            sequence = seqGen.incrementAndGet(),
            payload = meta.toString().toByteArray(Charsets.UTF_8)
        )
        lastMetaPacket = pkt
        broadcast(pkt, dropOldestOnFull = false)
    }

    fun publishVideoConfig(csdBytes: ByteArray, isHevc: Boolean, streamId: Int = 0) {
        val flags = if (isHevc) Pv9sProtocol.FLAG_HEVC.toByte() else 0
        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_VIDEO_CONFIG,
            streamId = streamId.toByte(),
            flags = flags,
            timestampNs = System.nanoTime(),
            sequence = seqGen.incrementAndGet(),
            payload = csdBytes
        )
        lastVideoConfigPacket = pkt
        broadcast(pkt, dropOldestOnFull = false)
    }

    fun publishVideoFrame(
        naluBytes: ByteArray,
        timestampNs: Long,
        isKeyFrame: Boolean,
        isHevc: Boolean,
        streamId: Int = 0
    ) {
        if (clients.isEmpty()) return
        var f = 0
        if (isKeyFrame) f = f or Pv9sProtocol.FLAG_KEYFRAME
        if (isHevc) f = f or Pv9sProtocol.FLAG_HEVC
        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_VIDEO_FRAME,
            streamId = streamId.toByte(),
            flags = f.toByte(),
            timestampNs = timestampNs,
            sequence = seqGen.incrementAndGet(),
            payload = naluBytes
        )
        framesSent.incrementAndGet()
        broadcast(pkt, dropOldestOnFull = !isKeyFrame)
    }

    fun publishRawDng(dngBytes: ByteArray, timestampNs: Long, streamId: Int = 0): Boolean {
        if (clients.isEmpty()) return false
        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_RAW_DNG,
            streamId = streamId.toByte(),
            flags = 0,
            timestampNs = timestampNs,
            sequence = seqGen.incrementAndGet(),
            payload = dngBytes
        )
        rawFramesSent.incrementAndGet()
        broadcast(pkt, dropOldestOnFull = false)
        return true
    }

    fun publishGyroBatch(csvBytes: ByteArray, timestampNs: Long) {
        if (clients.isEmpty()) return
        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_GYRO_BATCH,
            streamId = 0,
            flags = 0,
            timestampNs = timestampNs,
            sequence = seqGen.incrementAndGet(),
            payload = csvBytes
        )
        broadcast(pkt, dropOldestOnFull = true)
    }

    private fun acceptLoop(sock: ServerSocket) {
        while (running.get() && !sock.isClosed) {
            try {
                val clientSock = sock.accept()
                clientSock.tcpNoDelay = true
                clientSock.sendBufferSize = 1024 * 1024
                val session = ClientSession(clientSock)

                // Prime new client immediately with metadata + codec config
                lastMetaPacket?.let { session.queue.offer(it) }
                lastVideoConfigPacket?.let { session.queue.offer(it) }

                clients.add(session)
                onClientCountChanged?.invoke(clients.size)
                onClientConnected?.invoke()
                writerPool?.execute { clientWriterLoop(session) }
            } catch (_: Exception) {
                if (!running.get()) break
            }
        }
    }

    private fun clientWriterLoop(session: ClientSession) {
        try {
            val out = BufferedOutputStream(session.socket.getOutputStream(), 256 * 1024)
            while (running.get() && session.alive.get() && !session.socket.isClosed) {
                val pkt = session.queue.take()
                Pv9sProtocol.writePacket(
                    out = out,
                    type = pkt.type,
                    streamId = pkt.streamId,
                    flags = pkt.flags,
                    timestampNs = pkt.timestampNs,
                    sequence = pkt.sequence,
                    payload = pkt.payload
                )
                out.flush()
                bytesSent.addAndGet((Pv9sProtocol.HEADER_SIZE + pkt.payload.size).toLong())
            }
        } catch (_: Exception) {
            // Client disconnected or interrupted
        } finally {
            closeClient(session)
            clients.remove(session)
            onClientCountChanged?.invoke(clients.size)
        }
    }

    private fun broadcast(pkt: Pv9sProtocol.Packet, dropOldestOnFull: Boolean) {
        for (c in clients) {
            if (!c.alive.get()) continue
            if (!c.queue.offer(pkt)) {
                if (dropOldestOnFull) {
                    c.queue.poll()
                    c.queue.offer(pkt)
                } else {
                    // For critical packets (CSD/RAW/META), make room even if video frames must drop
                    c.queue.poll()
                    c.queue.offer(pkt)
                }
            }
        }
    }

    private fun closeClient(session: ClientSession) {
        session.alive.set(false)
        try {
            session.socket.close()
        } catch (_: Throwable) {}
    }

    companion object {
        private const val TAG = "TetherStreamServer"
        const val DEFAULT_PORT = 9095
    }
}
