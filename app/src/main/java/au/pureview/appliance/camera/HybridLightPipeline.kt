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
import java.io.FileInputStream
import java.io.FileOutputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

/**
 * Hybrid 5-Camera Light Lux Capacitor Pipeline, `.lri` Interceptor & DNG Hot-Folder Watcher.
 *
 * On Nokia 9 PureView (`AOP_sprout`), when `com.hmdglobal.camera2` fires a 5-camera shot it writes
 * an 80–120 MB `.lri` (Light Raw Image) container holding all 5 simultaneous raw 10-bit sensors
 * (3× Mono + 2× RGB + per-lens 3D optical calibration) to `/sdcard/DCIM/Camera/IMG_*.lri`, submits
 * it to `co.light.lightprocessingservice`, and deletes the `.lri` ~9–10 seconds later (`Delete LRI true`).
 *
 * This watcher:
 *  1. Aggressively intercepts `.lri` files (via `CLOSE_WRITE` + 450 ms poller) and fast-stages them
 *     into `/sdcard/PureViewAppliance/lri_stage/` (~0.3s on UFS 2.1) before the phone deletes them.
 *  2. Emits [IngestListener.onLightLriIntercepted] so [MainActivity] immediately streams the `.lri`
 *     over USB-C/Wi-Fi (`PV9S TYPE_LIGHT_LRI`) to the NixOS RTX 2000 GPU and deletes the phone copy.
 *  3. Continues watching `/sdcard/DCIM/Camera` & `/sdcard/DCIM/PureView` for stabilized `.dng` & `.jpg`.
 */
class HybridLightPipeline(private val context: Context) {

    interface IngestListener {
        fun onBackgroundMediaIngested(file: File, isRawDng: Boolean, histogram64: IntArray?)
        fun onLightLriIntercepted(stagedFile: File, originalName: String, sizeBytes: Long) {}
    }

    var listener: IngestListener? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    private val seenFiles = ConcurrentHashMap<String, Long>()
    private val pendingSizes = ConcurrentHashMap<String, Long>()
    private val seenLri = ConcurrentHashMap<String, Long>()
    private val pendingLriSizes = ConcurrentHashMap<String, Long>()

    private var executor: ScheduledExecutorService? = null
    private var lriExecutor: ScheduledExecutorService? = null
    private val observers = mutableListOf<FileObserver>()

    val watchedDirectories: List<File> by lazy {
        val dcim = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DCIM)
        listOf(
            File(dcim, "Camera").apply { mkdirs() },
            File(dcim, "PureView").apply { mkdirs() }
        )
    }

    val lriStageDir: File by lazy {
        File(
            Environment.getExternalStorageDirectory(),
            "PureViewAppliance/lri_stage"
        ).apply { mkdirs() }
    }

    fun startWatching() {
        if (executor != null) return
        val nowCutoff = System.currentTimeMillis() - 2_000L
        for (dir in watchedDirectories) {
            dir.listFiles()?.forEach { f ->
                if (f.isFile && f.lastModified() <= nowCutoff) {
                    if (f.name.endsWith(".lri", ignoreCase = true)) {
                        seenLri[f.absolutePath] = f.length()
                    } else {
                        seenFiles[f.absolutePath] = f.length()
                    }
                }
            }
            @Suppress("DEPRECATION")
            val obs = object : FileObserver(
                dir.absolutePath,
                CLOSE_WRITE or MOVED_TO or CREATE
            ) {
                override fun onEvent(event: Int, path: String?) {
                    if (path == null) return
                    val lower = path.lowercase()
                    when {
                        lower.endsWith(".lri") -> {
                            val immediate = (event and (CLOSE_WRITE or MOVED_TO)) != 0
                            scheduleLriCheck(delayMs = if (immediate) 120L else 450L)
                        }
                        (event and (CLOSE_WRITE or MOVED_TO)) != 0 &&
                            (lower.endsWith(".dng") || lower.endsWith(".jpg") || lower.endsWith(".jpeg")) -> {
                            scheduleStabilizationCheck()
                        }
                    }
                }
            }
            obs.startWatching()
            observers.add(obs)
        }

        // Dedicated fast 450ms poller for transient 5-camera .lri files (deleted by stock service after ~9s)
        lriExecutor = Executors.newSingleThreadScheduledExecutor { r ->
            Thread(r, "PureViewLriInterceptor").apply { isDaemon = true }
        }.also { exec ->
            exec.scheduleWithFixedDelay({ scanForLightLriFiles() }, 450L, 450L, TimeUnit.MILLISECONDS)
        }

        executor = Executors.newSingleThreadScheduledExecutor { r ->
            Thread(r, "PureViewDngHotFolder").apply { isDaemon = true }
        }.also { exec ->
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
        lriExecutor?.shutdownNow()
        lriExecutor = null
        executor?.shutdownNow()
        executor = null
    }

    private fun scheduleLriCheck(delayMs: Long) {
        lriExecutor?.schedule({ scanForLightLriFiles() }, delayMs, TimeUnit.MILLISECONDS)
    }

    private fun scheduleStabilizationCheck() {
        executor?.schedule({ scanWatchedFolders() }, 600L, TimeUnit.MILLISECONDS)
    }

    /**
     * Intercepts transient Light `.lri` 5-sensor raw containers in `/sdcard/DCIM/Camera` before
     * `co.light.lightprocessingservice` deletes them (`Delete LRI true`), copying to `lri_stage/`.
     */
    private fun scanForLightLriFiles() {
        for (dir in watchedDirectories) {
            val files = dir.listFiles() ?: continue
            for (f in files) {
                if (!f.isFile) continue
                val lower = f.name.lowercase()
                if (!lower.endsWith(".lri")) continue

                val path = f.absolutePath
                val size = f.length()
                // Ignore empty/header-only files still starting write
                if (size < 512 * 1024L) continue
                if (seenLri[path] == size) continue

                val prev = pendingLriSizes[path]
                if (prev == null || prev != size) {
                    pendingLriSizes[path] = size
                    continue
                }

                // Size stabilized across two 450ms checks (or CLOSE_WRITE); grab it immediately!
                pendingLriSizes.remove(path)
                seenLri[path] = size

                val staged = copyLriToStage(f)
                if (staged != null) {
                    val stagedLen = staged.length()
                    Log.i(TAG, "Intercepted 5-cam Light LRI: ${f.name} (${stagedLen / (1024 * 1024)} MB) -> ${staged.name}")
                    mainHandler.post {
                        listener?.onLightLriIntercepted(staged, f.name, stagedLen)
                    }
                }
            }
        }
    }

    private fun copyLriToStage(src: File): File? {
        lriStageDir.mkdirs()
        val tmp = File(lriStageDir, ".${src.name}.copy")
        val dst = File(lriStageDir, src.name)
        return try {
            val buf = ByteArray(1024 * 1024) // 1 MB sequential buffer (~0.3s on UFS 2.1)
            FileInputStream(src).use { fis ->
                FileOutputStream(tmp).use { fos ->
                    while (true) {
                        val n = fis.read(buf)
                        if (n <= 0) break
                        fos.write(buf, 0, n)
                    }
                    fos.fd.sync()
                }
            }
            if (dst.exists()) dst.delete()
            if (tmp.renameTo(dst)) dst else tmp
        } catch (e: Exception) {
            Log.w(TAG, "Failed staging LRI ${src.name} (may have been deleted early): ${e.message}")
            try {
                tmp.delete()
            } catch (_: Throwable) {}
            null
        }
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
                    pendingSizes[path] = size
                    continue
                }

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

    /** Lists captured DNGs, JPEGs, and any staged `.lri` containers, newest first. */
    fun listRecentCaptures(limit: Int = 120): List<File> {
        val dirs = watchedDirectories + listOf(lriStageDir)
        return dirs
            .flatMap { dir ->
                dir.listFiles()?.filter { f ->
                    f.isFile && f.length() > 0 && !f.name.startsWith(".") &&
                        (f.name.endsWith(".dng", true) ||
                            f.name.endsWith(".lri", true) ||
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
