package au.pureview.appliance.stream

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Bundle
import android.util.Log
import android.view.Surface
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Hardware-accelerated low-latency video encoder using the Snapdragon 845 Venus block.
 *
 * Uses `COLOR_FormatSurface` so Camera2 writes directly into the hardware encoder with zero
 * CPU copies and minimal heat, outputting raw Annex-B HEVC (H.265) or H.264 NALUs straight
 * to [TetherStreamServer] for NVIDIA NVDEC decoding on the tethered NixOS laptop.
 */
class TetherVideoEncoder(
    private val streamServer: TetherStreamServer
) {

    data class Config(
        val width: Int = 1920,
        val height: Int = 1080,
        val fps: Int = 30,
        val bitrateBps: Int = 50_000_000,
        val useHevc: Boolean = true
    )

    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var drainThread: Thread? = null
    private val running = AtomicBoolean(false)

    @Volatile
    var activeConfig: Config = Config()
        private set

    val inputSurface: Surface?
        get() = surface

    val isRunning: Boolean
        get() = running.get()

    fun start(config: Config, cameraId: String = "0"): Surface? {
        stop()
        activeConfig = config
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
                setInteger(MediaFormat.KEY_PRIORITY, 0) // real-time priority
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
                    put("codec", if (config.useHevc) "hevc" else "h264")
                    put("width", config.width)
                    put("height", config.height)
                    put("fps", config.fps)
                    put("bitrateBps", config.bitrateBps)
                    put("cameraId", cameraId)
                }
            )

            drainThread = Thread({ drainLoop(mc, config.useHevc) }, "Pv9sEncoderDrain").apply {
                isDaemon = true
                start()
            }
            Log.i(TAG, "Hardware encoder started: $mime ${config.width}x${config.height}@${config.fps} (${config.bitrateBps / 1_000_000} Mbps)")
            inputSurf
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting hardware encoder ($mime)", e)
            stop()
            null
        }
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
