package au.pureview.appliance.camera

import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.os.Environment
import android.os.FileObserver
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

/**
 * Hybrid 5-Camera Light Lux Capacitor Pipeline & DNG Hot-Folder Watcher.
 *
 * Why this exists:
 *  On a locked-bootloader Nokia 9 PureView, if certain Light ASIC fusion commands are gated
 *  to `com.hmdglobal.camera2`'s privileged UID, this pipeline lets PureView9 Camera Appliance
 *  act as a responsive wrapper + background DNG offload workstation:
 *   1. Launches the stock 5-camera Light engine (`com.hmdglobal.camera2`) on demand.
 *   2. Watches `/sdcard/DCIM/Camera` and `/sdcard/DCIM/PureView` in the background as the
 *      Light ASIC + Hexagon DSP + Adreno GPU finish their 4-15 second 240MP DNG fusion.
 *   3. Waits for `.dng` / `.jpg` file size stabilization, computes histograms, indexes the shot
 *      into our Wi-Fi Photo Server gallery, and queues immediate wireless PC/NAS upload.
 */
class HybridLightPipeline(private val context: Context) {

    interface IngestListener {
        fun onBackgroundMediaIngested(file: File, isRawDng: Boolean, histogram64: IntArray?)
    }

    var listener: IngestListener? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    private val seenFiles = ConcurrentHashMap<String, Long>()
    private val pendingSizes = ConcurrentHashMap<String, Long>()
    private var executor: ScheduledExecutorService? = null
    private val observers = mutableListOf<FileObserver>()

    val watchedDirectories: List<File> by lazy {
        val dcim = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DCIM)
        listOf(
            File(dcim, "Camera").apply { mkdirs() },
            File(dcim, "PureView").apply { mkdirs() }
        )
    }

    fun startWatching() {
        if (executor != null) return
        // Snapshot already-existing files so we only ingest newly written shots
        val nowCutoff = System.currentTimeMillis() - 2_000L
        for (dir in watchedDirectories) {
            dir.listFiles()?.forEach { f ->
                if (f.isFile && f.lastModified() <= nowCutoff) {
                    seenFiles[f.absolutePath] = f.length()
                }
            }
            @Suppress("DEPRECATION")
            val obs = object : FileObserver(
                dir.absolutePath,
                CLOSE_WRITE or MOVED_TO
            ) {
                override fun onEvent(event: Int, path: String?) {
                    if (path == null) return
                    val lower = path.lowercase()
                    if (lower.endsWith(".dng") || lower.endsWith(".jpg") || lower.endsWith(".jpeg")) {
                        scheduleStabilizationCheck()
                    }
                }
            }
            obs.startWatching()
            observers.add(obs)
        }

        executor = Executors.newSingleThreadScheduledExecutor { r ->
            Thread(r, "PureViewDngHotFolder").apply { isDaemon = true }
        }.also { exec ->
            // Periodic 2.5s scan guarantees detection even across FUSE mount boundaries
            exec.scheduleWithFixedDelay({ scanWatchedFolders() }, 2L, 2L, TimeUnit.SECONDS)
        }
    }

    fun stopWatching() {
        observers.forEach {
            try {
                it.stopWatching()
            } catch (_: Throwable) {}
        }
        observers.clear()
        executor?.shutdownNow()
        executor = null
    }

    private fun scheduleStabilizationCheck() {
        executor?.schedule({ scanWatchedFolders() }, 600L, TimeUnit.MILLISECONDS)
    }

    private fun scanWatchedFolders() {
        for (dir in watchedDirectories) {
            val files = dir.listFiles() ?: continue
            for (f in files) {
                if (!f.isFile) continue
                val lower = f.name.lowercase()
                if (!lower.endsWith(".dng") && !lower.endsWith(".jpg") && !lower.endsWith(".jpeg")) {
                    continue
                }
                if (lower.startsWith(".pending") || lower.endsWith(".tmp") || lower.endsWith(".part")) {
                    continue
                }

                val path = f.absolutePath
                val size = f.length()
                if (size <= 0L) continue
                if (seenFiles[path] == size) continue

                val prevPending = pendingSizes[path]
                if (prevPending == null || prevPending != size) {
                    // File is still being flushed by Light ASIC / DngCreator; check again next tick
                    pendingSizes[path] = size
                    continue
                }

                // File size stabilized! Mark ingested.
                pendingSizes.remove(path)
                seenFiles[path] = size

                val isDng = lower.endsWith(".dng")
                val hist = if (!isDng) decodeFastHistogram(f) else null
                Log.i(TAG, "Ingested stabilized PureView media: ${f.name} (${size / 1024} KB)")
                mainHandler.post {
                    listener?.onBackgroundMediaIngested(f, isDng, hist)
                }
            }
        }
    }

    private fun decodeFastHistogram(jpegFile: File): IntArray? {
        return try {
            val opts = BitmapFactory.Options().apply { inSampleSize = 16 }
            val bmp = BitmapFactory.decodeFile(jpegFile.absolutePath, opts) ?: return null
            try {
                FastCamera2Engine.computeLuminanceHistogram64(bmp)
            } finally {
                bmp.recycle()
            }
        } catch (_: Throwable) {
            null
        }
    }

    /** Launches the stock HMD/Light 5-camera app (`com.hmdglobal.camera2`) if installed. */
    fun launchStockFiveCameraEngine(): Boolean {
        val pm = context.packageManager
        for (pkg in STOCK_CAMERA_PACKAGES) {
            val launchIntent = pm.getLaunchIntentForPackage(pkg)
            if (launchIntent != null) {
                launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                return try {
                    context.startActivity(launchIntent)
                    true
                } catch (e: Exception) {
                    Log.w(TAG, "Failed launching $pkg: ${e.message}")
                    false
                }
            }
        }
        return false
    }

    fun isStockFiveCameraAvailable(): Boolean {
        val pm = context.packageManager
        return STOCK_CAMERA_PACKAGES.any { pm.getLaunchIntentForPackage(it) != null }
    }

    /** Lists all captured DNGs & JPEGs across `/sdcard/DCIM/PureView` and `/sdcard/DCIM/Camera`, newest first. */
    fun listRecentCaptures(limit: Int = 120): List<File> {
        return watchedDirectories
            .flatMap { dir ->
                dir.listFiles()?.filter { f ->
                    f.isFile && f.length() > 0 &&
                        (f.name.endsWith(".dng", true) ||
                            f.name.endsWith(".jpg", true) ||
                            f.name.endsWith(".jpeg", true))
                }.orEmpty()
            }
            .sortedByDescending { it.lastModified() }
            .take(limit)
    }

    companion object {
        private const val TAG = "HybridLightPipeline"
        val STOCK_CAMERA_PACKAGES = listOf(
            "com.hmdglobal.camera2",
            "com.hmdglobal.app.camera",
            "com.evenwell.camera2"
        )
    }
}
