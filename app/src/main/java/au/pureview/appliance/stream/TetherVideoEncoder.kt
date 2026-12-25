package au.pureview.appliance.stream

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Bundle
import android.util.Log
import android.view.Surface
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Hardware-accelerated low-latency video encoder using the Snapdragon 845 Venus block.
 *
 * Supports transport-tuned [TransportProfile] presets (`usb-studio`, `usb-1080p60`, `wifi-5g`,
 * `wifi-safe`) and real-time dynamic bitrate adaptation (`PARAMETER_KEY_VIDEO_BITRATE`) so
 * Wi-Fi congestion throttles bitrate smoothly instead of dropping frames or stalling RAW/IMU data.
 */
class TetherVideoEncoder(
    private val streamServer: TetherStreamServer
) {

    enum class TransportProfile(
        val id: String,
        val label: String,
        val width: Int,
        val height: Int,
        val fps: Int,
        val targetBitrateBps: Int,
        val minBitrateBps: Int,
        val useHevc: Boolean,
        val videoQueueCapacity: Int,
        val socketSendBufferBytes: Int,
        val adaptiveBitrate: Boolean
    ) {
        /** Wired USB-C 3.1 Gen 1 (`adb forward`): 4K30 100 Mbps HEVC + lossless RAW/IMU */
        USB_STUDIO(
            id = "usb-studio",
            label = "USB-C 4K30 (100 Mbps)",
            width = 3840,
            height = 2160,
            fps = 30,
            targetBitrateBps = 100_000_000,
            minBitrateBps = 40_000_000,
            useHevc = true,
            videoQueueCapacity = 60,
            socketSendBufferBytes = 4 * 1024 * 1024,
            adaptiveBitrate = false
        ),

        /** Wired USB-C 3.1 Gen 1: 1080p60 80 Mbps HEVC for ultra-smooth live monitoring */
        USB_1080P60(
            id = "usb-1080p60",
            label = "USB-C 1080p60 (80 Mbps)",
            width = 1920,
            height = 1080,
            fps = 60,
            targetBitrateBps = 80_000_000,
            minBitrateBps = 30_000_000,
            useHevc = true,
            videoQueueCapacity = 90,
            socketSendBufferBytes = 4 * 1024 * 1024,
            adaptiveBitrate = false
        ),

        /** Wireless 5 GHz 802.11ac: 1080p30 28 Mbps HEVC with adaptive congestion control */
        WIFI_5G(
            id = "wifi-5g",
            label = "Wi-Fi 5GHz 1080p30 (28 Mbps Adaptive)",
            width = 1920,
            height = 1080,
            fps = 30,
            targetBitrateBps = 28_000_000,
            minBitrateBps = 10_000_000,
            useHevc = true,
            videoQueueCapacity = 90,
            socketSendBufferBytes = 2 * 1024 * 1024,
            adaptiveBitrate = true
        ),

        /** Wireless crowded 2.4/5 GHz or long-range tripod: 720p30 10 Mbps HEVC adaptive */
        WIFI_SAFE(
            id = "wifi-safe",
            label = "Wi-Fi Safe 720p30 (10 Mbps Adaptive)",
            width = 1280,
            height = 720,
            fps = 30,
            targetBitrateBps = 10_000_000,
            minBitrateBps = 4_000_000,
            useHevc = true,
            videoQueueCapacity = 120,
            socketSendBufferBytes = 1024 * 1024,
            adaptiveBitrate = true
        );

        fun toConfig(): Config = Config(
            profile = this,
            width = width,
            height = height,
            fps = fps,
            bitrateBps = targetBitrateBps,
            minBitrateBps = minBitrateBps,
            useHevc = useHevc,
            adaptiveBitrate = adaptiveBitrate
        )

        companion object {
            fun fromId(raw: String?): TransportProfile? {
                if (raw.isNullOrBlank()) return null
                return values().firstOrNull {
                    it.id.equals(raw.trim(), ignoreCase = true) ||
                        it.name.equals(raw.trim(), ignoreCase = true)
                }
            }
        }
    }

    data class Config(
        val profile: TransportProfile = TransportProfile.USB_STUDIO,
        val width: Int = profile.width,
        val height: Int = profile.height,
        val fps: Int = profile.fps,
        val bitrateBps: Int = profile.targetBitrateBps,
        val minBitrateBps: Int = profile.minBitrateBps,
        val useHevc: Boolean = profile.useHevc,
        val adaptiveBitrate: Boolean = profile.adaptiveBitrate
    )

    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var drainThread: Thread? = null
    private val running = AtomicBoolean(false)
    private val currentBitrateBps = AtomicInteger(TransportProfile.USB_STUDIO.targetBitrateBps)
    private var lastAdaptMs = 0L

    @Volatile
    var activeConfig: Config = Config()
        private set

    val inputSurface: Surface?
        get() = surface

    val isRunning: Boolean
        get() = running.get()

    fun getCurrentBitrateBps(): Int = currentBitrateBps.get()

    fun start(config: Config, cameraId: String = "0"): Surface? {
        stop()
        activeConfig = config
        currentBitrateBps.set(config.bitrateBps)
        streamServer.configureTransportLimits(
            videoQueueCapacity = config.profile.videoQueueCapacity,
            socketSendBufferBytes = config.profile.socketSendBufferBytes
        )

        val mime = if (config.useHevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC

        return try {
            val format = MediaFormat.createVideoFormat(mime, config.width, config.height).apply {
                setInteger(
                    MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface
                )
                setInteger(MediaFormat.KEY_BIT_RATE, config.bitrateBps)
                setInteger(MediaFormat.KEY_FRAME_RATE, config.fps)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
                // Zero B-frames for ultra-low-latency live monitoring
                setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                setInteger(MediaFormat.KEY_OPERATING_RATE, config.fps)
            }

            val mc = MediaCodec.createEncoderByType(mime)
            mc.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            val inputSurf = mc.createInputSurface()
            mc.start()

            codec = mc
            surface = inputSurf
            running.set(true)

            streamServer.publishMetadata(
                JSONObject().apply {
                    put("profile", config.profile.id)
                    put("codec", if (config.useHevc) "hevc" else "h264")
                    put("width", config.width)
                    put("height", config.height)
                    put("fps", config.fps)
                    put("bitrateBps", config.bitrateBps)
                    put("adaptiveBitrate", config.adaptiveBitrate)
                    put("cameraId", cameraId)
                }
            )

            drainThread = Thread({ drainLoop(mc, config.useHevc) }, "Pv9sEncoderDrain").apply {
                isDaemon = true
                start()
            }
            Log.i(
                TAG,
                "Hardware encoder started [${config.profile.id}]: $mime ${config.width}x${config.height}@${config.fps} (${config.bitrateBps / 1_000_000} Mbps)"
            )
            inputSurf
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting hardware encoder ($mime)", e)
            stop()
            null
        }
    }

    /**
     * Called by [TetherStreamServer] with the worst client video queue fill ratio (`0.0f..1.0f`).
     * Smoothly steps bitrate down under Wi-Fi congestion to prevent frame drops and recovers
     * back toward `activeConfig.bitrateBps` once the link clears.
     */
    fun onTransportQueuePressure(fillRatio: Float) {
        val cfg = activeConfig
        if (!running.get() || !cfg.adaptiveBitrate) return
        val now = System.currentTimeMillis()
        if (now - lastAdaptMs < 750L) return

        val cur = currentBitrateBps.get()
        val next = when {
            fillRatio >= 0.50f -> (cur * 0.75f).toInt().coerceAtLeast(cfg.minBitrateBps)
            fillRatio <= 0.10f && cur < cfg.bitrateBps ->
                (cur * 1.15f).toInt().coerceAtMost(cfg.bitrateBps)
            else -> cur
        }
        if (next != cur) {
            lastAdaptMs = now
            setDynamicBitrate(next)
        }
    }

    fun setDynamicBitrate(newBitrateBps: Int) {
        val clamped = newBitrateBps.coerceIn(2_000_000, 150_000_000)
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, clamped)
            }
            codec?.setParameters(params)
            currentBitrateBps.set(clamped)
            Log.i(TAG, "Adaptive bitrate adjusted -> ${clamped / 1_000_000} Mbps")
        } catch (_: Throwable) {}
    }

    fun requestKeyFrame() {
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            codec?.setParameters(params)
        } catch (_: Throwable) {}
    }

    fun stop() {
        if (!running.getAndSet(false) && codec == null) return
        try {
            codec?.signalEndOfInputStream()
        } catch (_: Throwable) {}
        try {
            drainThread?.join(400)
        } catch (_: Throwable) {}
        drainThread = null
        try {
            codec?.stop()
        } catch (_: Throwable) {}
        try {
            codec?.release()
        } catch (_: Throwable) {}
        codec = null
        try {
            surface?.release()
        } catch (_: Throwable) {}
        surface = null
    }

    private fun drainLoop(mc: MediaCodec, isHevc: Boolean) {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val idx = try {
                mc.dequeueOutputBuffer(info, 25_000L)
            } catch (_: Exception) {
                break
            }
            if (idx >= 0) {
                try {
                    val buf = mc.getOutputBuffer(idx)
                    if (buf != null && info.size > 0) {
                        buf.position(info.offset)
                        buf.limit(info.offset + info.size)
                        val bytes = ByteArray(info.size)
                        buf.get(bytes)

                        val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                        val isKey = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                        val tsNs = info.presentationTimeUs * 1_000L

                        if (isConfig) {
                            streamServer.publishVideoConfig(bytes, isHevc = isHevc)
                        } else {
                            streamServer.publishVideoFrame(
                                naluBytes = bytes,
                                timestampNs = tsNs,
                                isKeyFrame = isKey,
                                isHevc = isHevc
                            )
                        }
                    }
                } finally {
                    try {
                        mc.releaseOutputBuffer(idx, false)
                    } catch (_: Throwable) {}
                }
            }
        }
    }

    companion object {
        private const val TAG = "TetherVideoEncoder"
    }
}
