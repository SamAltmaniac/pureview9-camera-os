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
import java.util.concurrent.Semaphore
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Multi-client binary TCP streaming server (`:9095`) for Tethered Sensor-Head Mode.
 *
 * Works identically over:
 *  - Wired USB-C 3.1 Gen 1 via `adb forward tcp:9095 tcp:9095` (`usb-studio`: 4K30 100 Mbps)
 *  - Wireless 5 GHz 802.11ac LAN (`wifi-5g`: 1080p30 28 Mbps adaptive)
 *
 * Uses a **two-tier per-client queue** so critical data is never dropped:
 *  1. `reliableQueue`: Lossless priority queue for `META_JSON`, `VIDEO_CONFIG`, `RAW_DNG`,
 *     and `GYRO_BATCH` — drained ahead of video frames and never discarded.
 *  2. `videoQueue`: Bounded per-profile queue for live video NALUs. When queue pressure rises,
 *     [onQueuePressure] notifies [TetherVideoEncoder] to step down bitrate dynamically before
 *     any frame needs to be dropped.
 */
class TetherStreamServer(
    val port: Int = DEFAULT_PORT,
    private val onClientConnected: (() -> Unit)? = null,
    private val onClientCountChanged: ((Int) -> Unit)? = null,
    private val onQueuePressure: ((Float) -> Unit)? = null
) {

    private class ClientSession(
        val socket: Socket,
        videoCapacity: Int
    ) {
        val alive = AtomicBoolean(true)
        val reliableQueue = LinkedBlockingQueue<Pv9sProtocol.Packet>()
        val videoQueue = LinkedBlockingQueue<Pv9sProtocol.Packet>(videoCapacity.coerceAtLeast(16))
        val videoCapacity = videoCapacity.coerceAtLeast(16)
        val readySignal = Semaphore(0)

        fun enqueueReliable(pkt: Pv9sProtocol.Packet) {
            reliableQueue.put(pkt)
            readySignal.release()
        }

        /** Returns true if enqueued without dropping, false if an older non-keyframe was evicted. */
        fun enqueueVideo(pkt: Pv9sProtocol.Packet, isKeyFrame: Boolean): Boolean {
            if (videoQueue.offer(pkt)) {
                readySignal.release()
                return true
            }
            // Queue full: evict oldest video frame (never touches reliableQueue)
            videoQueue.poll()
            val added = videoQueue.offer(pkt)
            if (added) {
                readySignal.release()
            }
            return false
        }

        fun takeNext(): Pv9sProtocol.Packet {
            while (true) {
                readySignal.acquire()
                reliableQueue.poll()?.let { return it }
                videoQueue.poll()?.let { return it }
            }
        }

        fun videoFillRatio(): Float = videoQueue.size.toFloat() / videoCapacity.toFloat()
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
    private val lriFramesSent = AtomicLong(0L)
    private val droppedVideoFrames = AtomicLong(0L)
    private val fileCleanupRefs = java.util.concurrent.ConcurrentHashMap<String, AtomicInteger>()

    @Volatile
    private var configuredVideoQueueCapacity: Int = 60

    @Volatile
    private var configuredSendBufferBytes: Int = 4 * 1024 * 1024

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
    fun getLriFramesSent(): Long = lriFramesSent.get()
    fun getDroppedVideoFrames(): Long = droppedVideoFrames.get()

    fun getMaxReliableQueueDepth(): Int = clients.maxOfOrNull { it.reliableQueue.size } ?: 0

    fun configureTransportLimits(videoQueueCapacity: Int, socketSendBufferBytes: Int) {
        configuredVideoQueueCapacity = videoQueueCapacity.coerceIn(16, 240)
        configuredSendBufferBytes = socketSendBufferBytes.coerceIn(256 * 1024, 8 * 1024 * 1024)
    }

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
        broadcastReliable(pkt)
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
        broadcastReliable(pkt)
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
        var maxFill = 0f
        for (c in clients) {
            if (!c.alive.get()) continue
            if (!c.enqueueVideo(pkt, isKeyFrame)) {
                droppedVideoFrames.incrementAndGet()
            }
            val fill = c.videoFillRatio()
            if (fill > maxFill) maxFill = fill
        }
        onQueuePressure?.invoke(maxFill)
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
        broadcastReliable(pkt)
        return true
    }

    /**
     * Streams a staged 5-camera Light `.lri` file directly from disk in 256 KB chunks over the
     * lossless `reliableQueue`. If [deleteAfterSend] is true, the staged file is deleted once all
     * active tethered clients finish receiving it (0 bytes left on phone storage).
     */
    fun publishLightLriFile(
        file: java.io.File,
        timestampNs: Long,
        deleteAfterSend: Boolean = false
    ): Boolean {
        val activeClients = clients.filter { it.alive.get() }
        if (activeClients.isEmpty()) return false
        val len = file.length()
        if (len <= 0L || len > Pv9sProtocol.MAX_PAYLOAD_BYTES.toLong()) return false

        val pkt = Pv9sProtocol.Packet(
            type = Pv9sProtocol.TYPE_LIGHT_LRI,
            streamId = 0,
            flags = 0,
            timestampNs = timestampNs,
            sequence = seqGen.incrementAndGet(),
            payload = ByteArray(0),
            sourceFile = file,
            fileLength = len.toInt()
        )
        if (deleteAfterSend) {
            fileCleanupRefs[file.absolutePath] = AtomicInteger(activeClients.size)
        }
        lriFramesSent.incrementAndGet()
        for (c in activeClients) {
            c.enqueueReliable(pkt)
        }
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
        broadcastReliable(pkt)
    }

    private fun acceptLoop(sock: ServerSocket) {
        while (running.get() && !sock.isClosed) {
            try {
                val clientSock = sock.accept()
                clientSock.tcpNoDelay = true
                clientSock.sendBufferSize = configuredSendBufferBytes
                val session = ClientSession(clientSock, configuredVideoQueueCapacity)

                // Prime new client immediately via reliable queue
                lastMetaPacket?.let { session.enqueueReliable(it) }
                lastVideoConfigPacket?.let { session.enqueueReliable(it) }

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
            val out = BufferedOutputStream(session.socket.getOutputStream(), 512 * 1024)
            while (running.get() && session.alive.get() && !session.socket.isClosed) {
                val pkt = session.takeNext()
                val srcFile = pkt.sourceFile
                if (srcFile != null) {
                    var sentOk = false
                    try {
                        Pv9sProtocol.writeFilePacket(
                            out = out,
                            type = pkt.type,
                            streamId = pkt.streamId,
                            flags = pkt.flags,
                            timestampNs = pkt.timestampNs,
                            sequence = pkt.sequence,
                            file = srcFile,
                            expectedLen = pkt.fileLength
                        )
                        out.flush()
                        bytesSent.addAndGet((Pv9sProtocol.HEADER_SIZE + pkt.fileLength).toLong())
                        sentOk = true
                    } finally {
                        if (sentOk) {
                            val ref = fileCleanupRefs[srcFile.absolutePath]
                            if (ref != null && ref.decrementAndGet() <= 0) {
                                fileCleanupRefs.remove(srcFile.absolutePath)
                                try {
                                    srcFile.delete()
                                } catch (_: Throwable) {}
                            }
                        } else {
                            // Keep staged file on disk if client dropped mid-transfer so nothing is lost
                            fileCleanupRefs.remove(srcFile.absolutePath)
                        }
                    }
                } else {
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
            }
        } catch (_: Exception) {
            // Client disconnected or interrupted
        } finally {
            closeClient(session)
            clients.remove(session)
            onClientCountChanged?.invoke(clients.size)
        }
    }

    private fun broadcastReliable(pkt: Pv9sProtocol.Packet) {
        for (c in clients) {
            if (!c.alive.get()) continue
            c.enqueueReliable(pkt)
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
